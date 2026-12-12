//! 活跃 JSONL 的解析检查点。只在已提交的索引版本上续写，保留完整回退路径。
use super::*;
use std::{fs, io::Seek, path::PathBuf};

const MAX_ACTIVE: usize = 8;
const MAX_TAIL: u64 = 1024 * 1024;

pub(crate) struct Checkpoint {
    source: Source,
    state: ParseState,
    lines: usize,
    ordinal: i64,
    digest: Sha256,
    bytes: u64,
    revision: String,
    paginated: bool,
}

pub(crate) struct Tail {
    pub checkpoint: Checkpoint,
    start: i64,
    messages: Vec<Value>,
    stamp: (i64, i64),
}

impl Tail {
    pub fn rows(&self) -> (&str, i64, &[Value]) {
        (&self.checkpoint.revision, self.start, &self.messages)
    }
}

#[derive(Default)]
pub(crate) struct AppendCache {
    active: VecDeque<(PathBuf, Checkpoint)>,
    pending: HashMap<PathBuf, Tail>,
}

impl AppendCache {
    #[cfg(test)]
    pub(crate) fn pending_start(&self, path: &Path) -> Option<i64> {
        self.pending.get(path).map(|tail| tail.start)
    }

    pub fn inherit(&mut self, other: &mut Self) {
        self.active = std::mem::take(&mut other.active);
    }

    pub fn commit(&mut self, path: &Path, mut checkpoint: Checkpoint, revision: String) {
        checkpoint.revision = revision;
        self.active.retain(|(old, _)| old != path);
        if self.active.len() >= MAX_ACTIVE {
            self.active.pop_front();
        }
        self.active.push_back((path.to_owned(), checkpoint));
    }

    pub fn take(&mut self, path: &Path, source: &Source) -> Option<Tail> {
        let tail = self.pending.remove(path)?;
        (tail.checkpoint.source == *source
            && crate::cache::fingerprint(&fs::metadata(path).ok()?)? == tail.stamp)
            .then_some(tail)
    }

    pub fn summary(&mut self, path: &Path, source: &Source) -> Result<(Value, String), String> {
        self.pending.remove(path);
        if self.pending.len() < MAX_ACTIVE
            && let Some(pos) = self
                .active
                .iter()
                .position(|(p, c)| p == path && c.source == *source)
            && let Some((_, checkpoint)) = self.active.remove(pos)
            && let Some(tail) = checkpoint.extend(path)?
        {
            let state = &tail.checkpoint.state;
            let mut summary = state.summary(path, source);
            if tail.checkpoint.paginated {
                summary["message_permanent_delete_supported"] = Value::Bool(false);
            }
            let mut search = summary_search_text(&summary);
            append_limited(&mut search, &[&state.search_text], SEARCH_TEXT_LIMIT);
            self.pending.insert(path.into(), tail);
            return Ok((summary, search));
        }
        parse_summary(path, source)
    }

    pub fn index(
        path: &Path,
        source: &Source,
        visitor: &mut dyn FnMut(&Value),
    ) -> Result<Option<Checkpoint>, String> {
        if !matches!(source.format, SourceFormat::Codex | SourceFormat::Claude)
            || !path.extension().is_some_and(|ext| ext == "jsonl")
            || fs::metadata(path).map_err(error_text)?.len() < 128 * 1024
        {
            visit_detail(path, source, visitor)?;
            return Ok(None);
        }
        let mut file = File::open(path).map_err(error_text)?;
        let metadata = file.metadata().map_err(error_text)?;
        let stamp = crate::cache::fingerprint(&metadata);
        // 回退检测与建索引读取同一文件的相同字节区间，避免中途追加的回退绕过检测。
        if source.format == SourceFormat::Codex {
            let replay =
                CodexRollback::read(BufReader::new((&mut file).take(metadata.len())).lines())?;
            if replay.present {
                visit_detail(path, source, visitor)?;
                return Ok(None);
            }
            file.rewind().map_err(error_text)?;
        }
        let mut checkpoint = Checkpoint {
            source: source.clone(),
            state: ParseState::new(path),
            lines: 0,
            ordinal: 0,
            digest: Sha256::new(),
            bytes: 0,
            revision: String::new(),
            paginated: false,
        };
        let complete = checkpoint.read(BufReader::new(file.take(metadata.len())), visitor)?;
        Ok((complete
            && stamp.is_some_and(|s| s.0 as u64 == checkpoint.bytes)
            && stamp == crate::cache::fingerprint(&fs::metadata(path).map_err(error_text)?))
        .then_some(checkpoint))
    }
}

impl Checkpoint {
    fn extend(mut self, path: &Path) -> Result<Option<Tail>, String> {
        let file = File::open(path).map_err(error_text)?;
        let Some(stamp) = crate::cache::fingerprint(&file.metadata().map_err(error_text)?) else {
            return Ok(None);
        };
        if !(1..=MAX_TAIL).contains(&(stamp.0 as u64).saturating_sub(self.bytes)) {
            return Ok(None);
        }
        // 只比较首尾无法发现旧消息的等长覆写。流式核对完整前缀，不再反序列化它。
        let mut reader = BufReader::with_capacity(128 * 1024, file);
        let mut hash = Sha256::new();
        let mut remaining = self.bytes;
        while remaining > 0 {
            crate::request_control::check()?;
            let chunk = reader.fill_buf().map_err(error_text)?;
            if chunk.is_empty() {
                return Ok(None);
            }
            let n = chunk.len().min(remaining as usize);
            hash.update(&chunk[..n]);
            reader.consume(n);
            remaining -= n as u64;
        }
        if hash.finalize() != self.digest.clone().finalize() {
            return Ok(None);
        }
        let mut messages = Vec::new();
        let start = self.ordinal;
        if !self.read(reader.take(stamp.0 as u64 - self.bytes), &mut |message| {
            messages.push(message.clone())
        })? || self.bytes != stamp.0 as u64
            || crate::cache::fingerprint(&fs::metadata(path).map_err(error_text)?) != Some(stamp)
        {
            return Ok(None);
        }
        Ok(Some(Tail {
            checkpoint: self,
            start,
            messages,
            stamp,
        }))
    }

    fn read(
        &mut self,
        mut reader: impl BufRead,
        visitor: &mut dyn FnMut(&Value),
    ) -> Result<bool, String> {
        let mut line = String::new();
        let mut valid = true;
        loop {
            crate::request_control::check()?;
            line.clear();
            let n = reader.read_line(&mut line).map_err(error_text)?;
            if n == 0 {
                break;
            }
            self.bytes += n as u64;
            self.digest.update(line.as_bytes());
            self.lines += 1;
            valid &= line.ends_with('\n');
            if line.trim().is_empty() {
                continue;
            }
            let Ok(record) = serde_json::from_str::<Value>(&line) else {
                valid = false;
                continue;
            };
            if record["type"] == "session_meta" {
                // 只有跨文件历史依赖才需要重新回放，分页标志本身只影响删除权限。
                self.paginated |= record["payload"]["history_mode"] == "paginated";
                valid &= record["payload"]["history_base"].is_null();
            }
            if record["payload"]["type"] == "thread_rolled_back" {
                valid = false;
            }
            let messages = self.state.accept(&record);
            if messages.is_empty() {
                continue;
            }
            let fingerprint = json_fingerprint(&record);
            for (i, mut message) in messages.into_iter().enumerate() {
                locate_message(&mut message, self.lines - 1, i, &fingerprint);
                visitor(&message);
                self.ordinal += 1;
            }
        }
        Ok(valid)
    }
}
