//! 手动性能基线：按启动与扫描的真实顺序逐阶段计时。
//! 从 `SESSION_VIEWER_CACHE_DIR` 只读备份缓存库，所有写入都在临时副本上执行，
//! 不以耗时作为通过条件。设置 `ALLSESSIONS_BENCH_PER_SOURCE` 时追加逐来源计时，
//! 该阶段会按来源回收副本里其他来源的摘要缓存行，只在一次性副本上运行；
//! 只启用单个来源时不做索引遍历，否则其余来源的索引会被当作过期条目删除。
use std::{collections::BTreeSet, path::PathBuf, time::Instant};

use serde_json::json;

use super::SessionStore;

const KINDS: [&str; 27] = [
    "codex",
    "codex_archived",
    "claude",
    "claude_cowork",
    "gemini",
    "antigravity",
    "grok",
    "pi",
    "omp",
    "kimi",
    "opencode",
    "kilo",
    "zcode",
    "cursor",
    "devin",
    "copilot",
    "hermes",
    "minimax_code",
    "vscode_copilot",
    "deepseek",
    "jetbrains_air",
    "workbuddy",
    "codebuddy",
    "qoder",
    "qoder_cn",
    "qoder_ide",
    "qoder_desktop",
];

#[test]
#[ignore = "手动运行可复现的合成负载"]
fn 合成刷新基线() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("codex");
    std::fs::create_dir(&root).unwrap();
    let config = crate::config::AppConfig {
        sources: super::tests::codex_roots_config(std::slice::from_ref(&root)),
        ..Default::default()
    };
    let path = dir.path().join("cache.db");
    let open = || SessionStore::with_index(&config, crate::cache::IndexCache::open_at(&path));
    let line = |i| {
        format!(
            "{}\n",
            json!({"type":"event_msg","payload":{"type":"user_message","message":format!("合成消息检索测试 {i} {}", "sample".repeat(40))}})
        )
    };
    let count = if std::env::var_os("ALLSESSIONS_BENCH_LARGE").is_some() {
        10_000
    } else {
        300
    };
    for id in 0..count {
        let mut content = format!(
            "{}\n",
            json!({"type":"session_meta","payload":{"id":id.to_string(),"history_mode":"paginated"}})
        );
        for i in 0..if id == 0 { 5000 } else { 10 } {
            content.push_str(&line(i));
        }
        std::fs::write(root.join(format!("{id}.jsonl")), content).unwrap();
    }
    let mut store = open();
    let now = Instant::now();
    store.refresh().unwrap();
    let cold = ms(now);
    let now = Instant::now();
    let mut warm = open();
    warm.warm_batch(true);
    assert_eq!(warm.records.len(), 128);
    let preview = ms(now);
    warm.warm_from_cache();
    assert_eq!(warm.records.len(), count);
    let load = ms(now);
    let now = Instant::now();
    warm.refresh().unwrap();
    let repeat = ms(now);
    let now = Instant::now();
    for _ in 0..10 {
        store.publish_metadata_from(&warm);
    }
    let publish = ms(now);
    let now = Instant::now();
    let result = warm
        .search(
            &std::collections::HashMap::from([
                ("q".into(), "4999".into()),
                ("role".into(), "user".into()),
            ]),
            &crate::workspace::WorkspaceSnapshot::default(),
        )
        .unwrap();
    assert_eq!(result["total"], 1);
    let search = ms(now);
    let file = root.join("0.jsonl");
    let mut times = Vec::new();
    for i in 5000..5003 {
        use std::io::Write;
        std::fs::OpenOptions::new()
            .append(true)
            .open(&file)
            .unwrap()
            .write_all(line(i).as_bytes())
            .unwrap();
        let now = Instant::now();
        warm.refresh_paths(&BTreeSet::from([file.clone()])).unwrap();
        times.push(ms(now));
    }
    eprintln!(
        "合成耗时(ms) 会话={count} 冷启动={cold} 首批={preview} 热加载={load} 重扫={repeat} 发布十次={publish} 搜索={search} 追加={times:?}"
    );
}

fn ms(started: Instant) -> u128 {
    started.elapsed().as_millis()
}

/// 各来源扫描诊断中的错误总数，用于确认提速没有改变解析结果。
fn error_count(store: &SessionStore) -> u64 {
    store.diagnostics()["sources"]
        .as_object()
        .map(|sources| {
            sources
                .values()
                .map(|entry| entry["error_count"].as_u64().unwrap_or(0))
                .sum()
        })
        .unwrap_or(0)
}

/// 只启用一个来源：其余来源显式配置为空列表（等同设置页停用）。
fn only(kind: &str) -> crate::config::SourceRoots {
    let mut value = serde_json::to_value(crate::config::SourceRoots::default()).unwrap();
    for other in KINDS {
        if other != kind {
            value[other] = json!([]);
        }
    }
    serde_json::from_value(value).unwrap()
}

fn snapshot_cache(directory: &std::path::Path) -> tempfile::TempDir {
    let temp = tempfile::tempdir().expect("创建临时缓存目录");
    let source = rusqlite::Connection::open_with_flags(
        directory.join("session-index.sqlite"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .expect("只读打开基准输入库");
    source
        .backup(
            rusqlite::MAIN_DB,
            temp.path().join("session-index.sqlite"),
            rusqlite::backup::NO_PROGRESS,
        )
        .expect("备份基准输入库");
    temp
}

#[test]
fn 基准只修改临时副本() {
    let input = tempfile::tempdir().unwrap();
    let db = rusqlite::Connection::open(input.path().join("session-index.sqlite")).unwrap();
    db.execute_batch(
        "pragma journal_mode=wal; create table marker(x); insert into marker values(1)",
    )
    .unwrap();
    let temp = snapshot_cache(input.path());
    let copy = rusqlite::Connection::open(temp.path().join("session-index.sqlite")).unwrap();
    assert_eq!(copy.execute("delete from marker", []).unwrap(), 1);
    assert_eq!(
        db.query_row("select x from marker", [], |row| row.get::<_, i32>(0))
            .unwrap(),
        1
    );
}

#[test]
#[ignore = "手动性能测量：SESSION_VIEWER_CACHE_DIR 须指向缓存库，不以耗时作为通过条件"]
fn 启动与扫描分阶段基线() {
    let Some(directory) = std::env::var_os("SESSION_VIEWER_CACHE_DIR").map(PathBuf::from) else {
        eprintln!("未设置 SESSION_VIEWER_CACHE_DIR，跳过");
        return;
    };
    let temp = snapshot_cache(&directory);
    let path = temp.path().join("session-index.sqlite");
    let config = crate::config::AppConfig::default();

    let started = Instant::now();
    let cache = crate::cache::IndexCache::open_isolated(&path).expect("打开缓存副本");
    eprintln!("打开缓存库（两个连接）        {:>6} ms", ms(started));
    let mut store = SessionStore::with_index(&config, cache);

    let started = Instant::now();
    store.warm_from_cache();
    eprintln!(
        "热启动装载缓存                {:>6} ms  {} 条",
        ms(started),
        store.summaries.len()
    );

    for round in 1..=2 {
        let started = Instant::now();
        store.refresh_metadata().expect("刷新元数据");
        eprintln!(
            "元数据扫描（全量，第 {round} 次）  {:>6} ms  {} 条  诊断错误={}",
            ms(started),
            store.summaries.len(),
            error_count(&store)
        );
    }

    // 首轮按来源拆开计时：合计即首次启动的追赶成本（距上次运行以来变过的
    // 会话要重建索引），用来定位大头落在哪种来源。
    let mut kinds = store
        .records
        .values()
        .map(|record| record.source.kind)
        .collect::<Vec<_>>();
    kinds.sort_unstable();
    kinds.dedup();
    let started = Instant::now();
    let mut first_pass_slow = Vec::new();
    for kind in kinds {
        // 与 rebuild_search_index_scoped 的枚举顺序一致（都是 records 的迭代顺序），
        // 进度回调给出的序号才能对应回具体会话。
        let scoped = store
            .records
            .iter()
            .filter(|(_, record)| record.source.kind == kind)
            .map(|(key, _)| key.clone())
            .collect::<Vec<_>>();
        let keys = scoped.iter().cloned().collect::<BTreeSet<_>>();
        let step_started = Instant::now();
        let mut record_started = Instant::now();
        let count = keys.len();
        let changed = store
            .rebuild_search_index_scoped(&super::IndexScope::Keys(keys), |processed, _| {
                let step = record_started.elapsed();
                record_started = Instant::now();
                if step.as_millis() >= 100 {
                    first_pass_slow.push((kind, scoped[processed - 1].clone(), step.as_millis()));
                }
                Ok(())
            })
            .expect("按来源核对索引");
        eprintln!(
            "  索引核对 {kind:<16} {:>5} 条  {:>6} ms  changed={changed}",
            count,
            ms(step_started)
        );
    }
    eprintln!("首轮超过 100 ms 的记录（来源, 键, ms）：");
    for (kind, key, step) in &first_pass_slow {
        let record = &store.records[key];
        eprintln!(
            "  {kind:<14} {key:<60} {step:>6} ms  检索文本 {} 字节",
            record.search_text.len()
        );
    }
    eprintln!("索引遍历（首轮，按来源合计）  {:>6} ms", ms(started));

    // 之后再遍历两轮：全部指纹命中，只剩核对本身的开销。单条记录超过 100 ms
    // 时记录其序号与耗时。
    let order = store.records.keys().cloned().collect::<Vec<_>>();
    let mut slow = Vec::new();
    for round in 2..=3 {
        let started = Instant::now();
        let mut step_started = Instant::now();
        let changed = store
            .rebuild_search_index_with_progress(|processed, _| {
                let step = step_started.elapsed();
                step_started = Instant::now();
                if step.as_millis() >= 100 {
                    slow.push((round, processed, step.as_millis()));
                }
                Ok(())
            })
            .expect("重建搜索索引");
        eprintln!(
            "索引遍历（第 {round} 次）          {:>6} ms  changed={changed}",
            ms(started)
        );
    }
    eprintln!("后续各轮超过 100 ms 的记录：");
    for (round, position, step) in &slow {
        let record = &store.records[&order[position - 1]];
        let metadata = std::fs::metadata(&record.path).ok();
        eprintln!(
            "  第 {round} 轮  {}  {step:>6} ms  文件 {:?} 字节  修改时间 {:?}",
            order[position - 1],
            metadata.as_ref().map(|value| value.len()),
            metadata.and_then(|value| value.modified().ok())
        );
    }

    let mut working = SessionStore::with_index(&config, crate::cache::IndexCache::disabled());
    let started = Instant::now();
    working.publish_metadata_from(&store);
    eprintln!("publish_metadata_from 克隆    {:>6} ms", ms(started));

    if std::env::var_os("ALLSESSIONS_BENCH_PER_SOURCE").is_none() {
        return;
    }
    eprintln!("--- 逐来源：元数据扫描两轮 ---");
    for kind in KINDS {
        let config = crate::config::AppConfig {
            sources: only(kind),
            ..Default::default()
        };
        let cache = crate::cache::IndexCache::open_isolated(&path).expect("打开缓存副本");
        let mut store = SessionStore::with_index(&config, cache);
        let started = Instant::now();
        store.refresh_metadata().expect("刷新元数据");
        let first = ms(started);
        let started = Instant::now();
        store.refresh_metadata().expect("刷新元数据");
        eprintln!(
            "{kind:<15} {:>5} 条  scan#1={first:>6}  scan#2={:>6} ms",
            store.summaries.len(),
            ms(started)
        );
    }
}
