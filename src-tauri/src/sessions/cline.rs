//! Cline 本地会话适配器（IDE、CLI、SDK）。
//!
//! 对齐官方 v4.1.30 存储结构与 `messages-contract-v1` 契约，仅限本机只读访问白名单目录与数据库：
//! - 现代会话索引库：`<root>/data/db/sessions.db` 或 `<root>/db/sessions.db`
//!   （索引字段 `session_id` / `started_at` / `messages_path` / `metadata_json`，兼容 `id` / `created_at`）
//! - 现代会话正文：`<root>/data/sessions/<id>/<id>.messages.json`（及同目录元数据文件）、
//!   兼容一级 `<root>/data/sessions/*.json[l]`
//! - 旧代任务转录：`<root>/tasks/<id>/api_conversation_history.json`（或 `data/tasks/...`）
//!
//! 严格忽略 provider settings、API keys、凭据文件；对授权根下每一级路径组件、
//! SQLite 指向文件及详情读取均执行防符号链接与防根外逃逸校验；首版不开放恢复与删除。

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Component, Path, PathBuf},
    time::Duration,
};

use rusqlite::{Connection, OpenFlags};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::helpers::sqlite_source_stamp;
use super::usage::TokenUsage;
use super::{
    DETAIL_EVENT_LIMIT, DETAIL_MESSAGE_LIMIT, HeadTail, ParseState, SEARCH_TEXT_LIMIT, Source,
    append_limited, attach_message_key, error_text, message_value, summary_search_text,
    timestamp_from_millis, truncate_message,
};
use crate::cache::IndexCache;

const MAX_SESSION_FILE_BYTES: u64 = 32 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
enum EntryKind {
    ModernDb,
    ModernFile,
    LegacyTask,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct DetailLocator {
    session_id: String,
    kind: EntryKind,
    path: PathBuf,
    #[serde(default)]
    metadata_path: Option<PathBuf>,
    pub(super) content_fingerprint: String,
}

#[derive(Serialize, Deserialize)]
pub(super) struct ParsedSession {
    pub(super) summary: Value,
    pub(super) search_text: String,
    pub(super) path: PathBuf,
    pub(super) locator: DetailLocator,
}

#[derive(Default)]
pub(super) struct ParsedSource {
    pub(super) sessions: Vec<ParsedSession>,
    pub(super) errors: Vec<(String, String)>,
}

#[derive(Clone, Default)]
struct SessionMeta {
    title: String,
    cwd: String,
    model: String,
    provider: String,
    created_at: String,
    updated_at: String,
    usage: TokenUsage,
    cost_usd: f64,
}

impl SessionMeta {
    fn merge_missing(&mut self, other: &SessionMeta) {
        if self.title.is_empty() {
            self.title = other.title.clone();
        }
        if self.cwd.is_empty() {
            self.cwd = other.cwd.clone();
        }
        if self.model.is_empty() {
            self.model = other.model.clone();
        }
        if self.provider.is_empty() {
            self.provider = other.provider.clone();
        }
        if self.created_at.is_empty() {
            self.created_at = other.created_at.clone();
        }
        if self.updated_at.is_empty() {
            self.updated_at = other.updated_at.clone();
        }
        if self.usage.sum() == 0 && other.usage.sum() > 0 {
            self.usage = other.usage;
        }
        if self.cost_usd <= 0.0 && other.cost_usd > 0.0 {
            self.cost_usd = other.cost_usd;
        }
    }
}

struct DiscoveredSession {
    id: String,
    kind: EntryKind,
    path: PathBuf,
    metadata_path: Option<PathBuf>,
    meta: SessionMeta,
    messages: Vec<Value>,
    raw_events: Vec<Value>,
}

fn is_symlink(path: &Path) -> bool {
    fs::symlink_metadata(path)
        .map(|meta| meta.file_type().is_symlink())
        .unwrap_or(false)
}

/// 校验目标路径位于授权根之内，且授权根及相对路径每一级组件均非符号链接，
/// 防止中间目录符号链接或 SQLite `messages_path` 逃逸到授权根之外。
fn validate_within_root(root: &Path, target: &Path) -> Result<PathBuf, String> {
    let root_meta = fs::symlink_metadata(root).map_err(error_text)?;
    if root_meta.file_type().is_symlink() {
        return Err("Cline 数据根目录不能是符号链接".to_string());
    }
    let canonical_root = fs::canonicalize(root).map_err(error_text)?;

    let relative = target
        .strip_prefix(root)
        .or_else(|_| target.strip_prefix(&canonical_root))
        .map_err(|_| "Cline 会话路径超出授权根目录范围".to_string())?;

    let mut current = root.to_path_buf();
    for component in relative.components() {
        match component {
            Component::Normal(part) => {
                current.push(part);
                let meta = fs::symlink_metadata(&current).map_err(error_text)?;
                if meta.file_type().is_symlink() {
                    return Err("Cline 会话路径不能包含符号链接".to_string());
                }
            }
            Component::CurDir => {}
            _ => return Err("Cline 会话路径包含非法组件".to_string()),
        }
    }

    let canonical_target = fs::canonicalize(&current).map_err(error_text)?;
    if !canonical_target.starts_with(&canonical_root) {
        return Err("Cline 会话路径解析后超出授权根目录范围".to_string());
    }
    Ok(current)
}

fn safe_file_in_root(root: &Path, path: &Path) -> bool {
    validate_within_root(root, path)
        .map(|verified| verified.is_file())
        .unwrap_or(false)
}

fn safe_dir_in_root(root: &Path, path: &Path) -> bool {
    validate_within_root(root, path)
        .map(|verified| verified.is_dir())
        .unwrap_or(false)
}

/// 检查路径是否在 Cline 白名单会话/任务/数据库范围内。
pub(super) fn matches_path(root: &Path, path: &Path) -> bool {
    if !path.starts_with(root) {
        return false;
    }
    let name = path
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or_default();
    if name == "sessions.db"
        || name == "sessions.db-wal"
        || name == "api_conversation_history.json"
        || name == "task_metadata.json"
        || name.ends_with(".messages.json")
        || name.ends_with(".metadata.json")
        || name == "messages.json"
        || name == "metadata.json"
    {
        return true;
    }
    if matches!(
        path.extension().and_then(|ext| ext.to_str()),
        Some("json" | "jsonl")
    ) {
        return path
            .parent()
            .and_then(|parent| parent.file_name())
            .and_then(|value| value.to_str())
            == Some("sessions");
    }
    false
}

fn candidate_databases(root: &Path) -> Vec<PathBuf> {
    if root.is_file() {
        return if root.file_name().and_then(|n| n.to_str()) == Some("sessions.db")
            && !is_symlink(root)
        {
            vec![root.to_path_buf()]
        } else {
            Vec::new()
        };
    }
    let mut dbs = Vec::new();
    for rel in [
        Path::new("data").join("db").join("sessions.db"),
        Path::new("db").join("sessions.db"),
        PathBuf::from("sessions.db"),
    ] {
        let candidate = root.join(rel);
        if safe_file_in_root(root, &candidate) && !dbs.contains(&candidate) {
            dbs.push(candidate);
        }
    }
    dbs
}

fn candidate_session_dirs(root: &Path) -> Vec<PathBuf> {
    if !safe_dir_in_root(root, root) {
        return Vec::new();
    }
    let mut dirs = Vec::new();
    for candidate in [
        root.join("data").join("sessions"),
        root.join("sessions"),
        root.to_path_buf(),
    ] {
        if candidate == root && root.file_name().and_then(|n| n.to_str()) != Some("sessions") {
            continue;
        }
        if safe_dir_in_root(root, &candidate) && !dirs.contains(&candidate) {
            dirs.push(candidate);
        }
    }
    dirs
}

fn candidate_task_dirs(root: &Path) -> Vec<PathBuf> {
    if !safe_dir_in_root(root, root) {
        return Vec::new();
    }
    let mut dirs = Vec::new();
    for candidate in [
        root.join("data").join("tasks"),
        root.join("tasks"),
        root.to_path_buf(),
    ] {
        if candidate == root && root.file_name().and_then(|n| n.to_str()) != Some("tasks") {
            continue;
        }
        if safe_dir_in_root(root, &candidate) && !dirs.contains(&candidate) {
            dirs.push(candidate);
        }
    }
    dirs
}

/// 在 `sessions` 目录下发现：
/// 1) 官方 v4.1.30 嵌套布局 `<sessions_dir>/<id>/<id>.messages.json`（及可选 `<id>.metadata.json`）
/// 2) 兼容一级布局 `<sessions_dir>/*.json[l]`（排除元数据文件）
fn discover_modern_session_files(root: &Path) -> Vec<(PathBuf, Option<PathBuf>)> {
    let mut found = Vec::new();
    let mut seen = BTreeSet::new();
    for dir in candidate_session_dirs(root) {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        let mut children: Vec<PathBuf> = entries
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .collect();
        children.sort();

        for child in children {
            if safe_dir_in_root(root, &child) {
                let Some(dir_name) = child.file_name().and_then(|n| n.to_str()) else {
                    continue;
                };
                let nested_candidates = [
                    child.join(format!("{dir_name}.messages.json")),
                    child.join("messages.json"),
                ];
                let meta_candidates = [
                    child.join(format!("{dir_name}.metadata.json")),
                    child.join("metadata.json"),
                ];
                let metadata_path = meta_candidates
                    .into_iter()
                    .find(|candidate| safe_file_in_root(root, candidate));

                for msg_path in nested_candidates {
                    if safe_file_in_root(root, &msg_path) && seen.insert(msg_path.clone()) {
                        found.push((msg_path, metadata_path.clone()));
                        break;
                    }
                }
            } else if safe_file_in_root(root, &child) {
                let name = child
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or_default();
                if name.ends_with(".metadata.json") || name == "metadata.json" {
                    continue;
                }
                if matches!(
                    child.extension().and_then(|e| e.to_str()),
                    Some("json" | "jsonl")
                ) && seen.insert(child.clone())
                {
                    found.push((child, None));
                }
            }
        }
    }
    found
}

fn hash_file_stamp(hasher: &mut Sha256, file: &Path) -> bool {
    if let Ok(meta) = fs::metadata(file) {
        let modified = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        hasher.update(file.to_string_lossy().as_bytes());
        hasher.update(meta.len().to_le_bytes());
        hasher.update(modified.to_le_bytes());
        return true;
    }
    false
}

fn source_stamp(root: &Path) -> Option<String> {
    if !root.exists() || is_symlink(root) {
        return None;
    }
    let mut hasher = Sha256::new();
    let mut found = false;

    for db in candidate_databases(root) {
        if let Some(stamp) = sqlite_source_stamp(&db) {
            hasher.update(db.to_string_lossy().as_bytes());
            hasher.update(stamp.as_bytes());
            found = true;
        }
    }
    for (msg_file, meta_file) in discover_modern_session_files(root) {
        if hash_file_stamp(&mut hasher, &msg_file) {
            found = true;
        }
        if let Some(meta_file) = meta_file {
            hash_file_stamp(&mut hasher, &meta_file);
        }
    }
    for dir in candidate_task_dirs(root) {
        if let Ok(entries) = fs::read_dir(&dir) {
            let mut task_dirs: Vec<PathBuf> = entries
                .filter_map(Result::ok)
                .map(|entry| entry.path())
                .filter(|path| safe_dir_in_root(root, path))
                .collect();
            task_dirs.sort();
            for task_dir in task_dirs {
                for file_name in ["api_conversation_history.json", "task_metadata.json"] {
                    let file = task_dir.join(file_name);
                    if safe_file_in_root(root, &file) && hash_file_stamp(&mut hasher, &file) {
                        found = true;
                    }
                }
            }
        }
    }

    if !found {
        return Some("empty".to_string());
    }
    Some(
        hasher
            .finalize()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect(),
    )
}

pub(super) fn cached_source(source: &Source, cache: &IndexCache) -> Option<Vec<ParsedSession>> {
    let stamp = source_stamp(&source.root)?;
    let payload = cache.get_source(source.kind, &source.root, &stamp)?;
    serde_json::from_value(payload).ok()
}

pub(super) fn parse_source(source: &Source, cache: &IndexCache) -> Result<ParsedSource, String> {
    if !source.root.exists() || is_symlink(&source.root) {
        return Ok(ParsedSource::default());
    }
    let stamp = source_stamp(&source.root);
    if let Some(stamp) = &stamp
        && let Some(payload) = cache.get_source(source.kind, &source.root, stamp)
        && let Ok(sessions) = serde_json::from_value::<Vec<ParsedSession>>(payload)
    {
        return Ok(ParsedSource {
            sessions,
            errors: Vec::new(),
        });
    }

    let mut errors = Vec::new();
    let mut index_meta_by_id: BTreeMap<String, SessionMeta> = BTreeMap::new();
    let mut by_id: BTreeMap<String, DiscoveredSession> = BTreeMap::new();

    // 1. 现代 sessions.db（索引库）：优先关联到有效正文，空索引只保留元数据，不占位遮蔽后续正文。
    for db_path in candidate_databases(&source.root) {
        match load_from_sqlite(&source.root, &db_path) {
            Ok((resolved, orphan_meta)) => {
                for (id, meta) in orphan_meta {
                    index_meta_by_id
                        .entry(id)
                        .and_modify(|existing| existing.merge_missing(&meta))
                        .or_insert(meta);
                }
                for item in resolved {
                    if !item.messages.is_empty() {
                        by_id.entry(item.id.clone()).or_insert(item);
                    }
                }
            }
            Err(error) => errors.push((db_path.to_string_lossy().into_owned(), error)),
        }
    }

    // 2. 现代嵌套/一级会话文件：data/sessions/<id>/<id>.messages.json 及 *.json[l]
    for (file, meta_file) in discover_modern_session_files(&source.root) {
        match load_modern_file(&source.root, &file, meta_file.as_deref()) {
            Ok(Some(mut item)) if !item.messages.is_empty() => {
                if let Some(idx_meta) = index_meta_by_id.get(&item.id) {
                    item.meta.merge_missing(idx_meta);
                }
                by_id.entry(item.id.clone()).or_insert(item);
            }
            Ok(_) => {}
            Err(error) => errors.push((file.to_string_lossy().into_owned(), error)),
        }
    }

    // 3. 旧代 tasks/<id>/api_conversation_history.json（最低优先级；若有无正文索引仍可 fallback 到此）
    for dir in candidate_task_dirs(&source.root) {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        let mut task_dirs: Vec<PathBuf> = entries
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .filter(|path| safe_dir_in_root(&source.root, path))
            .collect();
        task_dirs.sort();
        for task_dir in task_dirs {
            let history_path = task_dir.join("api_conversation_history.json");
            if !safe_file_in_root(&source.root, &history_path) {
                continue;
            }
            match load_legacy_task(&source.root, &task_dir, &history_path) {
                Ok(Some(mut item)) if !item.messages.is_empty() => {
                    if let Some(idx_meta) = index_meta_by_id.get(&item.id) {
                        item.meta.merge_missing(idx_meta);
                    }
                    by_id.entry(item.id.clone()).or_insert(item);
                }
                Ok(_) => {}
                Err(error) => errors.push((history_path.to_string_lossy().into_owned(), error)),
            }
        }
    }

    let sessions: Vec<ParsedSession> = by_id
        .into_values()
        .filter(|item| !item.messages.is_empty())
        .map(|item| build_parsed_session(item, source))
        .collect();

    if errors.is_empty()
        && let Some(stamp) = stamp
        && let Ok(payload) = serde_json::to_value(&sessions)
    {
        cache.put_source(source.kind, &source.root, &stamp, &payload);
    }

    Ok(ParsedSource { sessions, errors })
}

pub(super) fn visit_detail(
    source: &Source,
    locator: &DetailLocator,
    visitor: &mut dyn FnMut(&Value),
) -> Result<Value, String> {
    let verified_path = validate_within_root(&source.root, &locator.path)?;
    let verified_meta = match &locator.metadata_path {
        Some(meta_path) => Some(validate_within_root(&source.root, meta_path)?),
        None => None,
    };

    let session = match locator.kind {
        EntryKind::ModernDb => load_from_sqlite(&source.root, &verified_path)?
            .0
            .into_iter()
            .find(|item| item.id == locator.session_id)
            .ok_or_else(|| format!("未在 Cline 数据库中找到会话 {}", locator.session_id))?,
        EntryKind::ModernFile => {
            load_modern_file(&source.root, &verified_path, verified_meta.as_deref())?
                .ok_or_else(|| format!("Cline 会话文件 {} 为空", verified_path.display()))?
        }
        EntryKind::LegacyTask => {
            let task_dir = verified_path
                .parent()
                .ok_or_else(|| "无法确定 Cline 任务目录".to_string())?;
            load_legacy_task(&source.root, task_dir, &verified_path)?
                .ok_or_else(|| format!("Cline 任务历史 {} 为空", verified_path.display()))?
        }
    };

    let mut state = build_parse_state(&session);
    let mut messages = HeadTail::new(DETAIL_MESSAGE_LIMIT);
    let mut events = HeadTail::new(DETAIL_EVENT_LIMIT);
    for (index, mut message) in session.messages.iter().cloned().enumerate() {
        crate::request_control::check()?;
        state.accept_message(message.clone());
        attach_message_key(
            &mut message,
            json!({
                "source_kind": source.kind,
                "session_id": session.id,
                "index": index,
            }),
        );
        visitor(&message);
        truncate_message(&mut message);
        messages.push(message);
    }
    for (index, event) in session.raw_events.iter().enumerate() {
        let ts = extract_timestamp(event);
        events.push(json!({
            "line_number": index + 1,
            "timestamp": if ts.is_empty() { Value::Null } else { Value::String(ts) },
            "type": event["type"].as_str().unwrap_or("message"),
            "payload": event,
        }));
    }

    let mut summary = finalize_summary(&state, &session, source);
    let (mut conversation_messages, omitted_messages, total_messages) = messages.finish(json!({
        "role": "system",
        "text": "",
        "timestamp": Value::Null,
        "source_type": "viewer",
        "source_subtype": "truncation",
        "is_truncation_marker": true,
    }));
    if let Some(marker) = conversation_messages
        .iter_mut()
        .find(|value| value["is_truncation_marker"] == true)
    {
        marker["omitted_count"] = json!(omitted_messages);
    }
    let (mut raw_events, omitted_events, total_events) = events.finish(json!({
        "line_number": Value::Null,
        "timestamp": Value::Null,
        "type": "viewer_truncation",
        "payload": { "omitted_events": 0 },
    }));
    if let Some(marker) = raw_events
        .iter_mut()
        .find(|value| value["type"] == "viewer_truncation")
    {
        marker["payload"]["omitted_events"] = json!(omitted_events);
    }
    summary["event_count"] = json!(total_events);

    Ok(json!({
        "summary": summary,
        "conversation_messages": conversation_messages,
        "raw_events": raw_events,
        "truncation": {
            "messages_truncated": omitted_messages > 0,
            "omitted_messages": omitted_messages,
            "total_messages": total_messages,
            "events_truncated": omitted_events > 0,
            "omitted_events": omitted_events,
            "total_events": total_events,
        }
    }))
}

fn build_parse_state(session: &DiscoveredSession) -> ParseState {
    let mut state = ParseState::new(&session.path);
    state.id = session.id.clone();
    state.cwd = session.meta.cwd.clone();
    state.custom_title = session.meta.title.clone();
    state.timestamp = session.meta.created_at.clone();
    state.last_timestamp = if session.meta.updated_at.is_empty() {
        session.meta.created_at.clone()
    } else {
        session.meta.updated_at.clone()
    };
    if !session.meta.provider.is_empty() {
        state.provider = session.meta.provider.clone();
    } else if !session.meta.model.is_empty() {
        state.provider = session
            .meta
            .model
            .split_once('/')
            .map(|(provider, _)| provider.to_string())
            .unwrap_or_else(|| "cline".to_string());
    }
    if session.meta.usage.sum() > 0 {
        state.record_usage(
            &state.last_timestamp.clone(),
            session.meta.usage,
            &session.meta.model,
        );
    }
    state
}

fn finalize_summary(state: &ParseState, session: &DiscoveredSession, source: &Source) -> Value {
    let mut summary = state.summary(&session.path, source);
    if !session.meta.title.trim().is_empty() {
        summary["title"] = Value::String(session.meta.title.clone());
    }
    if !session.meta.model.is_empty() {
        summary["model"] = Value::String(session.meta.model.clone());
    }
    if session.meta.cost_usd > 0.0 {
        summary["total_cost_usd"] = json!(session.meta.cost_usd);
    }
    summary["source_read_only"] = Value::Bool(true);
    summary["resume_supported"] = Value::Bool(false);
    summary
}

fn build_parsed_session(session: DiscoveredSession, source: &Source) -> ParsedSession {
    let mut state = build_parse_state(&session);
    let mut hasher = Sha256::new();
    hasher.update(session.id.as_bytes());
    hasher.update(session.meta.title.as_bytes());
    hasher.update(session.meta.updated_at.as_bytes());
    for message in &session.messages {
        state.accept_message(message.clone());
        hasher.update(message.to_string().as_bytes());
    }
    let summary = finalize_summary(&state, &session, source);
    let mut search_text = summary_search_text(&summary);
    append_limited(&mut search_text, &[&state.search_text], SEARCH_TEXT_LIMIT);
    let fingerprint = hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    ParsedSession {
        summary,
        search_text,
        path: session.path.clone(),
        locator: DetailLocator {
            session_id: session.id,
            kind: session.kind,
            path: session.path,
            metadata_path: session.metadata_path,
            content_fingerprint: fingerprint,
        },
    }
}

fn normalize_timestamp(value: &Value) -> String {
    if let Some(text) = value.as_str()
        && !text.trim().is_empty()
    {
        return text.trim().to_string();
    }
    if let Some(num) = value.as_i64() {
        let millis = if num.abs() < 100_000_000_000 {
            num.saturating_mul(1000)
        } else {
            num
        };
        return timestamp_from_millis(millis).unwrap_or_default();
    }
    if let Some(num) = value.as_f64()
        && num.is_finite()
        && num > 0.0
    {
        let millis = if num < 100_000_000_000.0 {
            (num * 1000.0) as i64
        } else {
            num as i64
        };
        return timestamp_from_millis(millis).unwrap_or_default();
    }
    String::new()
}

fn extract_timestamp(value: &Value) -> String {
    for key in [
        "ts",
        "timestamp",
        "createdAt",
        "created_at",
        "startedAt",
        "started_at",
    ] {
        if let Some(field) = value.get(key) {
            let ts = normalize_timestamp(field);
            if !ts.is_empty() {
                return ts;
            }
        }
    }
    String::new()
}

fn extract_model_info(value: &Value) -> (String, String) {
    if let Some(info) = value.get("modelInfo").or_else(|| value.get("model_info")) {
        let provider = info["provider"]
            .as_str()
            .or_else(|| info["providerId"].as_str())
            .or_else(|| info["provider_id"].as_str())
            .unwrap_or_default()
            .trim()
            .to_string();
        let model = info["model"]
            .as_str()
            .or_else(|| info["modelId"].as_str())
            .or_else(|| info["model_id"].as_str())
            .or_else(|| info["id"].as_str())
            .unwrap_or_default()
            .trim()
            .to_string();
        if !model.is_empty() || !provider.is_empty() {
            return (provider, model);
        }
    }
    if let Some(model) = value["model"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if let Some((provider, name)) = model.split_once('/') {
            return (provider.to_string(), name.to_string());
        }
        return (String::new(), model.to_string());
    }
    (String::new(), String::new())
}

fn extract_usage_and_cost(value: &Value) -> (TokenUsage, f64) {
    let container = value
        .get("metrics")
        .or_else(|| value.get("usage"))
        .or_else(|| value.get("tokenUsage"))
        .or_else(|| value.get("tokens"))
        .unwrap_or(value);
    let usage = TokenUsage {
        input: container["input_tokens"]
            .as_u64()
            .or_else(|| container["inputTokens"].as_u64())
            .or_else(|| container["tokensIn"].as_u64())
            .or_else(|| container["promptTokens"].as_u64())
            .unwrap_or(0),
        output: container["output_tokens"]
            .as_u64()
            .or_else(|| container["outputTokens"].as_u64())
            .or_else(|| container["tokensOut"].as_u64())
            .or_else(|| container["completionTokens"].as_u64())
            .unwrap_or(0),
        cache_read: container["cache_read_input_tokens"]
            .as_u64()
            .or_else(|| container["cacheReadTokens"].as_u64())
            .or_else(|| container["cacheReads"].as_u64())
            .unwrap_or(0),
        cache_write: container["cache_creation_input_tokens"]
            .as_u64()
            .or_else(|| container["cacheWriteTokens"].as_u64())
            .or_else(|| container["cacheWrites"].as_u64())
            .unwrap_or(0),
    };
    let cost = container["cost"]
        .as_f64()
        .or_else(|| container["totalCost"].as_f64())
        .or_else(|| container["total_cost"].as_f64())
        .or_else(|| container["costUsd"].as_f64())
        .or_else(|| value["cost"].as_f64())
        .filter(|c| c.is_finite() && *c > 0.0)
        .unwrap_or(0.0);
    (usage, cost)
}

fn add_usage(target: &mut TokenUsage, delta: TokenUsage) {
    target.input = target.input.saturating_add(delta.input);
    target.output = target.output.saturating_add(delta.output);
    target.cache_read = target.cache_read.saturating_add(delta.cache_read);
    target.cache_write = target.cache_write.saturating_add(delta.cache_write);
}

fn extract_meta_from_json(value: &Value) -> SessionMeta {
    let (provider, model) = extract_model_info(value);
    let (usage, cost_usd) = extract_usage_and_cost(value);
    let created_at = extract_timestamp(value);
    let updated_at = normalize_timestamp(
        value
            .get("updatedAt")
            .or_else(|| value.get("updated_at"))
            .or_else(|| value.get("lastUpdatedAt"))
            .unwrap_or(&Value::Null),
    );
    SessionMeta {
        title: value["title"]
            .as_str()
            .or_else(|| value["name"].as_str())
            .unwrap_or_default()
            .trim()
            .to_string(),
        cwd: value["cwd"]
            .as_str()
            .or_else(|| value["workspace"].as_str())
            .or_else(|| value["workingDirectory"].as_str())
            .unwrap_or_default()
            .trim()
            .to_string(),
        model,
        provider,
        created_at,
        updated_at,
        usage,
        cost_usd,
    }
}

fn normalize_messages(
    entries: &[Value],
    default_timestamp: &str,
    source_type: &str,
) -> (Vec<Value>, SessionMeta) {
    let mut out = Vec::new();
    let mut meta = SessionMeta::default();
    for entry in entries {
        let (usage, cost) = extract_usage_and_cost(entry);
        add_usage(&mut meta.usage, usage);
        meta.cost_usd += cost;

        let (entry_provider, entry_model) = extract_model_info(entry);
        if meta.provider.is_empty() && !entry_provider.is_empty() {
            meta.provider = entry_provider;
        }
        if meta.model.is_empty() && !entry_model.is_empty() {
            meta.model = entry_model;
        }

        let role = entry["role"].as_str().unwrap_or("unknown");
        let timestamp = {
            let ts = extract_timestamp(entry);
            if ts.is_empty() {
                default_timestamp.to_string()
            } else {
                ts
            }
        };
        if !timestamp.is_empty() {
            if meta.created_at.is_empty() {
                meta.created_at = timestamp.clone();
            }
            meta.updated_at = timestamp.clone();
        }

        let content = entry.get("content").unwrap_or(&Value::Null);
        if let Some(text) = content.as_str() {
            if !text.trim().is_empty() {
                out.push(message_value(
                    role,
                    text,
                    &timestamp,
                    source_type,
                    "text",
                    role == "system",
                ));
            }
            continue;
        }
        if let Some(blocks) = content.as_array() {
            for block in blocks {
                let block_type = block["type"].as_str().unwrap_or("text");
                match block_type {
                    "text" => {
                        let text = block["text"].as_str().unwrap_or_default();
                        if !text.trim().is_empty() {
                            out.push(message_value(
                                role,
                                text,
                                &timestamp,
                                source_type,
                                "text",
                                role == "system",
                            ));
                        }
                    }
                    "thinking" | "reasoning" => {
                        let text = block["thinking"]
                            .as_str()
                            .or_else(|| block["text"].as_str())
                            .unwrap_or_default();
                        if !text.trim().is_empty() {
                            out.push(message_value(
                                "assistant",
                                text,
                                &timestamp,
                                source_type,
                                "thinking",
                                true,
                            ));
                        }
                    }
                    "tool_use" | "tool_call" | "tool-call" => {
                        let name = block["name"].as_str().unwrap_or("tool");
                        let input = block
                            .get("input")
                            .or_else(|| block.get("arguments"))
                            .map(|v| {
                                if let Some(s) = v.as_str() {
                                    s.to_string()
                                } else {
                                    serde_json::to_string_pretty(v).unwrap_or_default()
                                }
                            })
                            .unwrap_or_default();
                        let mut msg = message_value(
                            "tool",
                            format!("{name}\n{input}").trim(),
                            &timestamp,
                            source_type,
                            "tool_call",
                            false,
                        );
                        msg["tool_name"] = json!(name);
                        msg["tool_kind"] = json!("tool_call");
                        if let Some(id) = block["id"].as_str() {
                            msg["tool_call_id"] = json!(id);
                        }
                        out.push(msg);
                    }
                    "tool_result" => {
                        let text = if let Some(s) = block["content"].as_str() {
                            s.to_string()
                        } else if let Some(arr) = block["content"].as_array() {
                            arr.iter()
                                .filter_map(|item| item["text"].as_str())
                                .collect::<Vec<_>>()
                                .join("\n")
                        } else {
                            block["output"].as_str().unwrap_or_default().to_string()
                        };
                        let mut msg = message_value(
                            "tool",
                            &text,
                            &timestamp,
                            source_type,
                            "tool_result",
                            false,
                        );
                        msg["tool_kind"] = json!("tool_result");
                        if let Some(id) = block["tool_use_id"]
                            .as_str()
                            .or_else(|| block["callId"].as_str())
                        {
                            msg["tool_call_id"] = json!(id);
                        }
                        if block["is_error"].as_bool() == Some(true)
                            || block["isError"].as_bool() == Some(true)
                        {
                            msg["is_error"] = Value::Bool(true);
                        }
                        out.push(msg);
                    }
                    _ => {}
                }
            }
        }
    }
    (out, meta)
}

/// 解析 SQLite 索引行指向的 `messages_path`（仅允许落在授权根内部，拒绝根外逃逸与符号链接）。
fn resolve_sqlite_messages_path(
    root: &Path,
    db_path: &Path,
    raw_path: &str,
) -> Result<PathBuf, String> {
    let trimmed = raw_path.trim();
    if trimmed.is_empty() {
        return Err("messages_path 为空".to_string());
    }
    let candidate = PathBuf::from(trimmed);
    if candidate.is_absolute() {
        return validate_within_root(root, &candidate);
    }
    // 相对路径按 root、root/data、db 所在目录的父目录依次尝试，均严格校验根内边界。
    let mut bases = vec![root.to_path_buf(), root.join("data")];
    if let Some(db_parent) = db_path.parent() {
        bases.push(db_parent.to_path_buf());
        if let Some(grand) = db_parent.parent() {
            bases.push(grand.to_path_buf());
        }
    }
    for base in bases {
        let joined = base.join(&candidate);
        if let Ok(verified) = validate_within_root(root, &joined)
            && verified.is_file()
        {
            return Ok(verified);
        }
    }
    Err(format!(
        "Cline 索引指向的正文路径无效或超出授权根：{trimmed}"
    ))
}

type SqliteLoadResult = (Vec<DiscoveredSession>, Vec<(String, SessionMeta)>);

fn load_from_sqlite(root: &Path, db_path: &Path) -> Result<SqliteLoadResult, String> {
    validate_within_root(root, db_path)?;
    let connection = Connection::open_with_flags(
        db_path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|error| {
        format!(
            "无法只读打开 Cline 数据库（{}）：{error}",
            db_path.display()
        )
    })?;
    connection
        .busy_timeout(Duration::from_secs(2))
        .map_err(error_text)?;

    let tables: BTreeSet<String> = connection
        .prepare("select name from sqlite_master where type = 'table'")
        .map_err(error_text)?
        .query_map([], |row| row.get::<_, String>(0))
        .map_err(error_text)?
        .collect::<Result<_, _>>()
        .map_err(error_text)?;

    if tables.is_empty() {
        return Ok((Vec::new(), Vec::new()));
    }
    if !tables.contains("sessions") {
        return Err("Cline sessions.db 缺少 sessions 表，无法识别格式".to_string());
    }

    let columns: BTreeSet<String> = connection
        .prepare("pragma table_info(sessions)")
        .map_err(error_text)?
        .query_map([], |row| row.get::<_, String>(1))
        .map_err(error_text)?
        .collect::<Result<_, _>>()
        .map_err(error_text)?;

    let id_col = if columns.contains("session_id") {
        "session_id"
    } else if columns.contains("id") {
        "id"
    } else {
        return Err("Cline sessions 表缺少 session_id/id 列".to_string());
    };
    let created_col = if columns.contains("started_at") {
        "started_at"
    } else if columns.contains("created_at") {
        "created_at"
    } else {
        "null"
    };
    let col_or_null = |name: &str| {
        if columns.contains(name) {
            name.to_string()
        } else {
            "null".to_string()
        }
    };
    let inline_col = if columns.contains("messages") {
        "messages"
    } else if columns.contains("data") {
        "data"
    } else {
        "null"
    };

    let has_messages_table = tables.contains("messages");
    let sql = format!(
        "select {id_col}, {}, {}, {}, {created_col}, {}, {}, {}, {inline_col} from sessions",
        col_or_null("title"),
        col_or_null("cwd"),
        col_or_null("model"),
        col_or_null("updated_at"),
        col_or_null("messages_path"),
        col_or_null("metadata_json"),
    );

    let mut stmt = connection.prepare(&sql).map_err(error_text)?;
    let mut rows = stmt.query([]).map_err(error_text)?;
    let mut sessions = Vec::new();
    let mut orphan_meta = Vec::new();

    while let Some(row) = rows.next().map_err(error_text)? {
        let id: String = row.get(0).map_err(error_text)?;
        let title: String = row
            .get::<_, Option<String>>(1)
            .unwrap_or(None)
            .unwrap_or_default();
        let cwd: String = row
            .get::<_, Option<String>>(2)
            .unwrap_or(None)
            .unwrap_or_default();
        let model_raw: String = row
            .get::<_, Option<String>>(3)
            .unwrap_or(None)
            .unwrap_or_default();
        let created_val = sql_value_ref(row.get_ref(4).ok());
        let updated_val = sql_value_ref(row.get_ref(5).ok());
        let messages_path_raw: Option<String> = row.get(6).unwrap_or(None);
        let metadata_json_raw: Option<String> = row.get(7).unwrap_or(None);
        let inline_json: Option<String> = row.get(8).unwrap_or(None);

        let mut idx_meta = SessionMeta {
            title,
            cwd,
            created_at: normalize_timestamp(&created_val),
            updated_at: normalize_timestamp(&updated_val),
            ..SessionMeta::default()
        };
        if !model_raw.is_empty() {
            if let Some((provider, model)) = model_raw.split_once('/') {
                idx_meta.provider = provider.to_string();
                idx_meta.model = model.to_string();
            } else {
                idx_meta.model = model_raw;
            }
        }
        if let Some(meta_text) = metadata_json_raw.as_deref()
            && let Ok(meta_val) = serde_json::from_str::<Value>(meta_text)
        {
            idx_meta.merge_missing(&extract_meta_from_json(&meta_val));
        }

        // 1) 官方 v4.1.30：索引指向外部 messages_path 正文文件（强制校验根内边界）
        if let Some(raw_msg_path) = messages_path_raw
            .as_deref()
            .map(str::trim)
            .filter(|p| !p.is_empty())
        {
            match resolve_sqlite_messages_path(root, db_path, raw_msg_path) {
                Ok(verified_msg_path) => {
                    let meta_sidecar = verified_msg_path
                        .parent()
                        .map(|dir| dir.join(format!("{id}.metadata.json")))
                        .filter(|p| safe_file_in_root(root, p));
                    if let Ok(Some(mut file_session)) =
                        load_modern_file(root, &verified_msg_path, meta_sidecar.as_deref())
                    {
                        file_session.id = id.clone();
                        file_session.meta.merge_missing(&idx_meta);
                        if !file_session.messages.is_empty() {
                            sessions.push(file_session);
                            continue;
                        }
                    }
                }
                Err(_) => {
                    // 根外路径或非法符号链接：安全拒绝，绝不读取根外文件。
                    orphan_meta.push((id, idx_meta));
                    continue;
                }
            }
        }

        // 2) 尝试读取兼容 messages 表或内联 messages JSON
        let mut raw_entries = Vec::new();
        if has_messages_table {
            let mut msg_stmt = connection
                .prepare("select role, content, created_at from messages where session_id = ?1 order by rowid")
                .map_err(error_text)?;
            let mut msg_rows = msg_stmt.query([&id]).map_err(error_text)?;
            while let Some(msg_row) = msg_rows.next().map_err(error_text)? {
                let role: String = msg_row
                    .get::<_, Option<String>>(0)
                    .unwrap_or(None)
                    .unwrap_or_else(|| "unknown".into());
                let raw_content: String = msg_row
                    .get::<_, Option<String>>(1)
                    .unwrap_or(None)
                    .unwrap_or_default();
                let content = serde_json::from_str::<Value>(&raw_content)
                    .unwrap_or(Value::String(raw_content));
                let ts_val = sql_value_ref(msg_row.get_ref(2).ok());
                raw_entries.push(json!({
                    "role": role,
                    "content": content,
                    "createdAt": ts_val,
                }));
            }
        } else if let Some(text) = inline_json
            && let Ok(parsed) = serde_json::from_str::<Value>(&text)
        {
            if let Some(arr) = parsed.as_array() {
                raw_entries = arr.clone();
            } else if let Some(arr) = parsed["messages"].as_array() {
                raw_entries = arr.clone();
            }
        }

        let (messages, mut msg_meta) =
            normalize_messages(&raw_entries, &idx_meta.created_at, "cline_db");
        msg_meta.merge_missing(&idx_meta);

        if messages.is_empty() {
            // 空索引不占据 ID，仅保留元数据供后续文件或 legacy task 关联使用。
            orphan_meta.push((id, msg_meta));
        } else {
            sessions.push(DiscoveredSession {
                id,
                kind: EntryKind::ModernDb,
                path: db_path.to_path_buf(),
                metadata_path: None,
                meta: msg_meta,
                messages,
                raw_events: raw_entries,
            });
        }
    }
    Ok((sessions, orphan_meta))
}

fn sql_value_ref(value: Option<rusqlite::types::ValueRef<'_>>) -> Value {
    match value {
        Some(rusqlite::types::ValueRef::Integer(n)) => json!(n),
        Some(rusqlite::types::ValueRef::Real(n)) => json!(n),
        Some(rusqlite::types::ValueRef::Text(bytes)) => json!(String::from_utf8_lossy(bytes)),
        _ => Value::Null,
    }
}

fn fallback_session_id_from_path(path: &Path) -> String {
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default();
    if let Some(stripped) = name.strip_suffix(".messages.json")
        && !stripped.is_empty()
    {
        return stripped.to_string();
    }
    if name == "messages.json"
        && let Some(parent_name) = path
            .parent()
            .and_then(|p| p.file_name())
            .and_then(|n| n.to_str())
        && !parent_name.is_empty()
    {
        return parent_name.to_string();
    }
    path.file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("cline-session")
        .to_string()
}

fn load_modern_file(
    root: &Path,
    path: &Path,
    metadata_path: Option<&Path>,
) -> Result<Option<DiscoveredSession>, String> {
    let verified_path = validate_within_root(root, path)?;
    let meta_stat = fs::metadata(&verified_path).map_err(error_text)?;
    if meta_stat.len() > MAX_SESSION_FILE_BYTES {
        return Err(format!(
            "Cline 会话文件超过大小上限：{}",
            verified_path.display()
        ));
    }
    let text = fs::read_to_string(&verified_path).map_err(error_text)?;
    if text.trim().is_empty() {
        return Ok(None);
    }
    let fallback_id = fallback_session_id_from_path(&verified_path);

    let mut sidecar_meta = SessionMeta::default();
    let mut verified_meta_path = None;
    if let Some(meta_path) = metadata_path
        && let Ok(checked) = validate_within_root(root, meta_path)
        && let Ok(meta_text) = fs::read_to_string(&checked)
        && let Ok(meta_val) = serde_json::from_str::<Value>(&meta_text)
    {
        sidecar_meta = extract_meta_from_json(&meta_val);
        verified_meta_path = Some(checked);
    }

    if verified_path.extension().and_then(|e| e.to_str()) == Some("jsonl") {
        let mut raw_entries = Vec::new();
        let mut id = fallback_id;
        let mut file_meta = SessionMeta::default();
        for line in text.lines() {
            if line.trim().is_empty() {
                continue;
            }
            let Ok(record) = serde_json::from_str::<Value>(line) else {
                continue;
            };
            if let Some(v) = record["sessionId"]
                .as_str()
                .or_else(|| record["session_id"].as_str())
            {
                id = v.to_string();
            }
            file_meta.merge_missing(&extract_meta_from_json(&record));
            if record.get("role").is_some() {
                raw_entries.push(record);
            }
        }
        let (messages, mut msg_meta) =
            normalize_messages(&raw_entries, &file_meta.created_at, "cline_session");
        msg_meta.merge_missing(&file_meta);
        msg_meta.merge_missing(&sidecar_meta);
        return Ok(Some(DiscoveredSession {
            id,
            kind: EntryKind::ModernFile,
            path: verified_path,
            metadata_path: verified_meta_path,
            meta: msg_meta,
            messages,
            raw_events: raw_entries,
        }));
    }

    let root_val: Value =
        serde_json::from_str(&text).map_err(|error| format!("Cline 会话 JSON 无效：{error}"))?;
    let (id, file_meta, raw_entries) = if let Some(arr) = root_val.as_array() {
        // 官方 v4.1.30 `<id>.messages.json` 可直接为消息数组。
        (fallback_id, SessionMeta::default(), arr.clone())
    } else {
        let id = root_val["sessionId"]
            .as_str()
            .or_else(|| root_val["session_id"].as_str())
            .or_else(|| root_val["id"].as_str())
            .unwrap_or(&fallback_id)
            .to_string();
        let file_meta = extract_meta_from_json(&root_val);
        let raw_entries = root_val["messages"]
            .as_array()
            .or_else(|| root_val["history"].as_array())
            .cloned()
            .unwrap_or_default();
        (id, file_meta, raw_entries)
    };

    let (messages, mut msg_meta) =
        normalize_messages(&raw_entries, &file_meta.created_at, "cline_session");
    msg_meta.merge_missing(&file_meta);
    msg_meta.merge_missing(&sidecar_meta);
    Ok(Some(DiscoveredSession {
        id,
        kind: EntryKind::ModernFile,
        path: verified_path,
        metadata_path: verified_meta_path,
        meta: msg_meta,
        messages,
        raw_events: raw_entries,
    }))
}

fn load_legacy_task(
    root: &Path,
    task_dir: &Path,
    history_path: &Path,
) -> Result<Option<DiscoveredSession>, String> {
    let verified_history = validate_within_root(root, history_path)?;
    let meta_stat = fs::metadata(&verified_history).map_err(error_text)?;
    if meta_stat.len() > MAX_SESSION_FILE_BYTES {
        return Err(format!(
            "Cline 任务历史超过大小上限：{}",
            verified_history.display()
        ));
    }
    let text = fs::read_to_string(&verified_history).map_err(error_text)?;
    if text.trim().is_empty() {
        return Ok(None);
    }
    let raw_entries: Vec<Value> = serde_json::from_str(&text)
        .map_err(|error| format!("Cline 旧代任务 JSON 无效：{error}"))?;
    let id = task_dir
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("cline-task")
        .to_string();

    // 仅读取白名单 task_metadata.json，绝不读取 provider settings / keys。
    let mut task_meta = SessionMeta::default();
    let meta_path = task_dir.join("task_metadata.json");
    if let Ok(verified_meta) = validate_within_root(root, &meta_path)
        && verified_meta.is_file()
        && let Ok(meta_text) = fs::read_to_string(&verified_meta)
        && let Ok(meta_val) = serde_json::from_str::<Value>(&meta_text)
    {
        task_meta = extract_meta_from_json(&meta_val);
        if task_meta.model.is_empty()
            && let Some(m) = meta_val["model_usage"][0]["model_id"].as_str()
        {
            task_meta.model = m.to_string();
        }
    }

    if task_meta.created_at.is_empty()
        && let Some(ts) = id.parse::<i64>().ok().and_then(timestamp_from_millis)
    {
        task_meta.created_at = ts;
    }
    let (messages, mut msg_meta) =
        normalize_messages(&raw_entries, &task_meta.created_at, "cline_legacy_task");
    msg_meta.merge_missing(&task_meta);
    Ok(Some(DiscoveredSession {
        id,
        kind: EntryKind::LegacyTask,
        path: verified_history,
        metadata_path: None,
        meta: msg_meta,
        messages,
        raw_events: raw_entries,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sessions::SourceFormat;
    use tempfile::tempdir;

    fn test_source(root: PathBuf) -> Source {
        Source {
            kind: "cline",
            display_name: "Cline",
            root,
            format: SourceFormat::Cline,
            archived: false,
        }
    }

    #[test]
    fn 官方_v4130_索引嵌套正文_空索引回退_统计与根外路径拒绝() {
        let dir = tempdir().unwrap();
        let root = dir.path().join(".cline");
        let external = dir.path().join("outside");
        fs::create_dir_all(root.join("data/db")).unwrap();
        fs::create_dir_all(root.join("data/sessions/ses_v4")).unwrap();
        fs::create_dir_all(root.join("tasks/ses_fallback")).unwrap();
        fs::create_dir_all(&external).unwrap();

        // 敏感凭据文件与根外文件，确保绝不读取或泄漏。
        fs::write(
            root.join("data/settings.json"),
            r#"{"apiKey":"sk-secret-must-not-leak"}"#,
        )
        .unwrap();
        let outside_file = external.join("leak.messages.json");
        fs::write(
            &outside_file,
            json!([{"role":"user","content":"根外敏感正文"}]).to_string(),
        )
        .unwrap();

        // 官方 v4.1.30 索引表（无 messages 表，使用 session_id / started_at / messages_path / metadata_json）
        let db_path = root.join("data/db/sessions.db");
        let conn = Connection::open(&db_path).unwrap();
        conn.execute_batch(
            "create table sessions (
                session_id text primary key,
                started_at integer,
                updated_at integer,
                messages_path text,
                metadata_json text
            );",
        )
        .unwrap();
        // 1) ses_v4：正常指向 data/sessions/ses_v4/ses_v4.messages.json
        conn.execute(
            "insert into sessions values (?1, ?2, ?3, ?4, ?5)",
            rusqlite::params![
                "ses_v4",
                1787184000000_i64,
                1787184090000_i64,
                "data/sessions/ses_v4/ses_v4.messages.json",
                json!({
                    "title": "v4.1.30 正式嵌套会话",
                    "cwd": "/work/cline-v4",
                    "modelInfo": { "provider": "anthropic", "modelId": "claude-sonnet-4" }
                })
                .to_string(),
            ],
        )
        .unwrap();
        // 2) ses_fallback：空索引（无正文路径），但 legacy tasks/ses_fallback 有有效正文 -> 不应被空索引遮蔽！
        conn.execute(
            "insert into sessions values (?1, ?2, ?3, null, ?4)",
            rusqlite::params![
                "ses_fallback",
                1787183000000_i64,
                1787183050000_i64,
                json!({"title": "索引补充标题", "cwd": "/work/legacy"}).to_string(),
            ],
        )
        .unwrap();
        // 3) ses_escape：恶意 messages_path 指向授权根之外 -> 必须拒绝！
        conn.execute(
            "insert into sessions values (?1, ?2, ?3, ?4, null)",
            rusqlite::params![
                "ses_escape",
                1787182000000_i64,
                1787182050000_i64,
                outside_file.to_string_lossy().to_string(),
            ],
        )
        .unwrap();
        drop(conn);

        // 写入 ses_v4 嵌套正文（使用官方 ts / modelInfo / metrics / tool_result.is_error）
        let v4_messages_path = root.join("data/sessions/ses_v4/ses_v4.messages.json");
        fs::write(
            &v4_messages_path,
            json!([
                {
                    "role": "user",
                    "ts": 1787184001000_i64,
                    "content": [{"type": "text", "text": "验证 v4.1.30 嵌套消息契约"}]
                },
                {
                    "role": "assistant",
                    "ts": 1787184005000_i64,
                    "modelInfo": {"provider": "anthropic", "model": "claude-sonnet-4"},
                    "metrics": {
                        "tokensIn": 300,
                        "tokensOut": 120,
                        "cacheReads": 50,
                        "cacheWrites": 20,
                        "cost": 0.0125
                    },
                    "content": [
                        {"type": "tool_use", "id": "call_err", "name": "bash", "input": {"cmd": "false"}},
                        {"type": "text", "text": "执行失败，继续排查"}
                    ]
                },
                {
                    "role": "user",
                    "ts": 1787184006000_i64,
                    "content": [
                        {"type": "tool_result", "tool_use_id": "call_err", "is_error": true, "content": "exit status 1"}
                    ]
                }
            ])
            .to_string(),
        )
        .unwrap();

        // 写入同 ID 的 legacy task 副本，验证不会被旧副本覆盖
        fs::create_dir_all(root.join("tasks/ses_v4")).unwrap();
        fs::write(
            root.join("tasks/ses_v4/api_conversation_history.json"),
            json!([{"role":"user","content":"旧副本内容不应覆盖"}]).to_string(),
        )
        .unwrap();

        // 写入 ses_fallback 的有效旧代任务正文
        fs::write(
            root.join("tasks/ses_fallback/api_conversation_history.json"),
            json!([
                {"role": "user", "content": [{"type": "text", "text": "空索引下的有效旧代正文"}]}
            ])
            .to_string(),
        )
        .unwrap();

        let source = test_source(root.clone());
        let cache = IndexCache::open_at(&dir.path().join("cache.sqlite"));
        let parsed = parse_source(&source, &cache).unwrap();
        assert!(parsed.errors.is_empty());
        assert_eq!(
            parsed.sessions.len(),
            2,
            "应保留 ses_v4 与 ses_fallback，拒绝 ses_escape"
        );

        for session in &parsed.sessions {
            assert!(!session.search_text.contains("sk-secret-must-not-leak"));
            assert!(!session.search_text.contains("根外敏感正文"));
            assert_eq!(session.summary["source_read_only"], true);
            assert_eq!(session.summary["resume_supported"], false);
        }

        // 验证 ses_v4 的契约字段、统计、费用、工具失败、详情与导出一致
        let v4 = parsed
            .sessions
            .iter()
            .find(|s| s.summary["id"] == "ses_v4")
            .unwrap();
        assert_eq!(v4.summary["title"], "v4.1.30 正式嵌套会话");
        assert_eq!(v4.summary["cwd"], "/work/cline-v4");
        assert_eq!(v4.summary["model"], "claude-sonnet-4");
        assert_eq!(v4.summary["model_provider"], "anthropic");
        assert_eq!(v4.summary["input_tokens"], 300);
        assert_eq!(v4.summary["output_tokens"], 120);
        // AllSessions 统一将 cache_read(50) + cache_write(20) 汇总为 cached_input_tokens
        assert_eq!(v4.summary["cached_input_tokens"], 70);
        assert!(v4.summary["total_cost_usd"].as_f64().unwrap() > 0.01);
        assert!(v4.search_text.contains("验证 v4.1.30 嵌套消息契约"));
        assert!(!v4.search_text.contains("旧副本内容不应覆盖"));

        let mut exported = Vec::new();
        let detail = visit_detail(&source, &v4.locator, &mut |m| exported.push(m.clone())).unwrap();
        let msgs = detail["conversation_messages"].as_array().unwrap();
        assert_eq!(msgs.len(), exported.len());
        assert_eq!(msgs.len(), 4);
        assert_eq!(msgs[3]["source_subtype"], "tool_result");
        assert_eq!(msgs[3]["is_error"], true);

        // 验证空索引未遮蔽 ses_fallback 有效正文，并继承了索引标题
        let fallback = parsed
            .sessions
            .iter()
            .find(|s| s.summary["id"] == "ses_fallback")
            .unwrap();
        assert_eq!(fallback.summary["title"], "索引补充标题");
        assert!(fallback.search_text.contains("空索引下的有效旧代正文"));

        // 嵌套正文变更后，缓存指纹必须失效刷新
        assert!(cached_source(&source, &cache).is_some());
        fs::write(
            &v4_messages_path,
            json!([
                {"role": "user", "ts": 1787184001000_i64, "content": "已更新的嵌套正文内容"}
            ])
            .to_string(),
        )
        .unwrap();
        assert!(cached_source(&source, &cache).is_none());
        let reparsed = parse_source(&source, &cache).unwrap();
        let updated = reparsed
            .sessions
            .iter()
            .find(|s| s.summary["id"] == "ses_v4")
            .unwrap();
        assert!(updated.search_text.contains("已更新的嵌套正文内容"));
    }

    #[cfg(unix)]
    #[test]
    fn 拒绝中间目录符号链接与根外详情读取() {
        let dir = tempdir().unwrap();
        let root = dir.path().join(".cline");
        let outside = dir.path().join("outside_session");
        fs::create_dir_all(root.join("data/sessions")).unwrap();
        fs::create_dir_all(&outside).unwrap();
        let outside_msg = outside.join("link_ses.messages.json");
        fs::write(
            &outside_msg,
            json!([{"role":"user","content":"通过中间目录 symlink 逃逸"}]).to_string(),
        )
        .unwrap();
        std::os::unix::fs::symlink(&outside, root.join("data/sessions/link_ses")).unwrap();

        let source = test_source(root.clone());
        let parsed = parse_source(&source, &IndexCache::disabled()).unwrap();
        assert!(parsed.sessions.is_empty());

        // 直接构造指向中间符号链接或根外的 DetailLocator 必须被 visit_detail 拒绝
        let bad_locator = DetailLocator {
            session_id: "link_ses".into(),
            kind: EntryKind::ModernFile,
            path: root.join("data/sessions/link_ses/link_ses.messages.json"),
            metadata_path: None,
            content_fingerprint: String::new(),
        };
        assert!(visit_detail(&source, &bad_locator, &mut |_| {}).is_err());

        let outside_locator = DetailLocator {
            session_id: "outside".into(),
            kind: EntryKind::ModernFile,
            path: outside_msg,
            metadata_path: None,
            content_fingerprint: String::new(),
        };
        assert!(visit_detail(&source, &outside_locator, &mut |_| {}).is_err());
    }
}
