//! Cline 本地会话适配器（IDE、CLI、SDK）。
//!
//! 仅限本机只读访问白名单目录与数据库：
//! - 现代会话数据库：`<root>/data/db/sessions.db` 或 `<root>/db/sessions.db`
//! - 现代会话文件：`<root>/data/sessions/*.json[l]` 或 `<root>/sessions/*.json[l]`
//! - 旧代任务转录：`<root>/tasks/<id>/api_conversation_history.json`（或 `data/tasks/...`）
//!
//! 严格忽略 provider settings、API keys、凭据文件与符号链接；首版不开放恢复与删除。

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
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

struct DiscoveredSession {
    id: String,
    kind: EntryKind,
    path: PathBuf,
    title: String,
    cwd: String,
    model: String,
    created_at: String,
    updated_at: String,
    usage: TokenUsage,
    messages: Vec<Value>,
    raw_events: Vec<Value>,
}

fn is_symlink(path: &Path) -> bool {
    fs::symlink_metadata(path)
        .map(|meta| meta.file_type().is_symlink())
        .unwrap_or(false)
}

fn safe_existing_file(path: &Path) -> bool {
    !is_symlink(path) && path.is_file()
}

fn safe_existing_dir(path: &Path) -> bool {
    !is_symlink(path) && path.is_dir()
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
        return (root.file_name().and_then(|n| n.to_str()) == Some("sessions.db")
            && !is_symlink(root))
        .then(|| vec![root.to_path_buf()])
        .unwrap_or_default();
    }
    let mut dbs = Vec::new();
    for rel in [
        Path::new("data").join("db").join("sessions.db"),
        Path::new("db").join("sessions.db"),
        PathBuf::from("sessions.db"),
    ] {
        let candidate = root.join(rel);
        if safe_existing_file(&candidate) && !dbs.contains(&candidate) {
            dbs.push(candidate);
        }
    }
    dbs
}

fn candidate_session_dirs(root: &Path) -> Vec<PathBuf> {
    if !safe_existing_dir(root) {
        return Vec::new();
    }
    let mut dirs = Vec::new();
    for candidate in [
        root.join("data").join("sessions"),
        root.join("sessions"),
        root.to_path_buf(),
    ] {
        if candidate == root
            && root.file_name().and_then(|n| n.to_str()) != Some("sessions")
        {
            continue;
        }
        if safe_existing_dir(&candidate) && !dirs.contains(&candidate) {
            dirs.push(candidate);
        }
    }
    dirs
}

fn candidate_task_dirs(root: &Path) -> Vec<PathBuf> {
    if !safe_existing_dir(root) {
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
        if safe_existing_dir(&candidate) && !dirs.contains(&candidate) {
            dirs.push(candidate);
        }
    }
    dirs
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
    for dir in candidate_session_dirs(root) {
        if let Ok(entries) = fs::read_dir(&dir) {
            let mut files: Vec<PathBuf> = entries
                .filter_map(Result::ok)
                .map(|entry| entry.path())
                .filter(|path| {
                    safe_existing_file(path)
                        && matches!(
                            path.extension().and_then(|e| e.to_str()),
                            Some("json" | "jsonl")
                        )
                })
                .collect();
            files.sort();
            for file in files {
                if let Ok(meta) = fs::metadata(&file) {
                    let modified = meta
                        .modified()
                        .ok()
                        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                        .map(|d| d.as_nanos())
                        .unwrap_or(0);
                    hasher.update(file.to_string_lossy().as_bytes());
                    hasher.update(meta.len().to_le_bytes());
                    hasher.update(modified.to_le_bytes());
                    found = true;
                }
            }
        }
    }
    for dir in candidate_task_dirs(root) {
        if let Ok(entries) = fs::read_dir(&dir) {
            let mut task_dirs: Vec<PathBuf> = entries
                .filter_map(Result::ok)
                .map(|entry| entry.path())
                .filter(|path| safe_existing_dir(path))
                .collect();
            task_dirs.sort();
            for task_dir in task_dirs {
                for file_name in ["api_conversation_history.json", "task_metadata.json"] {
                    let file = task_dir.join(file_name);
                    if safe_existing_file(&file)
                        && let Ok(meta) = fs::metadata(&file)
                    {
                        let modified = meta
                            .modified()
                            .ok()
                            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                            .map(|d| d.as_nanos())
                            .unwrap_or(0);
                        hasher.update(file.to_string_lossy().as_bytes());
                        hasher.update(meta.len().to_le_bytes());
                        hasher.update(modified.to_le_bytes());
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
    let mut by_id: BTreeMap<String, DiscoveredSession> = BTreeMap::new();

    // 1. 现代 sessions.db（最高优先级）
    for db_path in candidate_databases(&source.root) {
        match load_from_sqlite(&db_path) {
            Ok(items) => {
                for item in items {
                    by_id.entry(item.id.clone()).or_insert(item);
                }
            }
            Err(error) => errors.push((db_path.to_string_lossy().into_owned(), error)),
        }
    }

    // 2. 现代 sessions/*.json(l)
    for dir in candidate_session_dirs(&source.root) {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        let mut files: Vec<PathBuf> = entries
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .filter(|path| {
                safe_existing_file(path)
                    && matches!(
                        path.extension().and_then(|e| e.to_str()),
                        Some("json" | "jsonl")
                    )
            })
            .collect();
        files.sort();
        for file in files {
            match load_modern_file(&file) {
                Ok(Some(item)) => {
                    by_id.entry(item.id.clone()).or_insert(item);
                }
                Ok(None) => {}
                Err(error) => errors.push((file.to_string_lossy().into_owned(), error)),
            }
        }
    }

    // 3. 旧代 tasks/<id>/api_conversation_history.json（最低优先级，已有现代副本则去重）
    for dir in candidate_task_dirs(&source.root) {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        let mut task_dirs: Vec<PathBuf> = entries
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .filter(|path| safe_existing_dir(path))
            .collect();
        task_dirs.sort();
        for task_dir in task_dirs {
            let history_path = task_dir.join("api_conversation_history.json");
            if !safe_existing_file(&history_path) {
                continue;
            }
            match load_legacy_task(&task_dir, &history_path) {
                Ok(Some(item)) => {
                    by_id.entry(item.id.clone()).or_insert(item);
                }
                Ok(None) => {}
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
    if is_symlink(&locator.path) {
        return Err("Cline 会话路径不能是符号链接".to_string());
    }
    let session = match locator.kind {
        EntryKind::ModernDb => load_from_sqlite(&locator.path)?
            .into_iter()
            .find(|item| item.id == locator.session_id)
            .ok_or_else(|| format!("未在 Cline 数据库中找到会话 {}", locator.session_id))?,
        EntryKind::ModernFile => load_modern_file(&locator.path)?
            .ok_or_else(|| format!("Cline 会话文件 {} 为空", locator.path.display()))?,
        EntryKind::LegacyTask => {
            let task_dir = locator
                .path
                .parent()
                .ok_or_else(|| "无法确定 Cline 任务目录".to_string())?;
            load_legacy_task(task_dir, &locator.path)?
                .ok_or_else(|| format!("Cline 任务历史 {} 为空", locator.path.display()))?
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
        events.push(json!({
            "line_number": index + 1,
            "timestamp": event["timestamp"],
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
    state.cwd = session.cwd.clone();
    state.custom_title = session.title.clone();
    state.timestamp = session.created_at.clone();
    state.last_timestamp = if session.updated_at.is_empty() {
        session.created_at.clone()
    } else {
        session.updated_at.clone()
    };
    if !session.model.is_empty() {
        state.provider = session
            .model
            .split_once('/')
            .map(|(provider, _)| provider.to_string())
            .unwrap_or_else(|| "cline".to_string());
    }
    if session.usage.sum() > 0 {
        state.record_usage(&state.last_timestamp.clone(), session.usage, &session.model);
    }
    state
}

fn finalize_summary(state: &ParseState, session: &DiscoveredSession, source: &Source) -> Value {
    let mut summary = state.summary(&session.path, source);
    if !session.title.trim().is_empty() {
        summary["title"] = Value::String(session.title.clone());
    }
    if !session.model.is_empty() {
        summary["model"] = Value::String(session.model.clone());
    }
    summary["source_read_only"] = Value::Bool(true);
    summary["resume_supported"] = Value::Bool(false);
    summary
}

fn build_parsed_session(session: DiscoveredSession, source: &Source) -> ParsedSession {
    let mut state = build_parse_state(&session);
    let mut hasher = Sha256::new();
    hasher.update(session.id.as_bytes());
    hasher.update(session.title.as_bytes());
    hasher.update(session.updated_at.as_bytes());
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
    String::new()
}

fn extract_usage(value: &Value) -> TokenUsage {
    let u = value
        .get("usage")
        .or_else(|| value.get("tokenUsage"))
        .or_else(|| value.get("tokens"))
        .unwrap_or(value);
    TokenUsage {
        input: u["input_tokens"]
            .as_u64()
            .or_else(|| u["inputTokens"].as_u64())
            .or_else(|| u["tokensIn"].as_u64())
            .unwrap_or(0),
        output: u["output_tokens"]
            .as_u64()
            .or_else(|| u["outputTokens"].as_u64())
            .or_else(|| u["tokensOut"].as_u64())
            .unwrap_or(0),
        cache_read: u["cache_read_input_tokens"]
            .as_u64()
            .or_else(|| u["cacheReadTokens"].as_u64())
            .or_else(|| u["cacheReads"].as_u64())
            .unwrap_or(0),
        cache_write: u["cache_creation_input_tokens"]
            .as_u64()
            .or_else(|| u["cacheWriteTokens"].as_u64())
            .or_else(|| u["cacheWrites"].as_u64())
            .unwrap_or(0),
    }
}

fn add_usage(target: &mut TokenUsage, delta: TokenUsage) {
    target.input = target.input.saturating_add(delta.input);
    target.output = target.output.saturating_add(delta.output);
    target.cache_read = target.cache_read.saturating_add(delta.cache_read);
    target.cache_write = target.cache_write.saturating_add(delta.cache_write);
}

fn normalize_messages(
    entries: &[Value],
    default_timestamp: &str,
    source_type: &str,
) -> (Vec<Value>, TokenUsage) {
    let mut out = Vec::new();
    let mut total_usage = TokenUsage::default();
    for entry in entries {
        add_usage(&mut total_usage, extract_usage(entry));
        let role = entry["role"].as_str().unwrap_or("unknown");
        let timestamp = {
            let ts = normalize_timestamp(&entry["timestamp"]);
            if ts.is_empty() {
                let ts2 = normalize_timestamp(&entry["createdAt"]);
                if ts2.is_empty() {
                    default_timestamp.to_string()
                } else {
                    ts2
                }
            } else {
                ts
            }
        };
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
                            &format!("{name}\n{input}").trim().to_string(),
                            &timestamp,
                            source_type,
                            "tool_call",
                            false,
                        );
                        msg["tool_name"] = json!(name);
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
                        if let Some(id) = block["tool_use_id"]
                            .as_str()
                            .or_else(|| block["callId"].as_str())
                        {
                            msg["tool_call_id"] = json!(id);
                        }
                        out.push(msg);
                    }
                    _ => {}
                }
            }
        }
    }
    (out, total_usage)
}

fn load_from_sqlite(db_path: &Path) -> Result<Vec<DiscoveredSession>, String> {
    let connection = Connection::open_with_flags(
        db_path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|error| format!("无法只读打开 Cline 数据库（{}）：{error}", db_path.display()))?;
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
        return Ok(Vec::new());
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

    let has_messages_table = tables.contains("messages");
    let col_or_null = |name: &str| {
        if columns.contains(name) {
            name.to_string()
        } else {
            "null".to_string()
        }
    };
    let sql = format!(
        "select id, {}, {}, {}, {}, {}, {} from sessions",
        col_or_null("title"),
        col_or_null("cwd"),
        col_or_null("model"),
        col_or_null("created_at"),
        col_or_null("updated_at"),
        if columns.contains("messages") {
            "messages"
        } else if columns.contains("data") {
            "data"
        } else {
            "null"
        }
    );

    let mut stmt = connection.prepare(&sql).map_err(error_text)?;
    let mut rows = stmt.query([]).map_err(error_text)?;
    let mut sessions = Vec::new();
    while let Some(row) = rows.next().map_err(error_text)? {
        let id: String = row.get(0).map_err(error_text)?;
        let title: String = row.get::<_, Option<String>>(1).unwrap_or(None).unwrap_or_default();
        let cwd: String = row.get::<_, Option<String>>(2).unwrap_or(None).unwrap_or_default();
        let model: String = row.get::<_, Option<String>>(3).unwrap_or(None).unwrap_or_default();
        let created_val: Value = match row.get_ref(4).ok() {
            Some(rusqlite::types::ValueRef::Integer(n)) => json!(n),
            Some(rusqlite::types::ValueRef::Text(bytes)) => {
                json!(String::from_utf8_lossy(bytes))
            }
            _ => Value::Null,
        };
        let updated_val: Value = match row.get_ref(5).ok() {
            Some(rusqlite::types::ValueRef::Integer(n)) => json!(n),
            Some(rusqlite::types::ValueRef::Text(bytes)) => {
                json!(String::from_utf8_lossy(bytes))
            }
            _ => Value::Null,
        };
        let created_at = normalize_timestamp(&created_val);
        let updated_at = normalize_timestamp(&updated_val);
        let inline_json: Option<String> = row.get(6).unwrap_or(None);

        let mut raw_entries = Vec::new();
        if has_messages_table {
            let mut msg_stmt = connection
                .prepare("select role, content, created_at from messages where session_id = ?1 order by rowid")
                .map_err(error_text)?;
            let mut msg_rows = msg_stmt.query([&id]).map_err(error_text)?;
            while let Some(msg_row) = msg_rows.next().map_err(error_text)? {
                let role: String = msg_row.get::<_, Option<String>>(0).unwrap_or(None).unwrap_or_else(|| "unknown".into());
                let raw_content: String = msg_row.get::<_, Option<String>>(1).unwrap_or(None).unwrap_or_default();
                let content = serde_json::from_str::<Value>(&raw_content)
                    .unwrap_or_else(|_| Value::String(raw_content));
                let ts_val: Value = match msg_row.get_ref(2).ok() {
                    Some(rusqlite::types::ValueRef::Integer(n)) => json!(n),
                    Some(rusqlite::types::ValueRef::Text(bytes)) => {
                        json!(String::from_utf8_lossy(bytes))
                    }
                    _ => Value::Null,
                };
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

        let (messages, usage) = normalize_messages(&raw_entries, &created_at, "cline_db");
        sessions.push(DiscoveredSession {
            id,
            kind: EntryKind::ModernDb,
            path: db_path.to_path_buf(),
            title,
            cwd,
            model,
            created_at,
            updated_at,
            usage,
            messages,
            raw_events: raw_entries,
        });
    }
    Ok(sessions)
}

fn load_modern_file(path: &Path) -> Result<Option<DiscoveredSession>, String> {
    let meta = fs::metadata(path).map_err(error_text)?;
    if meta.len() > MAX_SESSION_FILE_BYTES {
        return Err(format!("Cline 会话文件超过大小上限：{}", path.display()));
    }
    let text = fs::read_to_string(path).map_err(error_text)?;
    if text.trim().is_empty() {
        return Ok(None);
    }
    let fallback_id = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("cline-session")
        .to_string();

    if path.extension().and_then(|e| e.to_str()) == Some("jsonl") {
        let mut raw_entries = Vec::new();
        let mut id = fallback_id;
        let mut title = String::new();
        let mut cwd = String::new();
        let mut model = String::new();
        let mut created_at = String::new();
        let mut updated_at = String::new();
        for line in text.lines() {
            if line.trim().is_empty() {
                continue;
            }
            let Ok(record) = serde_json::from_str::<Value>(line) else {
                continue;
            };
            if let Some(v) = record["sessionId"].as_str().or_else(|| record["session_id"].as_str()) {
                id = v.to_string();
            }
            if title.is_empty()
                && let Some(v) = record["title"].as_str()
            {
                title = v.to_string();
            }
            if cwd.is_empty()
                && let Some(v) = record["cwd"].as_str()
            {
                cwd = v.to_string();
            }
            if model.is_empty()
                && let Some(v) = record["model"].as_str()
            {
                model = v.to_string();
            }
            let ts = normalize_timestamp(&record["timestamp"]);
            if created_at.is_empty() && !ts.is_empty() {
                created_at = ts.clone();
            }
            if !ts.is_empty() {
                updated_at = ts;
            }
            if record.get("role").is_some() {
                raw_entries.push(record);
            }
        }
        let (messages, usage) = normalize_messages(&raw_entries, &created_at, "cline_session");
        return Ok(Some(DiscoveredSession {
            id,
            kind: EntryKind::ModernFile,
            path: path.to_path_buf(),
            title,
            cwd,
            model,
            created_at,
            updated_at,
            usage,
            messages,
            raw_events: raw_entries,
        }));
    }

    let root_val: Value =
        serde_json::from_str(&text).map_err(|error| format!("Cline 会话 JSON 无效：{error}"))?;
    let id = root_val["id"]
        .as_str()
        .or_else(|| root_val["sessionId"].as_str())
        .unwrap_or(&fallback_id)
        .to_string();
    let title = root_val["title"].as_str().unwrap_or_default().to_string();
    let cwd = root_val["cwd"]
        .as_str()
        .or_else(|| root_val["workspace"].as_str())
        .unwrap_or_default()
        .to_string();
    let model = root_val["model"].as_str().unwrap_or_default().to_string();
    let created_at = normalize_timestamp(
        root_val
            .get("createdAt")
            .or_else(|| root_val.get("created_at"))
            .unwrap_or(&Value::Null),
    );
    let updated_at = normalize_timestamp(
        root_val
            .get("updatedAt")
            .or_else(|| root_val.get("updated_at"))
            .unwrap_or(&Value::Null),
    );
    let raw_entries = root_val["messages"]
        .as_array()
        .or_else(|| root_val["history"].as_array())
        .cloned()
        .unwrap_or_default();
    let (messages, mut usage) = normalize_messages(&raw_entries, &created_at, "cline_session");
    add_usage(&mut usage, extract_usage(&root_val));
    Ok(Some(DiscoveredSession {
        id,
        kind: EntryKind::ModernFile,
        path: path.to_path_buf(),
        title,
        cwd,
        model,
        created_at,
        updated_at,
        usage,
        messages,
        raw_events: raw_entries,
    }))
}

fn load_legacy_task(task_dir: &Path, history_path: &Path) -> Result<Option<DiscoveredSession>, String> {
    let meta = fs::metadata(history_path).map_err(error_text)?;
    if meta.len() > MAX_SESSION_FILE_BYTES {
        return Err(format!(
            "Cline 任务历史超过大小上限：{}",
            history_path.display()
        ));
    }
    let text = fs::read_to_string(history_path).map_err(error_text)?;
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
    let mut cwd = String::new();
    let mut model = String::new();
    let mut title = String::new();
    let mut extra_usage = TokenUsage::default();
    let meta_path = task_dir.join("task_metadata.json");
    if safe_existing_file(&meta_path)
        && let Ok(meta_text) = fs::read_to_string(&meta_path)
        && let Ok(meta_val) = serde_json::from_str::<Value>(&meta_text)
    {
        cwd = meta_val["cwd"].as_str().unwrap_or_default().to_string();
        title = meta_val["title"].as_str().unwrap_or_default().to_string();
        model = meta_val["model"]
            .as_str()
            .or_else(|| meta_val["model_usage"][0]["model_id"].as_str())
            .unwrap_or_default()
            .to_string();
        add_usage(&mut extra_usage, extract_usage(&meta_val));
    }

    let created_at = id
        .parse::<i64>()
        .ok()
        .and_then(timestamp_from_millis)
        .unwrap_or_default();
    let (messages, mut usage) = normalize_messages(&raw_entries, &created_at, "cline_legacy_task");
    add_usage(&mut usage, extra_usage);
    Ok(Some(DiscoveredSession {
        id,
        kind: EntryKind::LegacyTask,
        path: history_path.to_path_buf(),
        title,
        cwd,
        model,
        created_at: created_at.clone(),
        updated_at: created_at,
        usage,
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
    fn 适配现代会话库与旧代任务并按优先级去重且隔离凭据() {
        let dir = tempdir().unwrap();
        let root = dir.path().join(".cline");
        fs::create_dir_all(root.join("data/db")).unwrap();
        fs::create_dir_all(root.join("data/sessions")).unwrap();
        fs::create_dir_all(root.join("tasks/ses_dup")).unwrap();
        fs::create_dir_all(root.join("tasks/1787184000000")).unwrap();

        // 放入敏感凭据文件，确保扫描绝不读取或泄漏。
        fs::write(
            root.join("data/settings.json"),
            r#"{"apiKey":"sk-secret-must-not-leak"}"#,
        )
        .unwrap();

        // 1. 现代 sessions.db 含 ses_dup（应覆盖同 ID 的现代文件与旧代任务）
        let db_path = root.join("data/db/sessions.db");
        let conn = Connection::open(&db_path).unwrap();
        conn.execute_batch(
            "create table sessions (id text primary key, title text, cwd text, model text, created_at integer, updated_at integer);
             create table messages (session_id text, role text, content text, created_at integer);",
        )
        .unwrap();
        conn.execute(
            "insert into sessions values ('ses_dup', '现代库会话', '/work/cline', 'anthropic/claude-sonnet-4', 1787184000000, 1787184005000)",
            [],
        )
        .unwrap();
        conn.execute(
            "insert into messages values ('ses_dup', 'user', '来自 sessions.db 的提问', 1787184001000)",
            [],
        )
        .unwrap();
        conn.execute(
            "insert into messages values ('ses_dup', 'assistant', ?1, 1787184002000)",
            [json!([
                {"type":"tool_use","id":"call_1","name":"read_file","input":{"path":"README.md"}},
                {"type":"text","text":"现代库回复"}
            ]).to_string()],
        )
        .unwrap();
        drop(conn);

        // 2. 现代 sessions/ses_file.json + 重名副本 ses_dup.json
        fs::write(
            root.join("data/sessions/ses_dup.json"),
            json!({
                "id": "ses_dup",
                "title": "应被数据库覆盖的重复文件",
                "messages": [{"role":"user","content":"重复副本内容"}]
            })
            .to_string(),
        )
        .unwrap();
        fs::write(
            root.join("data/sessions/ses_file.json"),
            json!({
                "id": "ses_file",
                "title": "现代 JSON 会话",
                "cwd": "/work/file",
                "model": "openai/gpt-5",
                "createdAt": 1787185000000_i64,
                "usage": {"inputTokens": 200, "outputTokens": 80},
                "messages": [
                    {"role":"user","content":"检查 Cline 文件格式"},
                    {"role":"assistant","content":[{"type":"text","text":"已完成分析"}]}
                ]
            })
            .to_string(),
        )
        .unwrap();

        // 3. 旧代 tasks/1787184000000/api_conversation_history.json + 重名任务 tasks/ses_dup
        fs::write(
            root.join("tasks/ses_dup/api_conversation_history.json"),
            json!([{"role":"user","content":"旧代重复副本"}]).to_string(),
        )
        .unwrap();
        fs::write(
            root.join("tasks/1787184000000/api_conversation_history.json"),
            json!([
                {"role":"user","content":[{"type":"text","text":"旧代任务提问"}]},
                {"role":"assistant","content":[{"type":"tool_use","id":"t1","name":"execute_command","input":{"command":"ls"}}]},
                {"role":"user","content":[{"type":"tool_result","tool_use_id":"t1","content":"ok"}]}
            ])
            .to_string(),
        )
        .unwrap();
        fs::write(
            root.join("tasks/1787184000000/task_metadata.json"),
            json!({"cwd":"/work/legacy","title":"旧代任务标题","usage":{"tokensIn":50,"tokensOut":25}}).to_string(),
        )
        .unwrap();

        let source = test_source(root.clone());
        let cache = IndexCache::open_at(&dir.path().join("cache.sqlite"));
        let parsed = parse_source(&source, &cache).unwrap();
        assert!(parsed.errors.is_empty());
        assert_eq!(parsed.sessions.len(), 3, "重复 ID 应去重为 3 条会话");

        // 确认敏感凭据未进入任何搜索文本或摘要。
        for session in &parsed.sessions {
            assert!(!session.search_text.contains("sk-secret-must-not-leak"));
            assert_eq!(session.summary["source_read_only"], true);
            assert_eq!(session.summary["resume_supported"], false);
        }

        let dup = parsed
            .sessions
            .iter()
            .find(|s| s.summary["id"] == "ses_dup")
            .unwrap();
        assert_eq!(dup.summary["title"], "现代库会话");
        assert!(dup.search_text.contains("来自 sessions.db 的提问"));
        assert!(!dup.search_text.contains("重复副本内容"));

        let file_ses = parsed
            .sessions
            .iter()
            .find(|s| s.summary["id"] == "ses_file")
            .unwrap();
        assert_eq!(file_ses.summary["input_tokens"], 200);
        assert_eq!(file_ses.summary["output_tokens"], 80);

        let legacy = parsed
            .sessions
            .iter()
            .find(|s| s.summary["id"] == "1787184000000")
            .unwrap();
        assert_eq!(legacy.summary["title"], "旧代任务标题");
        assert_eq!(legacy.summary["input_tokens"], 50);

        // 详情与完整导出一致。
        let mut exported = Vec::new();
        let detail = visit_detail(&source, &legacy.locator, &mut |m| exported.push(m.clone())).unwrap();
        assert_eq!(
            detail["conversation_messages"].as_array().unwrap().len(),
            exported.len()
        );
        assert_eq!(exported.len(), 3);

        // 增量刷新：缓存命中后修改文件应立即失效。
        assert!(cached_source(&source, &cache).is_some());
        fs::write(
            root.join("data/sessions/ses_new.json"),
            json!({"id":"ses_new","messages":[{"role":"user","content":"新增会话"}]}).to_string(),
        )
        .unwrap();
        assert!(cached_source(&source, &cache).is_none());
        assert_eq!(parse_source(&source, &cache).unwrap().sessions.len(), 4);
    }
}
