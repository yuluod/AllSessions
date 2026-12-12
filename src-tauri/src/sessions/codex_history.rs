//! Codex 分页转录的历史引用与安全检查。
use std::{
    cell::OnceCell,
    collections::{BTreeSet, HashMap},
    fs::{self, File},
    hash::{DefaultHasher, Hash, Hasher},
    io::{self, BufRead, Read},
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use crate::cache::{IndexCache, fingerprint};

use super::parse::{MAX_COMPRESSED_LINE_BYTES, jsonl_lines, rollout_reader, rollout_reader_for};
use super::roots::{
    codex_rollout_files, codex_rollout_name, is_compressed_codex_rollout, path_identity,
};
use super::{Source, SourceFormat, error_text};

const MAX_HISTORY_SEGMENTS: usize = 128;
type FileStamp = (i64, i64);

#[derive(Clone, Copy)]
struct Boundary {
    rollout: Uuid,
    ordinal: u64,
    bytes: u64,
}

impl Boundary {
    fn read(value: &Value) -> Option<Self> {
        Some(Self {
            rollout: Uuid::parse_str(value["thread_id"].as_str()?).ok()?,
            ordinal: value["end_ordinal_exclusive"].as_u64()?,
            bytes: value["end_byte_offset"].as_u64()?,
        })
    }
}

fn rollout_id(path: &Path) -> Option<Uuid> {
    let (_, thread, rollout) = codex_rollout_name(path)?;
    Some(rollout.unwrap_or(thread))
}

/// 读取首行会话元数据；首行不是 session_meta 时返回 null。
fn read_header(reader: &mut dyn BufRead) -> Result<Value, String> {
    let mut line = Vec::new();
    let read = (&mut *reader)
        .take(MAX_COMPRESSED_LINE_BYTES + 1)
        .read_until(b'\n', &mut line)
        .map_err(error_text)?;
    if read as u64 > MAX_COMPRESSED_LINE_BYTES {
        return Err("Codex 转录首行超过 32 MiB".into());
    }
    let Ok(record) = serde_json::from_slice::<Value>(&line) else {
        return Ok(Value::Null);
    };
    if record["type"] == "session_meta" {
        Ok(record["payload"].clone())
    } else {
        Ok(Value::Null)
    }
}

/// 打开转录并在读取之前记下文件指纹：之后文件再变化都会让按指纹复用的
/// 解析结果失效，不会把读取期间的新状态配到旧内容上。
fn stamped_reader(path: &Path) -> Result<(Box<dyn BufRead>, FileStamp), String> {
    let file = File::open(path).map_err(error_text)?;
    let stamp = fingerprint(&file.metadata().map_err(error_text)?)
        .ok_or_else(|| "无法读取 Codex 转录的文件指纹".to_string())?;
    Ok((rollout_reader_for(path, file)?, stamp))
}

pub(super) fn session_header(path: &Path) -> Result<Value, String> {
    read_header(&mut *rollout_reader(path)?)
}

fn rollout_roots(sources: &[Source]) -> BTreeSet<PathBuf> {
    sources
        .iter()
        .filter(|source| source.format == SourceFormat::Codex)
        .flat_map(|source| {
            let sibling = source.root.parent().and_then(|parent| {
                let name = if source.root.ends_with("sessions") {
                    "archived_sessions"
                } else if source.root.ends_with("archived_sessions") {
                    "sessions"
                } else {
                    return None;
                };
                Some(parent.join(name))
            });
            std::iter::once(source.root.clone()).chain(sibling)
        })
        .collect()
}

pub(super) struct Catalog {
    roots: BTreeSet<PathBuf>,
    paths: OnceCell<HashMap<Uuid, Vec<PathBuf>>>,
}

impl Catalog {
    pub(super) fn new(sources: &[Source]) -> Self {
        Self {
            roots: rollout_roots(sources),
            paths: OnceCell::new(),
        }
    }

    fn candidates(&self, id: Uuid) -> &[PathBuf] {
        self.paths
            .get_or_init(|| {
                let mut paths: HashMap<Uuid, Vec<PathBuf>> = HashMap::new();
                for root in &self.roots {
                    for entry in codex_rollout_files(root).filter_map(Result::ok) {
                        if let Some(id) = rollout_id(entry.path()) {
                            paths.entry(id).or_default().push(entry.into_path());
                        }
                    }
                }
                for candidates in paths.values_mut() {
                    candidates.sort_by_key(|path| is_compressed_codex_rollout(path));
                }
                paths
            })
            .get(&id)
            .map(Vec::as_slice)
            .unwrap_or_default()
    }

    fn resolve(&self, path: &Path) -> Result<Option<CachedHistory>, String> {
        let (mut reader, own) = stamped_reader(path)?;
        let header = read_header(&mut reader)?;
        let mut base = header["history_base"].clone();
        if base.is_null() {
            return Ok(None);
        }
        let mut history = History {
            segments: vec![Segment {
                path: path.to_owned(),
                lines: None,
            }],
            error: None,
        };
        let mut lookups = Vec::new();
        let mut visited = rollout_id(path).into_iter().collect::<BTreeSet<_>>();
        while !base.is_null() {
            crate::request_control::check()?;
            let Some(boundary) = Boundary::read(&base) else {
                history.error = Some("Codex 历史引用格式无效".into());
                break;
            };
            if !visited.insert(boundary.rollout) || history.segments.len() >= MAX_HISTORY_SEGMENTS {
                history.error = Some("Codex 历史引用存在循环或超出深度限制".into());
                break;
            }
            let mut checked = Vec::new();
            let matched = self.candidates(boundary.rollout).iter().find_map(|path| {
                let opened = stamped_reader(path);
                checked.push(Candidate {
                    path: path.clone(),
                    stamp: opened.as_ref().ok().map(|(_, stamp)| *stamp),
                });
                let (mut header_reader, stamp) = opened.ok()?;
                let header = read_header(&mut header_reader).ok()?;
                let (_, thread, _) = codex_rollout_name(path)?;
                if header["id"]
                    .as_str()
                    .and_then(|id| Uuid::parse_str(id).ok())
                    != Some(thread)
                    || header["history_mode"] != "paginated"
                {
                    return None;
                }
                let first_ordinal = if header["history_base"].is_null() {
                    0
                } else {
                    Boundary::read(&header["history_base"])?.ordinal
                };
                // 边界校验从文件首行重新读起：首行元数据同样计入前缀的
                // 字节数与序号，不能接着已读过首行的读取器继续。
                let (mut prefix_reader, prefix_stamp) = stamped_reader(path).ok()?;
                if stamp != prefix_stamp {
                    return None;
                }
                let lines = prefix_lines(&mut prefix_reader, boundary, first_ordinal).ok()?;
                Some((
                    Segment {
                        path: path.clone(),
                        lines: Some(lines),
                    },
                    header,
                ))
            });
            crate::request_control::check()?;
            let Some((segment, header)) = matched else {
                history.error = Some(format!(
                    "缺少 Codex 历史前缀或边界不符（{}）",
                    boundary.rollout
                ));
                break;
            };
            lookups.push(CandidateLookup {
                id: boundary.rollout,
                checked,
            });
            history.segments.push(segment);
            base = header["history_base"].clone();
        }
        history.segments.reverse();
        Ok(Some(CachedHistory {
            history,
            own,
            lookups,
        }))
    }

    /// 转录及已核对候选未变时复用解析结果，省去重读前缀。
    /// 带错误的解析结果不缓存，缺失的历史文件补齐后下次扫描即可恢复。
    pub(super) fn history_cached(
        &self,
        cache: &IndexCache,
        path: &Path,
        metadata: &fs::Metadata,
    ) -> Result<Option<History>, String> {
        if let Some(history) = self.cached_history(cache, path, metadata) {
            return Ok(Some(history));
        }
        let Some(resolved) = self.resolve(path)? else {
            return Ok(None);
        };
        if resolved.history.error.is_none()
            && let Ok(payload) = serde_json::to_string(&resolved)
        {
            cache.put_codex_history(path, &payload);
        }
        Ok(Some(resolved.history))
    }

    fn cached_history(
        &self,
        cache: &IndexCache,
        path: &Path,
        metadata: &fs::Metadata,
    ) -> Option<History> {
        let cached: CachedHistory = serde_json::from_str(&cache.get_codex_history(path)?).ok()?;
        if fingerprint(metadata)? != cached.own {
            return None;
        }
        let unchanged = cached.lookups.iter().all(|lookup| {
            let candidates = self.candidates(lookup.id);
            candidates
                .iter()
                .take(lookup.checked.len())
                .eq(lookup.checked.iter().map(|candidate| &candidate.path))
                && lookup.checked.iter().all(|candidate| {
                    fs::metadata(&candidate.path)
                        .ok()
                        .and_then(|metadata| fingerprint(&metadata))
                        == candidate.stamp
                })
        });
        unchanged.then_some(cached.history)
    }
}

#[derive(Serialize, Deserialize)]
struct CachedHistory {
    own: FileStamp,
    lookups: Vec<CandidateLookup>,
    history: History,
}

/// 按查找顺序记录候选，直到首个符合边界的副本。排在它前面的副本变化时也要重新选源。
#[derive(Serialize, Deserialize)]
struct CandidateLookup {
    id: Uuid,
    checked: Vec<Candidate>,
}

#[derive(Serialize, Deserialize)]
struct Candidate {
    path: PathBuf,
    stamp: Option<FileStamp>,
}

fn prefix_lines(
    reader: &mut dyn BufRead,
    boundary: Boundary,
    first_ordinal: u64,
) -> Result<usize, String> {
    #[derive(Deserialize)]
    struct Record {
        ordinal: u64,
    }

    let mut bytes = 0;
    let mut lines = 0;
    let mut next_ordinal = Some(first_ordinal);
    let mut line = Vec::new();
    while bytes < boundary.bytes {
        crate::request_control::check()?;
        line.clear();
        let read = (&mut *reader)
            .take(MAX_COMPRESSED_LINE_BYTES + 1)
            .read_until(b'\n', &mut line)
            .map_err(error_text)? as u64;
        if read == 0 || read > MAX_COMPRESSED_LINE_BYTES || line.last() != Some(&b'\n') {
            return Err("Codex 历史前缀包含不完整的记录".into());
        }
        bytes += read;
        lines += 1;
        let record: Record = serde_json::from_slice(&line).map_err(error_text)?;
        if next_ordinal != Some(record.ordinal) {
            return Err("Codex 历史前缀序号不连续".into());
        }
        next_ordinal = record.ordinal.checked_add(1);
    }
    if bytes != boundary.bytes || next_ordinal != Some(boundary.ordinal) {
        return Err("Codex 历史前缀的字节或序号边界不符".into());
    }
    Ok(lines)
}

#[derive(Clone, Serialize, Deserialize)]
struct Segment {
    path: PathBuf,
    lines: Option<usize>,
}

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct History {
    segments: Vec<Segment>,
    pub(super) error: Option<String>,
}

impl History {
    pub(super) fn paths(&self) -> impl Iterator<Item = &Path> {
        self.segments.iter().map(|segment| segment.path.as_path())
    }

    /// 新出现的同世代副本也可能改变选中的前缀。
    pub(super) fn depends_on(&self, path: &Path, candidate: Option<Uuid>) -> bool {
        self.paths().any(|segment| {
            segment.starts_with(path) || candidate.is_some_and(|id| rollout_id(segment) == Some(id))
        })
    }

    pub(super) fn stamp(&self) -> (i64, i64) {
        let mut hash = DefaultHasher::new();
        self.error.hash(&mut hash);
        for segment in &self.segments {
            segment.path.hash(&mut hash);
            segment.lines.hash(&mut hash);
            let metadata = std::fs::metadata(&segment.path).ok();
            metadata.as_ref().map(|value| value.len()).hash(&mut hash);
            metadata
                .and_then(|value| value.modified().ok())
                .hash(&mut hash);
        }
        (-1, hash.finish() as i64)
    }

    pub(super) fn lines(&self) -> Result<Box<dyn Iterator<Item = io::Result<String>>>, String> {
        let readers = self
            .segments
            .iter()
            .map(|segment| {
                let lines = jsonl_lines(&segment.path)?;
                // 每段首行是该文件的元数据，主文件负责会话身份和属性。
                Ok(match segment.lines {
                    Some(count) => Box::new(
                        lines
                            .chain(std::iter::once_with(|| {
                                Err(io::Error::new(
                                    io::ErrorKind::UnexpectedEof,
                                    "Codex 历史前缀在读取期间被截断",
                                ))
                            }))
                            .take(count)
                            .enumerate()
                            .filter_map(|(index, line)| {
                                (index != 0 || line.is_err()).then_some(line)
                            }),
                    ) as Box<dyn Iterator<Item = _>>,
                    None => lines,
                })
            })
            .collect::<Result<Vec<_>, String>>()?;
        Ok(Box::new(readers.into_iter().flatten()))
    }

    pub(super) fn annotate(&self, summary: &mut Value) {
        summary["codex_history_linked"] = Value::Bool(true);
        summary["message_permanent_delete_supported"] = Value::Bool(false);
        if let Some(error) = &self.error {
            summary["codex_history_incomplete"] = Value::String(error.clone());
        }
    }
}

pub(super) fn ensure_unreferenced(sources: &[Source], paths: &[PathBuf]) -> Result<(), String> {
    let ids = paths
        .iter()
        .filter_map(|path| rollout_id(path))
        .collect::<BTreeSet<_>>();
    if ids.is_empty() {
        return Ok(());
    }
    let deleting = paths
        .iter()
        .map(|path| path_identity(path))
        .collect::<BTreeSet<_>>();
    for root in rollout_roots(sources) {
        match std::fs::metadata(&root) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error_text(error)),
            Ok(_) => {}
        }
        for entry in codex_rollout_files(&root) {
            let entry = entry.map_err(error_text)?;
            let path = entry.path();
            if rollout_id(path).is_none() || deleting.contains(&path_identity(path)) {
                continue;
            }
            let header = session_header(path)?;
            if header["history_base"]["thread_id"]
                .as_str()
                .and_then(|id| Uuid::parse_str(id).ok())
                .is_some_and(|id| ids.contains(&id))
            {
                return Err("该 Codex 历史仍被其他会话引用，无法永久删除".into());
            }
        }
    }
    Ok(())
}
