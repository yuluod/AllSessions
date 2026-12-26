//! 扫描与刷新:全量/增量元数据刷新、来源解析与搜索索引重建。
use std::collections::{BTreeSet, HashMap, hash_map::Entry};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::Value;

use super::helpers::{
    diagnostic_source_kind, error_text, is_placeholder_session, search_fingerprint, timestamp_of,
};
use super::mutation::session_backup_paths;
use super::parse::parse_summary;
use super::roots::{
    codex_rollout_counterpart, codex_rollout_name, configured_sources, discover_files,
    is_compressed_codex_rollout, opencode_event_matches, path_identity, source_matches_path,
};
use super::{
    DetailLocator, IndexScope, ScanDiagnostics, SessionStore, Source, SourceFormat, StoredSession,
    antigravity, codex_history, copilot, crush, cursor, devin, gemini, grok, hermes, jetbrains_air,
    kimi, minimax_code, opencode, vscode_copilot,
};

mod cold;

fn insert_file_record(
    records: &mut HashMap<String, Arc<StoredSession>>,
    key: String,
    candidate: StoredSession,
) {
    match records.entry(key) {
        Entry::Vacant(slot) => {
            slot.insert(Arc::new(candidate));
        }
        Entry::Occupied(mut slot) => {
            let current = slot.get();
            if candidate.source.root != current.source.root {
                return;
            }
            let preferred = match candidate.source.format {
                SourceFormat::Codex => codex_rollout_name(&candidate.path)
                    .zip(codex_rollout_name(&current.path))
                    .is_some_and(
                        |((stamp, id, generation), (old_stamp, old_id, old_generation))| {
                            id == old_id
                                && candidate.summary["id"]
                                    .as_str()
                                    .and_then(|value| uuid::Uuid::parse_str(value).ok())
                                    == Some(id)
                                && (generation.is_some() || old_generation.is_some())
                                && (stamp, generation) > (old_stamp, old_generation)
                        },
                    ),
                SourceFormat::VsCodeCopilot => {
                    let priority = |record: &StoredSession| {
                        (
                            record.summary["last_timestamp"]
                                .as_str()
                                .unwrap_or_default()
                                .to_owned(),
                            record.summary["event_count"].as_u64().unwrap_or_default(),
                            fs::metadata(&record.path)
                                .and_then(|metadata| metadata.modified())
                                .ok(),
                            record
                                .path
                                .parent()
                                .and_then(Path::file_name)
                                .is_some_and(|name| name == "chatSessions"),
                            record.path.extension().is_some_and(|ext| ext == "jsonl"),
                        )
                    };
                    priority(&candidate) > priority(current)
                }
                _ => false,
            };
            if preferred {
                slot.insert(Arc::new(candidate));
            }
        }
    }
}

/// 同一 Antigravity 会话跨桌面版/CLI 多根出现时，优先保留带完整转录 JSONL 的记录；
/// 全量刷新与热启动共用此规则，避免启动先显示回退摘要后再切换正文。
fn insert_antigravity_record(
    records: &mut HashMap<String, Arc<StoredSession>>,
    key: String,
    record: StoredSession,
) {
    let has_transcript = matches!(
        record.detail_locator,
        Some(DetailLocator::Antigravity(ref locator)) if locator.transcript_path.is_some()
    );
    match records.entry(key) {
        Entry::Vacant(slot) => {
            slot.insert(Arc::new(record));
        }
        Entry::Occupied(mut slot) => {
            let existing_fallback = matches!(
                slot.get().detail_locator,
                Some(DetailLocator::Antigravity(ref locator)) if locator.transcript_path.is_none()
            );
            if has_transcript && existing_fallback {
                slot.insert(Arc::new(record));
            }
        }
    }
}

impl SessionStore {
    /// 仅测试使用：同步完成摘要刷新和索引重建。后端运行时走
    /// scan_locked 的两阶段路径，不在会话锁内做全量重建。
    #[cfg(test)]
    pub fn refresh(&mut self) -> Result<(), String> {
        self.refresh_metadata()?;
        self.rebuild_search_index()
    }

    pub fn refresh_metadata(&mut self) -> Result<(), String> {
        self.refresh_metadata_for_project(None)
    }

    /// 只重新解析给定格式的来源，其余来源沿用现有记录；返回需要核对索引的会话键。
    ///
    /// 增量刷新总是重扫同一格式的全部来源：同一格式的多个根目录（Codex 的
    /// sessions 与 archived_sessions、Claude 新旧布局、Devin 的 CLI 与桌面镜像）
    /// 之间会按会话键去重，只扫其中一个会得到与全量刷新不同的结果。不同格式
    /// 的会话键种类不同、互不冲突，所以其余格式的记录可以原样保留。
    fn refresh_sources(&mut self, group: &[SourceFormat]) -> Result<BTreeSet<String>, String> {
        self.refresh_metadata_inner(None, Some(group))
    }

    fn refresh_metadata_for_project(&mut self, project: Option<&Path>) -> Result<(), String> {
        // 来源目录可能在启动后才被创建，每次全量刷新重新解析来源。
        self.resolve_sources();
        self.refresh_metadata_inner(project, None).map(|_| ())
    }

    /// `group` 为 Some 时只解析这些格式的来源，其余来源的记录与诊断保持不变，
    /// 也不回收缓存行（回收需要全部来源的活跃路径）。返回需要核对索引的会话键。
    fn refresh_metadata_inner(
        &mut self,
        project: Option<&Path>,
        group: Option<&[SourceFormat]>,
    ) -> Result<BTreeSet<String>, String> {
        self.index_cache.revisions.clear();
        let mut diagnostics = match group {
            // 分组刷新沿用未涉及来源的诊断，只重置本次重扫种类的条目。
            Some(_) => {
                let mut previous = self.scan_diagnostics.clone();
                previous.touch();
                previous
            }
            None => ScanDiagnostics::started(),
        };
        let mut next = HashMap::new();
        let mut active_paths = BTreeSet::new();
        let mut rescanned = BTreeSet::new();
        let mut previous = HashMap::new();
        if let Some(group) = group {
            for (key, record) in std::mem::take(&mut self.records) {
                if group.contains(&record.source.format) {
                    previous.insert(key, record);
                } else {
                    next.insert(key, record);
                }
            }
            for source in &self.sources {
                if group.contains(&source.format) {
                    diagnostics
                        .sources
                        .remove(diagnostic_source_kind(source.kind));
                }
            }
        }
        let mut cold = if group.is_none() && project.is_none() {
            cold::prepare(&self.sources, &self.index_cache)?
        } else {
            cold::Prepared::default()
        };
        let codex = codex_history::Catalog::new(&self.sources);
        for (rank, source) in self.sources.iter().enumerate() {
            if group.is_some_and(|group| !group.contains(&source.format)) {
                continue;
            }
            let diagnostic_kind = diagnostic_source_kind(source.kind).to_string();
            if matches!(source.format, SourceFormat::Gemini) {
                let parsed = match gemini::parse_source(source, &self.index_cache) {
                    Ok(parsed) => parsed,
                    Err(error) => {
                        diagnostics.record_error(&diagnostic_kind, &source.root, &error);
                        eprintln!("无法解析 Gemini 来源：{error}");
                        continue;
                    }
                };
                for path in &parsed.active_paths {
                    diagnostics.discover(&diagnostic_kind, Path::new(path));
                    active_paths.insert(path.clone());
                    active_paths.insert(path_identity(Path::new(path)));
                }
                for (path, error) in &parsed.errors {
                    diagnostics.record_error(&diagnostic_kind, path, error);
                }
                for session in parsed.sessions {
                    let key = session.summary["_key"]
                        .as_str()
                        .unwrap_or_default()
                        .to_string();
                    next.entry(key).or_insert_with(|| {
                        Arc::new(StoredSession {
                            search_text: session.search_text,
                            summary: session.summary,
                            source: source.clone(),
                            path: session.path,
                            detail_locator: Some(DetailLocator::Gemini(session.detail_locator)),
                        })
                    });
                }
                continue;
            }
            if matches!(source.format, SourceFormat::Cursor) {
                if !source.root.exists() {
                    continue;
                }
                match cursor::parse_source(source, &self.index_cache) {
                    Ok(parsed) => {
                        for (path, id, error) in parsed.errors {
                            diagnostics.record_session_error(&diagnostic_kind, &path, &id, &error);
                        }
                        for (path, id, reason) in parsed.unsupported {
                            diagnostics.record_unsupported(&diagnostic_kind, &path, &id, &reason);
                        }
                        for record in parsed.records {
                            diagnostics.discover(&diagnostic_kind, &record.path);
                            active_paths.insert(record.path.to_string_lossy().into_owned());
                            let key = record.summary["_key"]
                                .as_str()
                                .unwrap_or_default()
                                .to_string();
                            next.entry(key).or_insert_with(|| Arc::new(record));
                        }
                    }
                    Err(error) => diagnostics.record_error(&diagnostic_kind, &source.root, &error),
                }
                continue;
            }
            if matches!(source.format, SourceFormat::OpenCode | SourceFormat::Kilo) {
                if !source.root.exists() {
                    continue;
                }
                let parsed = match opencode::parse_source(source, &self.index_cache) {
                    Ok(parsed) => parsed,
                    Err(error) => {
                        diagnostics.record_error(&diagnostic_kind, &source.root, &error);
                        eprintln!("无法解析 {} 来源：{error}", source.display_name);
                        continue;
                    }
                };
                for path in &parsed.active_paths {
                    diagnostics.discover(&diagnostic_kind, Path::new(path));
                    active_paths.insert(path.clone());
                    active_paths.insert(path_identity(Path::new(path)));
                }
                for session in parsed.sessions {
                    let key = session.summary["_key"]
                        .as_str()
                        .unwrap_or_default()
                        .to_string();
                    next.entry(key).or_insert_with(|| {
                        Arc::new(StoredSession {
                            search_text: session.search_text,
                            summary: session.summary,
                            source: source.clone(),
                            path: session.path,
                            detail_locator: Some(DetailLocator::OpenCode(session.detail_locator)),
                        })
                    });
                }
                continue;
            }
            if matches!(source.format, SourceFormat::ZCode | SourceFormat::QoderDb) {
                if !source.root.exists() {
                    continue;
                }
                let parsed = match super::session_db::parse_source(source, &self.index_cache) {
                    Ok(parsed) => parsed,
                    Err(error) => {
                        diagnostics.record_error(&diagnostic_kind, &source.root, &error);
                        eprintln!("无法解析 {} 来源：{error}", source.display_name);
                        continue;
                    }
                };
                for path in &parsed.active_paths {
                    diagnostics.discover(&diagnostic_kind, Path::new(path));
                    active_paths.insert(path.clone());
                    active_paths.insert(path_identity(Path::new(path)));
                }
                for session in parsed.sessions {
                    let key = session.summary["_key"]
                        .as_str()
                        .unwrap_or_default()
                        .to_string();
                    next.entry(key).or_insert_with(|| {
                        Arc::new(StoredSession {
                            search_text: session.search_text,
                            summary: session.summary,
                            source: source.clone(),
                            path: session.path,
                            detail_locator: Some(DetailLocator::SessionDb(session.detail_locator)),
                        })
                    });
                }
                continue;
            }
            if matches!(source.format, SourceFormat::Devin) {
                if !source.root.exists() {
                    continue;
                }
                match devin::parse_source(source, &self.index_cache) {
                    Ok(parsed) => {
                        for (path, id, error) in parsed.errors {
                            diagnostics.record_session_error(&diagnostic_kind, &path, &id, &error);
                        }
                        for path in &parsed.active_paths {
                            diagnostics.discover(&diagnostic_kind, Path::new(path));
                            active_paths.insert(path.clone());
                            active_paths.insert(path_identity(Path::new(path)));
                        }
                        for session in parsed.sessions {
                            let key = session.summary["_key"]
                                .as_str()
                                .unwrap_or_default()
                                .to_string();
                            let cli = session.detail_locator.cli;
                            let record = StoredSession {
                                search_text: session.search_text,
                                summary: session.summary,
                                source: source.clone(),
                                path: session.path,
                                detail_locator: Some(DetailLocator::Devin(session.detail_locator)),
                            };
                            match next.entry(key) {
                                Entry::Vacant(slot) => {
                                    slot.insert(Arc::new(record));
                                }
                                Entry::Occupied(mut slot) => {
                                    // 桌面版镜像的 CLI 会话与 CLI 库记录冲突时，
                                    // 以 CLI 聚合库为准（镜像可能滞后）。
                                    let mirror_only = matches!(
                                        slot.get().detail_locator,
                                        Some(DetailLocator::Devin(ref locator))
                                            if !locator.cli
                                    );
                                    if cli && mirror_only {
                                        slot.insert(Arc::new(record));
                                    }
                                }
                            }
                        }
                    }
                    Err(error) => diagnostics.record_error(&diagnostic_kind, &source.root, &error),
                }
                continue;
            }
            if matches!(source.format, SourceFormat::Hermes) {
                if !source.root.exists() {
                    continue;
                }
                match hermes::parse_source(source, &self.index_cache) {
                    Ok(parsed) => {
                        for (path, id, error) in parsed.errors {
                            diagnostics.record_session_error(&diagnostic_kind, &path, &id, &error);
                        }
                        for path in &parsed.active_paths {
                            diagnostics.discover(&diagnostic_kind, Path::new(path));
                            active_paths.insert(path.clone());
                            active_paths.insert(path_identity(Path::new(path)));
                        }
                        for session in parsed.sessions {
                            let key = session.summary["_key"]
                                .as_str()
                                .unwrap_or_default()
                                .to_string();
                            next.entry(key).or_insert_with(|| {
                                Arc::new(StoredSession {
                                    search_text: session.search_text,
                                    summary: session.summary,
                                    source: source.clone(),
                                    path: session.path,
                                    detail_locator: Some(DetailLocator::Hermes(
                                        session.detail_locator,
                                    )),
                                })
                            });
                        }
                    }
                    Err(error) => diagnostics.record_error(&diagnostic_kind, &source.root, &error),
                }
                continue;
            }
            if source.format == SourceFormat::MiniMaxCode {
                match source.root.try_exists() {
                    Ok(false) => continue,
                    Ok(true) => {}
                    Err(error) => {
                        diagnostics.record_error(
                            &diagnostic_kind,
                            &source.root,
                            &error_text(error),
                        );
                        continue;
                    }
                }
                diagnostics.discover(&diagnostic_kind, &source.root);
                active_paths.insert(path_identity(&source.root));
                match minimax_code::parse_source(source, &self.index_cache) {
                    Ok(parsed) => {
                        for (id, error) in parsed.errors {
                            diagnostics.record_session_error(
                                &diagnostic_kind,
                                &source.root,
                                &id,
                                &error,
                            );
                        }
                        for session in parsed.sessions {
                            let key = session.summary["_key"]
                                .as_str()
                                .unwrap_or_default()
                                .to_owned();
                            next.entry(key).or_insert_with(|| {
                                Arc::new(StoredSession {
                                    search_text: session.search_text,
                                    summary: session.summary,
                                    source: source.clone(),
                                    path: source.root.clone(),
                                    detail_locator: Some(DetailLocator::MiniMaxCode(
                                        session.locator,
                                    )),
                                })
                            });
                        }
                    }
                    Err(error) => diagnostics.record_error(&diagnostic_kind, &source.root, &error),
                }
                continue;
            }
            if source.format == SourceFormat::Crush {
                match source.root.try_exists() {
                    Ok(false) => continue,
                    Ok(true) => {}
                    Err(error) => {
                        diagnostics.record_error(
                            &diagnostic_kind,
                            &source.root,
                            &error_text(error),
                        );
                        continue;
                    }
                }
                diagnostics.discover(&diagnostic_kind, &source.root);
                active_paths.insert(path_identity(&source.root));
                match crush::parse_source(source, &self.index_cache) {
                    Ok(parsed) => {
                        for (id, error) in parsed.errors {
                            diagnostics.record_session_error(
                                &diagnostic_kind,
                                &source.root,
                                &id,
                                &error,
                            );
                        }
                        for session in parsed.sessions {
                            let key = session.summary["_key"]
                                .as_str()
                                .unwrap_or_default()
                                .to_owned();
                            next.entry(key).or_insert_with(|| {
                                Arc::new(StoredSession {
                                    search_text: session.search_text,
                                    summary: session.summary,
                                    source: source.clone(),
                                    path: session.path,
                                    detail_locator: Some(DetailLocator::Crush(session.locator)),
                                })
                            });
                        }
                    }
                    Err(error) => diagnostics.record_error(&diagnostic_kind, &source.root, &error),
                }
                continue;
            }
            if matches!(source.format, SourceFormat::Antigravity) {
                if !source.root.exists() {
                    continue;
                }
                match antigravity::parse_source(source, &self.index_cache) {
                    Ok(parsed) => {
                        for (path, id, error) in parsed.errors {
                            diagnostics.record_session_error(&diagnostic_kind, &path, &id, &error);
                        }
                        for path in &parsed.active_paths {
                            diagnostics.discover(&diagnostic_kind, Path::new(path));
                            active_paths.insert(path.clone());
                            active_paths.insert(path_identity(Path::new(path)));
                        }
                        for session in parsed.sessions {
                            let key = session.summary["_key"]
                                .as_str()
                                .unwrap_or_default()
                                .to_string();
                            let record = StoredSession {
                                search_text: session.search_text,
                                summary: session.summary,
                                source: source.clone(),
                                path: session.path,
                                detail_locator: Some(DetailLocator::Antigravity(
                                    session.detail_locator,
                                )),
                            };
                            insert_antigravity_record(&mut next, key, record);
                        }
                    }
                    Err(error) => diagnostics.record_error(&diagnostic_kind, &source.root, &error),
                }
                continue;
            }
            for path in cold
                .paths
                .remove(&rank)
                .unwrap_or_else(|| discover_files(source))
            {
                diagnostics.discover(&diagnostic_kind, &path);
                let path_key = path_identity(&path);
                if !active_paths.insert(path_key) {
                    continue;
                }
                active_paths.insert(path.to_string_lossy().into_owned());
                let metadata = match fs::metadata(&path) {
                    Ok(value) => value,
                    Err(error) => {
                        diagnostics.record_error(
                            &diagnostic_kind,
                            &path,
                            &format!("无法读取文件元数据：{error}"),
                        );
                        continue;
                    }
                };
                let mut detail_locator = None;
                // 命中摘要缓存即文件未变，搜索指纹随之未变，不必再核对索引。
                let mut reused = false;
                let parsed = if let Some((stamp, summary)) = cold.rows.remove(&(rank, path.clone()))
                    && Some(stamp) == crate::cache::fingerprint(&metadata)
                {
                    Ok(summary)
                } else if source.format == SourceFormat::Codex {
                    if let Some(cached) =
                        self.index_cache.scan_file(&path, source.kind, &metadata)?
                    {
                        reused = true;
                        Ok((cached.summary, cached.search_text))
                    } else {
                        match codex.history_cached(&self.index_cache, &path, &metadata) {
                            Ok(Some(history)) => {
                                let stamp = history.stamp();
                                let parsed = match self.index_cache.get_stamped(
                                    &path,
                                    source.kind,
                                    &stamp,
                                ) {
                                    Some(cached) => {
                                        reused = true;
                                        Ok((cached.summary, cached.search_text))
                                    }
                                    None => {
                                        let parsed = super::parse::parse_summary_with_history(
                                            &path,
                                            source,
                                            Some(&history),
                                        );
                                        if let Ok((summary, search_text)) = &parsed {
                                            self.index_cache.put_stamped(
                                                &path,
                                                source.kind,
                                                &stamp,
                                                summary,
                                                search_text,
                                            );
                                        }
                                        parsed
                                    }
                                };
                                if let Some(error) = &history.error {
                                    diagnostics.record_error(&diagnostic_kind, &path, error);
                                }
                                detail_locator = Some(DetailLocator::Codex(history));
                                parsed
                            }
                            Ok(None) => {
                                let parsed = self.index_cache.append.summary(&path, source);
                                if let Ok((summary, search_text)) = &parsed {
                                    self.index_cache.put(
                                        &path,
                                        source.kind,
                                        &metadata,
                                        summary,
                                        search_text,
                                    );
                                }
                                parsed
                            }
                            Err(error) => Err(error),
                        }
                    }
                } else if (source.format == SourceFormat::Claude
                    && path.extension().is_some_and(|ext| ext == "json"))
                    || matches!(
                        source.format,
                        SourceFormat::Kimi
                            | SourceFormat::Copilot
                            | SourceFormat::Grok
                            | SourceFormat::JetBrainsAir
                            | SourceFormat::VsCodeCopilot
                    )
                {
                    // 部分来源的标题、目录或可见性存放在相邻文件里，
                    // 用「事件文件 + 相邻元数据」的复合指纹做逐文件缓存，
                    // 元数据变化后不会命中旧摘要。Cowork 的任务元数据命名
                    // 不定且分散，复合指纹不可靠，保持每次直读（会话量小）。
                    let stamp = match source.format {
                        SourceFormat::Claude => super::mixed_stamp(&session_backup_paths(&path)),
                        SourceFormat::Kimi => kimi::cache_stamp(source, &path),
                        SourceFormat::Copilot => copilot::cache_stamp(&path),
                        SourceFormat::JetBrainsAir => jetbrains_air::cache_stamp(&path),
                        SourceFormat::VsCodeCopilot => vscode_copilot::cache_stamp(&path),
                        _ => grok::cache_stamp(&path),
                    };
                    match self.index_cache.get_stamped(&path, source.kind, &stamp) {
                        Some(cached) => {
                            reused = true;
                            Ok((cached.summary, cached.search_text))
                        }
                        None => {
                            let parsed = self.index_cache.append.summary(&path, source);
                            if let Ok((summary, search_text)) = &parsed {
                                self.index_cache.put_stamped(
                                    &path,
                                    source.kind,
                                    &stamp,
                                    summary,
                                    search_text,
                                );
                            }
                            parsed
                        }
                    }
                } else if matches!(source.format, SourceFormat::ClaudeCowork) {
                    parse_summary(&path, source)
                } else {
                    match self.index_cache.scan_file(&path, source.kind, &metadata)? {
                        Some(cached) => {
                            reused = true;
                            Ok((cached.summary, cached.search_text))
                        }
                        None => {
                            // 命中时不再回写：每次启动对未变文件重复 UPSERT
                            // 是 WAL 无限膨胀的主要来源。
                            let parsed = self.index_cache.append.summary(&path, source);
                            if let Ok((summary, search_text)) = &parsed {
                                self.index_cache.put(
                                    &path,
                                    source.kind,
                                    &metadata,
                                    summary,
                                    search_text,
                                );
                            }
                            parsed
                        }
                    }
                };
                match parsed {
                    Ok((summary, search_text)) => {
                        if is_placeholder_session(source, &summary) {
                            continue;
                        }
                        let key = summary["_key"].as_str().unwrap_or_default().to_string();
                        if !reused {
                            rescanned.insert(key.clone());
                        }
                        insert_file_record(
                            &mut next,
                            key,
                            StoredSession {
                                summary,
                                search_text,
                                source: source.clone(),
                                path,
                                detail_locator,
                            },
                        );
                    }
                    Err(error) => {
                        diagnostics.record_error(&diagnostic_kind, &path, &error);
                        eprintln!("无法解析会话摘要（{}）：{error}", path.display());
                    }
                }
            }
        }
        if group.is_none() {
            self.index_cache.prune(&active_paths);
            // DB 型来源按「来源 + 缓存键路径」回收整源 blob；根目录被重定向
            // 或工具卸载后没有别的失效路径，防止过期负载在库里无限累积。
            let mut active_sources = BTreeSet::new();
            for source in &self.sources {
                let key = match source.format {
                    SourceFormat::OpenCode | SourceFormat::Kilo => {
                        Some(opencode::cache_key(source))
                    }
                    SourceFormat::ZCode | SourceFormat::QoderDb => {
                        Some(super::session_db::cache_key(source))
                    }
                    SourceFormat::Cursor => Some(cursor::cache_key(source)),
                    SourceFormat::Devin => Some(devin::cache_key(source)),
                    SourceFormat::Hermes => Some(hermes::cache_key(source)),
                    SourceFormat::MiniMaxCode => Some(source.root.clone()),
                    SourceFormat::Crush => Some(source.root.clone()),
                    SourceFormat::Antigravity => Some(antigravity::cache_key(source)),
                    _ => None,
                };
                if let Some(path) = key {
                    active_sources
                        .insert((source.kind.to_string(), path.to_string_lossy().into_owned()));
                }
            }
            self.index_cache.prune_sources(&active_sources);
        } else {
            // 聚合来源和切换副本的会话需要重新核对。详情读取失败还可能留下
            // 有摘要却没有索引的记录，在同一快照内找出这些需要重试的会话。
            self.index_cache.search.read_snapshot(|snapshot| {
                for (key, record) in &next {
                    if !group.is_some_and(|formats| formats.contains(&record.source.format))
                        || rescanned.contains(key)
                    {
                        continue;
                    }
                    let switched = previous
                        .get(key)
                        .is_none_or(|old| old.path != record.path || old.source != record.source);
                    let aggregated =
                        !matches!(record.detail_locator, None | Some(DetailLocator::Codex(_)));
                    if switched || aggregated || snapshot.revision(key)?.is_none() {
                        rescanned.insert(key.clone());
                    }
                }
                Ok(())
            })?;
        }
        if let Some(project) = project {
            let mut scoped_paths = HashMap::new();
            next.retain(|_, record| {
                let Some(cwd) = record.summary["cwd"].as_str() else {
                    return false;
                };
                *scoped_paths.entry(cwd.to_owned()).or_insert_with(|| {
                    let cwd = Path::new(cwd);
                    cwd == project
                        || (cwd.is_absolute()
                            && fs::canonicalize(cwd).is_ok_and(|path| path == project))
                })
            });
        }
        self.records = next;
        self.scan_diagnostics = diagnostics;
        if group.is_some() {
            for (key, old) in previous {
                if let Some(record) = self.records.get_mut(&key) {
                    if !rescanned.contains(&key) {
                        *record = old;
                    }
                } else {
                    rescanned.insert(key);
                }
            }
        } else {
            self.rebuild_summary_list();
        }
        Ok(rescanned)
    }

    #[cfg(feature = "mcp-prototype")]
    pub(crate) fn refresh_project_metadata(&mut self, project: &Path) -> Result<(), String> {
        self.refresh_metadata_for_project(Some(project))
    }

    pub fn refresh_paths(&mut self, paths: &BTreeSet<PathBuf>) -> Result<bool, String> {
        let Some(scope) = self.refresh_paths_metadata(paths)? else {
            return Ok(false);
        };
        self.rebuild_search_index_scoped(&scope, |_, _| Ok(()))?;
        Ok(true)
    }

    /// 监听到的路径变化是否需要重扫该来源：会话跨文件、标题等元数据存放在相邻
    /// 文件、或同名副本的创建与删除分批到达时，单路径更新无法可靠重建聚合结果
    /// 或来源优先级。
    fn path_needs_source_refresh(&self, source: &Source, path: &Path) -> bool {
        let belongs_to_source = if matches!(source.format, SourceFormat::Gemini) {
            gemini::matches_path(&source.root, path)
        } else if source.format == SourceFormat::Claude {
            path.starts_with(&source.root)
                || (source.root.ends_with("sessions")
                    && path.file_name().is_some_and(|name| name == "history.jsonl")
                    && path.parent() == source.root.parent())
        } else if matches!(source.format, SourceFormat::ClaudeCowork) {
            super::claude_cowork::event_matches(&source.root, path)
        } else if matches!(source.format, SourceFormat::Cursor) {
            cursor::matches_path(&source.root, path)
        } else if matches!(source.format, SourceFormat::Devin) {
            devin::matches_path(&source.root, path)
        } else if matches!(source.format, SourceFormat::Hermes) {
            hermes::matches_path(&source.root, path)
        } else if matches!(source.format, SourceFormat::Antigravity) {
            antigravity::matches_path(&source.root, path)
        } else if matches!(
            source.format,
            SourceFormat::OpenCode
                | SourceFormat::Kilo
                | SourceFormat::ZCode
                | SourceFormat::QoderDb
                | SourceFormat::MiniMaxCode
                | SourceFormat::Crush
        ) {
            opencode_event_matches(&source.root, path)
        } else {
            path.starts_with(&source.root)
        };
        if !belongs_to_source {
            return false;
        }
        let file_name = path.file_name().and_then(|value| value.to_str());
        match source.format {
            SourceFormat::Gemini
            | SourceFormat::Claude
            | SourceFormat::ClaudeCowork
            | SourceFormat::OpenCode
            | SourceFormat::Kilo
            | SourceFormat::ZCode
            | SourceFormat::QoderDb
            | SourceFormat::Cursor
            | SourceFormat::Devin
            | SourceFormat::Hermes
            | SourceFormat::MiniMaxCode
            | SourceFormat::Crush
            | SourceFormat::Antigravity => true,
            SourceFormat::Codex => {
                let rollout = codex_rollout_name(path);
                let candidate = rollout.map(|(_, thread, generation)| generation.unwrap_or(thread));
                codex_rollout_counterpart(path).is_some_and(|other| other.is_file())
                    || rollout.is_some_and(|(_, _, generation)| generation.is_some())
                    || self.records.values().any(|record| {
                        matches!(&record.detail_locator, Some(DetailLocator::Codex(history))
                            if history.error.is_some() || history.depends_on(path, candidate))
                    })
                    || path.is_file()
                        && source_matches_path(source, path)
                        && codex_history::session_header(path)
                            .is_ok_and(|header| !header["history_base"].is_null())
                    || rollout.is_some_and(|(_, id, _)| {
                        self.records
                            .get(&format!("{}:{id}", source.kind))
                            .is_some_and(|record| path != record.path || !path.is_file())
                    })
            }
            SourceFormat::Grok => {
                file_name == Some("summary.json")
                    || path.is_dir()
                    || !path.exists() && path.extension().is_none()
            }
            SourceFormat::JetBrainsAir => {
                matches!(file_name, Some("summary.json" | "store.json"))
                    || path.is_dir()
                    || !path.exists() && path.extension().is_none()
            }
            SourceFormat::Kimi => file_name != Some("wire.jsonl"),
            SourceFormat::Copilot => file_name == Some("workspace.yaml"),
            SourceFormat::VsCodeCopilot => {
                vscode_copilot::matches_path(&source.root, path)
                    || path.is_dir()
                    || !path.exists() && path.extension().is_none()
                    || file_name == Some("workspace.json")
            }
            _ => false,
        }
    }

    /// 按监听到的路径增量刷新；返回需要重新核对索引的会话范围，没有变化时为 None。
    pub fn refresh_paths_metadata(
        &mut self,
        paths: &BTreeSet<PathBuf>,
    ) -> Result<Option<IndexScope>, String> {
        // 来源集合变化时，事件路径无法可靠匹配新旧来源，继续走增量更新
        // 会让旧目录的 records 残留（新旧会话混列、已删文件变幽灵会话），
        // 直接全量重建。
        if self.resolve_sources() {
            self.refresh_metadata()?;
            return Ok(Some(IndexScope::All));
        }
        // 需要整来源重扫的路径按格式合并，其余格式继续按文件更新。
        let mut group: Vec<SourceFormat> = Vec::new();
        for path in paths {
            for source in &self.sources {
                if !group.contains(&source.format) && self.path_needs_source_refresh(source, path) {
                    group.push(source.format);
                }
            }
        }
        let mut touched = if group.is_empty() {
            self.scan_diagnostics.touch();
            BTreeSet::new()
        } else {
            self.refresh_sources(&group)?
        };
        let mut changed = false;
        for path in paths {
            let Some(source) = self
                .sources
                .iter()
                .find(|source| {
                    !matches!(
                        source.format,
                        SourceFormat::Gemini
                            | SourceFormat::OpenCode
                            | SourceFormat::Kilo
                            | SourceFormat::ZCode
                            | SourceFormat::QoderDb
                            | SourceFormat::Cursor
                            | SourceFormat::Devin
                            | SourceFormat::Hermes
                            | SourceFormat::MiniMaxCode
                            | SourceFormat::Crush
                            | SourceFormat::Antigravity
                            | SourceFormat::VsCodeCopilot
                    ) && path.starts_with(&source.root)
                })
                .cloned()
            else {
                continue;
            };
            if group.contains(&source.format) {
                continue;
            }
            let diagnostic_kind = diagnostic_source_kind(source.kind);
            let affected = self
                .records
                .iter()
                .filter(|(_, record)| {
                    record.path == *path || (!path.exists() && record.path.starts_with(path))
                })
                .map(|(key, record)| (key.clone(), record.path.clone()))
                .collect::<Vec<_>>();
            if !path.is_file() || !source_matches_path(&source, path) {
                self.scan_diagnostics
                    .remove_path(diagnostic_kind, path, !path.exists());
                for (key, record_path) in affected {
                    self.records.remove(&key);
                    touched.insert(key);
                    self.index_cache.remove(&record_path);
                    changed = true;
                }
                continue;
            }
            self.scan_diagnostics.discover(diagnostic_kind, path);
            // 监听事件可能在文件写入到一半时触发；单个文件读取或解析失败
            // 只记录诊断并保留旧记录，等下次变更事件重试，不能让同批次
            // 其他文件的更新一起丢失。
            self.index_cache.revisions.remove(path);
            let metadata = match fs::metadata(path) {
                Ok(metadata) => metadata,
                Err(error) => {
                    self.scan_diagnostics.record_error(
                        diagnostic_kind,
                        path,
                        &format!("无法读取文件元数据：{}", error_text(error)),
                    );
                    continue;
                }
            };
            let (summary, search_text) = match self.index_cache.append.summary(path, &source) {
                Ok(parsed) => parsed,
                Err(error) => {
                    self.scan_diagnostics
                        .record_error(diagnostic_kind, path, &error);
                    continue;
                }
            };
            self.scan_diagnostics.clear_error(diagnostic_kind, path);
            for (key, record_path) in &affected {
                self.records.remove(key);
                touched.insert(key.clone());
                self.index_cache.remove(record_path);
            }
            // 与全量刷新保持同一缓存指纹：Kimi/Copilot/Grok 的有效指纹
            // 是「事件文件 + 相邻元数据」的复合值，用事件文件自身的
            // 元数据覆盖会把复合指纹行写坏，下次全量扫描必然失效。
            if matches!(
                source.format,
                SourceFormat::Kimi | SourceFormat::Copilot | SourceFormat::Grok
            ) {
                let stamp = match source.format {
                    SourceFormat::Kimi => kimi::cache_stamp(&source, path),
                    SourceFormat::Copilot => copilot::cache_stamp(path),
                    _ => grok::cache_stamp(path),
                };
                self.index_cache
                    .put_stamped(path, source.kind, &stamp, &summary, &search_text);
            } else {
                self.index_cache
                    .put(path, source.kind, &metadata, &summary, &search_text);
            }
            // 占位会话不进列表；若顶掉了旧记录仍需标记变更。
            if is_placeholder_session(&source, &summary) {
                changed |= !affected.is_empty();
                continue;
            }
            let key = summary["_key"].as_str().unwrap_or_default().to_string();
            touched.insert(key.clone());
            self.records.entry(key).or_insert_with(|| {
                Arc::new(StoredSession {
                    summary,
                    search_text,
                    source,
                    path: path.clone(),
                    detail_locator: None,
                })
            });
            changed = true;
        }
        if !touched.is_empty() {
            self.summaries
                .retain(|summary| !touched.contains(summary["_key"].as_str().unwrap_or_default()));
            let mut additions = touched
                .iter()
                .filter_map(|key| self.records.get(key))
                .map(|record| Self::list_entry(record))
                .collect::<Vec<_>>();
            if additions.len() == 1 {
                let item = additions.pop().unwrap();
                let stamp = timestamp_of(&item);
                let at = self
                    .summaries
                    .partition_point(|other| timestamp_of(other) >= stamp);
                self.summaries.insert(at, item);
            } else if !additions.is_empty() {
                self.summaries.extend(additions);
                self.summaries
                    .sort_by(|a, b| timestamp_of(b).cmp(timestamp_of(a)));
            }
            self.detail_cache.invalidate(&touched);
        }
        Ok((changed || !group.is_empty()).then_some(IndexScope::Keys(touched)))
    }

    /// 按当前配置重新解析来源，返回来源集合是否发生变化
    /// （例如用户在设置中调整来源根目录）。
    fn resolve_sources(&mut self) -> bool {
        let sources = configured_sources(&self.sources_config);
        if sources != self.sources {
            self.sources = sources;
            true
        } else {
            false
        }
    }

    /// 热启动：装载上次扫描留下的摘要缓存，列表在后台扫描完成前即可展示。
    /// 只取当前配置来源下仍存在的文件；scanning() 保持 true，前端继续
    /// 显示扫描状态；扫描完成后 records 被全量结果整体替换。
    pub fn warm_from_cache(&mut self) {
        self.warm_batch(false);
    }

    pub fn warm_batch(&mut self, preview: bool) {
        self.resolve_sources();
        let codex = codex_history::Catalog::new(&self.sources);
        let mut next = HashMap::new();
        let mut rows = Vec::new();
        let source_roots = self
            .sources
            .iter()
            .map(|source| path_identity(&source.root))
            .collect::<Vec<_>>();
        for (kind, path, summary) in self.index_cache.load_cached_summaries(preview) {
            let path = PathBuf::from(path);
            let canonical_path = PathBuf::from(path_identity(&path));
            let Some((rank, source)) = self.sources.iter().enumerate().find(|(rank, source)| {
                source.kind == kind
                    && canonical_path.starts_with(&source_roots[*rank])
                    && source_matches_path(source, &path)
            }) else {
                continue;
            };
            // 上次运行后已删除的文件不进热列表，避免出现幽灵会话。
            let Ok(metadata) = fs::metadata(&path) else {
                continue;
            };
            if !metadata.is_file() {
                continue;
            }
            if matches!(source.format, SourceFormat::Codex)
                && is_compressed_codex_rollout(&path)
                && codex_rollout_counterpart(&path).is_some_and(|plain| {
                    fs::symlink_metadata(plain).is_ok_and(|metadata| metadata.is_file())
                })
            {
                continue;
            }
            if is_placeholder_session(source, &summary) {
                continue;
            }
            if source.format == SourceFormat::VsCodeCopilot
                && self
                    .index_cache
                    .get_stamped(&path, source.kind, &vscode_copilot::cache_stamp(&path))
                    .is_none()
            {
                continue;
            }
            let detail_locator = if source.format == SourceFormat::Codex
                && summary["codex_history_linked"] == true
            {
                codex
                    .history_cached(&self.index_cache, &path, &metadata)
                    .ok()
                    .flatten()
                    .filter(|history| {
                        self.index_cache
                            .get_stamped(&path, source.kind, &history.stamp())
                            .is_some()
                    })
                    .map(DetailLocator::Codex)
            } else {
                None
            };
            let key = summary["_key"].as_str().unwrap_or_default().to_string();
            rows.push((
                rank,
                key,
                StoredSession {
                    summary,
                    // 热记录不装载检索文本：它只参与索引指纹，首次全量扫描会
                    // 整体替换热记录。替换前若被增量刷新引用，由
                    // rebuild_search_index_with_progress 按路径从缓存补齐。
                    search_text: String::new(),
                    source: source.clone(),
                    path,
                    detail_locator,
                },
            ));
        }
        rows.sort_by(|(rank, _, record), (other_rank, _, other)| {
            rank.cmp(other_rank)
                .then_with(|| record.path.cmp(&other.path))
        });
        for (_, key, record) in rows {
            insert_file_record(&mut next, key, record);
        }
        // 引用了过期缓存的最新转录等待后台扫描。旧代文件不能代替它展示已回退的正文。
        next.retain(|_, record| {
            record.source.format != SourceFormat::Codex
                || record.summary["codex_history_linked"] != true
                || record.detail_locator.is_some()
        });
        let selected = preview.then(|| {
            self.index_cache.preview_sources().unwrap_or_else(|error| {
                eprintln!("读取首批来源失败：{error}");
                HashMap::new()
            })
        });
        for source in &self.sources {
            let keys = selected
                .as_ref()
                .and_then(|sources| sources.get(source.kind)?.get(&source.root));
            if preview && keys.is_none() {
                continue;
            }
            // DB 型来源走整源缓存；指纹未变时直接反序列化，绝不触发全量解析。
            let sessions: Option<Vec<(Value, String, PathBuf, DetailLocator)>> = match source.format
            {
                SourceFormat::Gemini => {
                    gemini::cached_source(source, &self.index_cache).map(|parsed| {
                        parsed
                            .sessions
                            .into_iter()
                            .map(|session| {
                                (
                                    session.summary,
                                    session.search_text,
                                    session.path,
                                    DetailLocator::Gemini(session.detail_locator),
                                )
                            })
                            .collect()
                    })
                }
                SourceFormat::OpenCode | SourceFormat::Kilo => {
                    opencode::cached_source(source, &self.index_cache).map(|parsed| {
                        parsed
                            .sessions
                            .into_iter()
                            .map(|session| {
                                (
                                    session.summary,
                                    session.search_text,
                                    session.path,
                                    DetailLocator::OpenCode(session.detail_locator),
                                )
                            })
                            .collect()
                    })
                }
                SourceFormat::ZCode | SourceFormat::QoderDb => {
                    super::session_db::cached_source(source, &self.index_cache).map(|parsed| {
                        parsed
                            .sessions
                            .into_iter()
                            .map(|session| {
                                (
                                    session.summary,
                                    session.search_text,
                                    session.path,
                                    DetailLocator::SessionDb(session.detail_locator),
                                )
                            })
                            .collect()
                    })
                }
                SourceFormat::Cursor => {
                    cursor::cached_source(source, &self.index_cache).map(|parsed| {
                        parsed
                            .records
                            .into_iter()
                            .filter_map(|record| match record.detail_locator {
                                Some(DetailLocator::Cursor(locator)) => Some((
                                    record.summary,
                                    record.search_text,
                                    record.path,
                                    DetailLocator::Cursor(locator),
                                )),
                                _ => None,
                            })
                            .collect()
                    })
                }
                SourceFormat::Devin => {
                    devin::cached_source(source, &self.index_cache).map(|parsed| {
                        parsed
                            .sessions
                            .into_iter()
                            .map(|session| {
                                (
                                    session.summary,
                                    session.search_text,
                                    session.path,
                                    DetailLocator::Devin(session.detail_locator),
                                )
                            })
                            .collect()
                    })
                }
                SourceFormat::Hermes => {
                    hermes::cached_source(source, &self.index_cache).map(|parsed| {
                        parsed
                            .sessions
                            .into_iter()
                            .map(|session| {
                                (
                                    session.summary,
                                    session.search_text,
                                    session.path,
                                    DetailLocator::Hermes(session.detail_locator),
                                )
                            })
                            .collect()
                    })
                }
                SourceFormat::MiniMaxCode => minimax_code::cached_source(source, &self.index_cache)
                    .map(|sessions| {
                        sessions
                            .into_iter()
                            .map(|session| {
                                (
                                    session.summary,
                                    session.search_text,
                                    source.root.clone(),
                                    DetailLocator::MiniMaxCode(session.locator),
                                )
                            })
                            .collect()
                    }),
                SourceFormat::Crush => {
                    crush::cached_source(source, &self.index_cache).map(|sessions| {
                        sessions
                            .into_iter()
                            .map(|session| {
                                (
                                    session.summary,
                                    session.search_text,
                                    session.path,
                                    DetailLocator::Crush(session.locator),
                                )
                            })
                            .collect()
                    })
                }
                SourceFormat::Antigravity => antigravity::cached_source(source, &self.index_cache)
                    .map(|parsed| {
                        parsed
                            .sessions
                            .into_iter()
                            .map(|session| {
                                (
                                    session.summary,
                                    session.search_text,
                                    session.path,
                                    DetailLocator::Antigravity(session.detail_locator),
                                )
                            })
                            .collect()
                    }),
                _ => None,
            };
            let Some(sessions) = sessions else {
                continue;
            };
            for (summary, search_text, path, locator) in sessions {
                let key = summary
                    .get("_key")
                    .and_then(|value| value.as_str())
                    .unwrap_or_default()
                    .to_string();
                if keys.is_some_and(|keys| !keys.contains(&key)) {
                    continue;
                }
                let record = StoredSession {
                    summary,
                    search_text,
                    source: source.clone(),
                    path,
                    detail_locator: Some(locator),
                };
                if matches!(source.format, SourceFormat::Antigravity) {
                    insert_antigravity_record(&mut next, key, record);
                } else {
                    next.entry(key).or_insert_with(|| Arc::new(record));
                }
            }
        }
        self.records = next;
        self.rebuild_summary_list();
    }

    pub(crate) fn rebuild_summaries(&mut self) -> Result<(), String> {
        self.rebuild_summary_list();
        self.rebuild_search_index()
    }

    fn list_entry(record: &StoredSession) -> Arc<Value> {
        let mut summary = record.summary.clone();
        record.annotate_write_times(&mut summary);
        Arc::new(summary)
    }

    pub(crate) fn rebuild_summary_list(&mut self) {
        self.summaries = self
            .records
            .values()
            .map(|record| Self::list_entry(record))
            .collect();
        self.summaries
            .sort_by(|left, right| timestamp_of(right).cmp(timestamp_of(left)));
        self.detail_cache.clear();
    }

    pub fn publish_metadata_from(&mut self, working: &Self) {
        self.publish_scoped(working, &IndexScope::All);
    }

    pub fn publish_scoped(&mut self, working: &Self, scope: &IndexScope) {
        self.summaries = working.summaries.clone();
        self.records = working.records.clone();
        self.sources = working.sources.clone();
        self.sources_config = working.sources_config.clone();
        self.scan_diagnostics = working.scan_diagnostics.clone();
        match scope {
            IndexScope::All => self.detail_cache.clear(),
            IndexScope::Keys(keys) => self.detail_cache.invalidate(keys),
        }
    }

    pub fn inherit_append(&mut self, live: &mut Self) {
        self.index_cache
            .append
            .inherit(&mut live.index_cache.append);
    }

    pub fn finish_publication(&mut self, mut working: Self) {
        std::mem::swap(&mut self.detail_cache, &mut working.detail_cache);
        // 同库继续使用原来的读取连接，后台补齐任务不随每次发布反复重启。
        if self
            .index_cache
            .shares_search_storage_with(&working.index_cache)
        {
            working.index_cache.search = self.index_cache.search.clone();
        }
        *self = working;
        self.index_cache.search.schedule_short_index();
    }

    /// 复制元数据不会复制全文索引，工作副本若使用独立索引库就需要重新核对全部会话。
    pub(crate) fn inherit_refresh_metadata(&mut self, live: &Self) -> bool {
        self.publish_metadata_from(live);
        self.index_cache
            .shares_search_storage_with(&live.index_cache)
    }

    pub fn rebuild_search_index(&mut self) -> Result<(), String> {
        self.rebuild_search_index_with_progress(|_, _| Ok(()))?;
        Ok(())
    }

    /// 返回是否发生了实际的重建或清理。全部指纹命中且无过期条目时，
    /// 调用方无需再次广播 sessions-changed，避免前端无谓的整表重拉。
    pub fn rebuild_search_index_with_progress(
        &mut self,
        progress: impl FnMut(usize, usize) -> Result<(), String>,
    ) -> Result<bool, String> {
        self.rebuild_search_index_scoped(&IndexScope::All, progress)
    }

    /// 只核对 `scope` 列出的会话；其余会话的来源没有变化，指纹必然命中，
    /// 重新计算一遍（含检索文本的序列化与哈希）只是白花时间。过期索引的
    /// 回收仍按全部会话键执行。
    pub fn rebuild_search_index_scoped(
        &mut self,
        scope: &IndexScope,
        mut progress: impl FnMut(usize, usize) -> Result<(), String>,
    ) -> Result<bool, String> {
        let scoped = match scope {
            IndexScope::All => None,
            IndexScope::Keys(keys) => Some(keys),
        };
        let in_scope = |key: &String| scoped.as_ref().is_none_or(|keys| keys.contains(key));
        let total = scoped.map_or(self.records.len(), |keys| {
            keys.iter()
                .filter(|key| self.records.contains_key(*key))
                .count()
        });
        let mut revisions = Vec::new();
        let mut reindexed = 0_usize;
        progress(0, total)?;
        for (position, (key, record)) in self
            .records
            .iter()
            .filter(|(key, _)| in_scope(key))
            .enumerate()
        {
            let content_fingerprint = match &record.detail_locator {
                Some(DetailLocator::OpenCode(locator)) => Some(&locator.content_fingerprint),
                Some(DetailLocator::SessionDb(locator)) => Some(&locator.content_fingerprint),
                Some(DetailLocator::Cursor(locator)) => Some(&locator.content_fingerprint),
                Some(DetailLocator::Devin(locator)) => Some(&locator.content_fingerprint),
                Some(DetailLocator::Hermes(locator)) => Some(&locator.content_fingerprint),
                Some(DetailLocator::MiniMaxCode(locator)) => Some(&locator.content_fingerprint),
                Some(DetailLocator::Crush(locator)) => Some(&locator.content_fingerprint),
                Some(DetailLocator::Antigravity(locator)) => Some(&locator.content_fingerprint),
                _ => None,
            };
            let paths = match &record.detail_locator {
                Some(DetailLocator::Codex(history)) => {
                    history.paths().map(Path::to_path_buf).collect()
                }
                Some(DetailLocator::Gemini(locator)) => {
                    match gemini::session_backup_paths(&record.source, locator) {
                        Ok(paths) => paths,
                        Err(error) => {
                            self.scan_diagnostics.record_error(
                                diagnostic_source_kind(record.source.kind),
                                &record.path,
                                &format!("搜索索引：{error}"),
                            );
                            self.index_cache.search.invalidate(key)?;
                            progress(position + 1, total)?;
                            continue;
                        }
                    }
                }
                _ if content_fingerprint.is_some() => Vec::new(),
                _ => session_backup_paths(&record.path),
            };
            let mut stamps = Vec::new();
            if matches!(&record.detail_locator, Some(DetailLocator::Gemini(_))) {
                stamps.push("gemini-artifact-ownership:1".into());
            }
            if record.source.format == SourceFormat::Codex {
                stamps.push("codex-rollout-parser:3".into());
            } else if matches!(
                record.source.format,
                SourceFormat::Claude | SourceFormat::ClaudeCowork
            ) {
                // 摘要文本可能未变，但归一化消息和结构化工具索引仍需重新生成。
                stamps.push("codex-claude-parser:1".into());
            }
            if matches!(
                record.source.format,
                SourceFormat::Claude
                    | SourceFormat::Codex
                    | SourceFormat::Gemini
                    | SourceFormat::OpenCode
                    | SourceFormat::Kilo
                    | SourceFormat::MiniMaxCode
                    | SourceFormat::Cursor
                    | SourceFormat::Hermes
                    | SourceFormat::Grok
                    | SourceFormat::Copilot
                    | SourceFormat::VsCodeCopilot
            ) {
                stamps.push("image-attachments:1".into());
            }
            for path in paths
                .into_iter()
                .chain((content_fingerprint.is_none()).then(|| record.path.clone()))
            {
                for suffix in ["", "-wal"] {
                    let mut name = path.as_os_str().to_os_string();
                    name.push(suffix);
                    let metadata = fs::metadata(&name).ok();
                    stamps.push(format!(
                        "{:?}:{:?}",
                        name,
                        metadata.map(|m| (m.len(), m.modified().ok()))
                    ));
                }
            }
            let dependencies = serde_json::to_string(&stamps).map_err(error_text)?;
            if let Some((expected, revision)) = self.index_cache.revisions.get(&record.path)
                && *expected == dependencies
                && self.index_cache.search.is_indexed_with(key, revision)?
            {
                progress(position + 1, total)?;
                continue;
            }
            let mut search_text = record.search_text.as_str();
            let mut fingerprint = search_fingerprint(
                &record.summary,
                search_text,
                &stamps,
                content_fingerprint.map(String::as_str),
            );
            // 热启动的记录不带检索文本（见 warm_from_cache）。指纹对不上且文本
            // 缺席时先从缓存补齐再比对，未变化的会话不会因为文本缺席被重复重建。
            if search_text.is_empty()
                && content_fingerprint.is_none()
                && !self.index_cache.search.is_indexed_with(key, &fingerprint)?
                && let Some(text) = self.index_cache.load_search_text(&record.path)
            {
                search_text = &text;
                fingerprint = search_fingerprint(&record.summary, search_text, &stamps, None);
            }
            let tail = self.index_cache.append.take(&record.path, &record.source);
            let mut checkpoint = None;
            let result = self.index_cache.search.refresh_from(
                key,
                &fingerprint,
                tail.as_ref().map(|t| t.rows()),
                total <= 8,
                |visitor| {
                    match &record.detail_locator {
                        Some(DetailLocator::Codex(history)) => {
                            super::parse::visit_detail_with_history(
                                &record.path,
                                &record.source,
                                Some(history),
                                visitor,
                            )
                        }
                        Some(DetailLocator::Gemini(locator)) => {
                            gemini::visit_detail(&record.source, locator, visitor)
                        }
                        Some(DetailLocator::OpenCode(locator)) => {
                            opencode::visit_detail(&record.source, locator, visitor)
                        }
                        Some(DetailLocator::SessionDb(locator)) => {
                            super::session_db::visit_detail(&record.source, locator, visitor)
                        }
                        Some(DetailLocator::Cursor(locator)) => {
                            cursor::visit_detail(&record.source, locator, visitor)
                        }
                        Some(DetailLocator::Devin(locator)) => {
                            devin::visit_detail(&record.source, locator, visitor)
                        }
                        Some(DetailLocator::Hermes(locator)) => {
                            hermes::visit_detail(&record.source, locator, visitor)
                        }
                        Some(DetailLocator::MiniMaxCode(locator)) => {
                            minimax_code::visit_detail(&record.source, locator, visitor)
                        }
                        Some(DetailLocator::Crush(locator)) => {
                            crush::visit_detail(&record.source, locator, visitor)
                        }
                        Some(DetailLocator::Antigravity(locator)) => {
                            antigravity::visit_detail(&record.source, locator, visitor)
                        }
                        None => {
                            checkpoint =
                                super::AppendCache::index(&record.path, &record.source, visitor)?;
                            return Ok(());
                        }
                    }
                    .map(|_| ())
                },
            );
            match result {
                Ok(reparsed) => {
                    if record.detail_locator.is_none()
                        && !record.search_text.is_empty()
                        && !matches!(
                            record.source.format,
                            SourceFormat::Kimi
                                | SourceFormat::Copilot
                                | SourceFormat::JetBrainsAir
                                | SourceFormat::Grok
                                | SourceFormat::VsCodeCopilot
                                | SourceFormat::ClaudeCowork
                        )
                        && record.path.extension().is_some_and(|ext| ext != "json")
                    {
                        revisions.push((
                            record.path.as_path(),
                            &record.summary,
                            record.search_text.as_str(),
                            dependencies,
                            fingerprint.clone(),
                        ));
                        if revisions.len() >= 128 {
                            self.index_cache.save_revisions(&revisions)?;
                            revisions.clear();
                        }
                    }
                    if reparsed {
                        if let Some(state) = checkpoint.or_else(|| tail.map(|t| t.checkpoint)) {
                            self.index_cache
                                .append
                                .commit(&record.path, state, fingerprint);
                        }
                        reindexed += 1;
                    }
                }
                Err(crate::search::RefreshError::Source(error)) => {
                    self.scan_diagnostics.record_error(
                        diagnostic_source_kind(record.source.kind),
                        &record.path,
                        &format!("搜索索引：{error}"),
                    );
                    reindexed += 1;
                    self.index_cache.search.invalidate(key)?;
                }
                Err(crate::search::RefreshError::Database(error)) => return Err(error),
            }
            progress(position + 1, total)?;
        }
        self.index_cache.save_revisions(&revisions)?;
        let mut preview = Vec::new();
        if self.summaries.len() > 256 {
            preview.extend(
                self.summaries
                    .iter()
                    .filter_map(|s| self.records.get(s["_key"].as_str()?))
                    .take(128)
                    .map(|r| match r.detail_locator {
                        None | Some(DetailLocator::Codex(_)) => {
                            Value::String(r.path.to_string_lossy().into_owned())
                        }
                        _ => serde_json::json!([
                            r.source.kind,
                            r.source.root.to_string_lossy(),
                            r.summary["_key"]
                        ]),
                    }),
            );
        }
        self.index_cache.save_preview(&preview)?;
        let pruned = self
            .index_cache
            .search
            .prune(&self.records.keys().cloned().collect())?;
        Ok(reindexed > 0 || pruned > 0)
    }
}
