//! 并行解析尚未缓存的独立文件，仍由主扫描线程按配置顺序去重与发布。
use super::*;
use crate::cache::{IndexCache, fingerprint};

type Parsed = ((i64, i64), (Value, String));

#[derive(Default)]
pub(super) struct Prepared {
    pub paths: HashMap<usize, Vec<PathBuf>>,
    pub rows: HashMap<(usize, PathBuf), Parsed>,
}

pub(super) fn prepare(sources: &[Source], cache: &IndexCache) -> Result<Prepared, String> {
    let mut result = Prepared::default();
    let workers = std::thread::available_parallelism()
        .map_or(1, usize::from)
        .min(4);
    if workers == 1 {
        return Ok(result);
    }
    for (rank, source) in sources.iter().enumerate() {
        if matches!(
            source.format,
            SourceFormat::Codex | SourceFormat::Claude | SourceFormat::Pi | SourceFormat::Omp
        ) {
            result.paths.insert(rank, discover_files(source));
        }
    }
    let mut jobs = Vec::new();
    for (rank, source) in sources.iter().enumerate() {
        let Some(paths) = result.paths.get(&rank) else {
            continue;
        };
        for path in paths {
            if path.extension().is_some_and(|ext| ext == "jsonl") {
                jobs.push((rank, source, path));
            }
        }
    }
    if jobs.len() < 2 {
        return Ok(result);
    }
    // 已有路径仍走常规指纹核对，避免抢先解析正在续写的活跃文件。
    let Some(cached) = cache.cached_paths()? else {
        return Ok(result);
    };
    jobs.retain(|(_, _, path)| !cached.contains(*path));
    if jobs.len() < 2 {
        return Ok(result);
    }
    // 限制并发与单次事务大小，避免长时间占用写锁。
    for batch in jobs.chunks(128) {
        crate::request_control::check()?;
        let rows = std::thread::scope(|scope| {
            let mut handles = Vec::new();
            for lane in 0..workers.min(batch.len()) {
                handles.push(scope.spawn(move || {
                    batch
                        .iter()
                        .skip(lane)
                        .step_by(workers)
                        .filter_map(|&(rank, source, path)| {
                            // 依赖其他转录、文件消失或解析错误时交回常规路径，保留诊断。
                            let stamp = fingerprint(&fs::metadata(path).ok()?)?;
                            if source.format == SourceFormat::Codex
                                && !codex_history::session_header(path).ok()?["history_base"]
                                    .is_null()
                            {
                                return None;
                            }
                            let parsed = parse_summary(path, source).ok()?;
                            Some(((rank, path.clone()), (stamp, parsed)))
                        })
                        .collect::<Vec<_>>()
                }));
            }
            let mut rows = Vec::new();
            for handle in handles {
                rows.extend(
                    handle
                        .join()
                        .map_err(|_| "并行解析会话线程异常退出".to_owned())?,
                );
            }
            Ok::<_, String>(rows)
        })?;
        let entries = rows
            .iter()
            .map(|((rank, path), (stamp, (summary, text)))| {
                (
                    path.as_path(),
                    sources[*rank].kind,
                    *stamp,
                    summary,
                    text.as_str(),
                )
            })
            .collect::<Vec<_>>();
        cache.save_batch(&entries)?;
        result.rows.extend(rows);
    }
    Ok(result)
}
