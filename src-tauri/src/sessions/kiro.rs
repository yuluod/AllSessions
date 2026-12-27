//! Kiro CLI / IDE 本地会话来源及便携导出只读适配器。
//!
//! 分开处理三类只读数据源，不假设同 schema 或云端记录落地：
//! 1. Kiro CLI 本地 SQLite 数据库（`<KIRO_HOME>/data.sqlite3` / `sessions.db` / `kiro.db`）
//! 2. Kiro CLI V2/V3 导出 JSON（`<root>/exports/*.json` 或 `<root>/*.json`）
//! 3. Kiro CLI / IDE 便携 ZIP 导出（纯内存只读白名单解析，限制体积与条目数，绝不盲解压到磁盘）
//!
//! 仅对已确认的 Kiro CLI 本地数据库会话开放 `--resume-id` 终端恢复；
//! IDE/导出文件一律只读且不开放恢复。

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
use super::{
    DETAIL_EVENT_LIMIT, DETAIL_MESSAGE_LIMIT, HeadTail, ParseState, SEARCH_TEXT_LIMIT, Source,
    append_limited, attach_message_key, error_text, message_value, summary_search_text,
    timestamp_from_millis, truncate_message,
};
use crate::cache::IndexCache;

const MAX_JSON_BYTES: u64 = 16 * 1024 * 1024;
const MAX_ZIP_FILE_BYTES: u64 = 32 * 1024 * 1024;
const MAX_ZIP_ENTRIES: usize = 64;
const MAX_ZIP_ENTRY_BYTES: usize = 8 * 1024 * 1024;
const MAX_ZIP_TOTAL_BYTES: usize = 16 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
enum KiroEntryKind {
    CliLocalDb,
    CliExportJson,
    ZipExport { entry_name: String, is_ide: bool },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct DetailLocator {
    session_id: String,
    kind: KiroEntryKind,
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
    kind: KiroEntryKind,
    path: PathBuf,
    title: String,
    cwd: String,
    created_at: String,
    updated_at: String,
    variant: &'static str,
    messages: Vec<Value>,
    raw_events: Vec<Value>,
}

fn is_symlink(path: &Path) -> bool {
    fs::symlink_metadata(path)
        .map(|meta| meta.file_type().is_symlink())
        .unwrap_or(false)
}

fn validate_within_root(root: &Path, target: &Path) -> Result<PathBuf, String> {
    if is_symlink(root) {
        return Err("Kiro 数据根目录不能是符号链接".to_string());
    }
    let canonical_root = fs::canonicalize(root).map_err(error_text)?;
    let relative = target
        .strip_prefix(root)
        .or_else(|_| target.strip_prefix(&canonical_root))
        .map_err(|_| "Kiro 会话路径超出授权根目录范围".to_string())?;
    let mut current = root.to_path_buf();
    for component in relative.components() {
        match component {
            std::path::Component::Normal(part) => {
                current.push(part);
                if is_symlink(&current) {
                    return Err("Kiro 会话路径不能包含符号链接".to_string());
                }
            }
            std::path::Component::CurDir => {}
            _ => return Err("Kiro 会话路径包含非法组件".to_string()),
        }
    }
    let canonical_target = fs::canonicalize(&current).map_err(error_text)?;
    if !canonical_target.starts_with(&canonical_root) {
        return Err("Kiro 会话路径解析后超出授权根目录范围".to_string());
    }
    Ok(current)
}

fn safe_file(path: &Path) -> bool {
    !is_symlink(path) && path.is_file()
}

fn safe_dir(path: &Path) -> bool {
    !is_symlink(path) && path.is_dir()
}

pub(super) fn matches_path(root: &Path, path: &Path) -> bool {
    if !path.starts_with(root) {
        return false;
    }
    let name = path
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or_default();
    if matches!(
        name,
        "data.sqlite3"
            | "data.sqlite3-wal"
            | "sessions.db"
            | "sessions.db-wal"
            | "kiro.db"
            | "kiro.db-wal"
    ) {
        return true;
    }
    matches!(
        path.extension().and_then(|ext| ext.to_str()),
        Some("json" | "zip" | "sqlite3" | "db")
    )
}

fn candidate_dbs(root: &Path) -> Vec<PathBuf> {
    if safe_file(root) {
        return matches!(
            root.extension().and_then(|e| e.to_str()),
            Some("sqlite3" | "db" | "sqlite")
        )
        .then(|| vec![root.to_path_buf()])
        .unwrap_or_default();
    }
    let mut dbs = Vec::new();
    for rel in [
        PathBuf::from("data.sqlite3"),
        PathBuf::from("sessions.db"),
        PathBuf::from("kiro.db"),
        Path::new("cli").join("data.sqlite3"),
    ] {
        let candidate = root.join(rel);
        if safe_file(&candidate) && !dbs.contains(&candidate) {
            dbs.push(candidate);
        }
    }
    dbs
}

fn candidate_export_files(root: &Path) -> Vec<PathBuf> {
    if safe_file(root) {
        return matches!(
            root.extension().and_then(|e| e.to_str()),
            Some("json" | "zip")
        )
        .then(|| vec![root.to_path_buf()])
        .unwrap_or_default();
    }
    if !safe_dir(root) {
        return Vec::new();
    }
    let mut files = Vec::new();
    for dir in [
        root.join("exports"),
        root.join("chat-exports"),
        root.to_path_buf(),
    ] {
        if !safe_dir(&dir) {
            continue;
        }
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.filter_map(Result::ok) {
            let path = entry.path();
            if safe_file(&path)
                && matches!(
                    path.extension().and_then(|e| e.to_str()),
                    Some("json" | "zip")
                )
                && !files.contains(&path)
            {
                files.push(path);
            }
        }
    }
    files.sort();
    files
}

fn source_stamp(root: &Path) -> Option<String> {
    if !root.exists() || is_symlink(root) {
        return None;
    }
    let mut hasher = Sha256::new();
    hasher.update(b"kiro-ide-export-v2");
    let mut found = false;
    for db in candidate_dbs(root) {
        if let Some(stamp) = sqlite_source_stamp(&db) {
            hasher.update(db.to_string_lossy().as_bytes());
            hasher.update(stamp.as_bytes());
            found = true;
        }
    }
    for file in candidate_export_files(root) {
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

    // 1. Kiro CLI 本地 SQLite 数据库（最高优先级，允许按规则开放 --resume-id；空会话不占位遮蔽导出正文）
    for db in candidate_dbs(&source.root) {
        if validate_within_root(&source.root, &db).is_err() {
            continue;
        }
        match load_cli_sqlite(&db) {
            Ok(items) => {
                for item in items {
                    if !item.messages.is_empty() {
                        by_id.entry(item.id.clone()).or_insert(item);
                    }
                }
            }
            Err(error) => errors.push((db.to_string_lossy().into_owned(), error)),
        }
    }

    // 2. 导出 JSON / ZIP（CLI 导出与 IDE 导出分开标记）
    for file in candidate_export_files(&source.root) {
        if validate_within_root(&source.root, &file).is_err() {
            continue;
        }
        let ext = file
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or_default();
        if ext == "json" {
            match load_export_json(&file) {
                Ok(items) => {
                    for item in items {
                        if !item.messages.is_empty() {
                            by_id.entry(item.id.clone()).or_insert(item);
                        }
                    }
                }
                Err(error) => errors.push((file.to_string_lossy().into_owned(), error)),
            }
        } else if ext == "zip" {
            match load_export_zip(&file) {
                Ok(items) => {
                    for item in items {
                        if !item.messages.is_empty() {
                            by_id.entry(item.id.clone()).or_insert(item);
                        }
                    }
                }
                Err(error) => errors.push((file.to_string_lossy().into_owned(), error)),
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
    let session = match &locator.kind {
        KiroEntryKind::CliLocalDb => load_cli_sqlite(&verified_path)?
            .into_iter()
            .find(|item| item.id == locator.session_id)
            .ok_or_else(|| format!("未在 Kiro 本地数据库找到会话 {}", locator.session_id))?,
        KiroEntryKind::CliExportJson => load_export_json(&verified_path)?
            .into_iter()
            .find(|item| item.id == locator.session_id)
            .ok_or_else(|| format!("未在 Kiro 导出文件找到会话 {}", locator.session_id))?,
        KiroEntryKind::ZipExport { .. } => load_export_zip(&verified_path)?
            .into_iter()
            .find(|item| item.id == locator.session_id)
            .ok_or_else(|| format!("未在 Kiro ZIP 导出中找到会话 {}", locator.session_id))?,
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
    state
}

fn finalize_summary(state: &ParseState, session: &DiscoveredSession, source: &Source) -> Value {
    let mut summary = state.summary(&session.path, source);
    if !session.title.trim().is_empty() {
        summary["title"] = Value::String(session.title.clone());
    }
    summary["source_read_only"] = Value::Bool(true);
    summary["kiro_variant"] = Value::String(session.variant.to_string());
    if matches!(session.kind, KiroEntryKind::CliLocalDb)
        && let Some(command) = crate::resume::kiro_resume_command(&session.path, &session.id)
    {
        summary["resume_supported"] = Value::Bool(true);
        summary["resume_command"] = Value::String(command);
    } else {
        summary["resume_supported"] = Value::Bool(false);
    }
    summary
}

fn build_parsed_session(session: DiscoveredSession, source: &Source) -> ParsedSession {
    let mut state = build_parse_state(&session);
    let mut hasher = Sha256::new();
    hasher.update(session.id.as_bytes());
    hasher.update(session.variant.as_bytes());
    hasher.update(session.title.as_bytes());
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

fn normalize_kiro_messages(entries: &[Value], default_ts: &str, source_type: &str) -> Vec<Value> {
    let mut out = Vec::new();
    for entry in entries {
        let ts = {
            let t = normalize_timestamp(
                entry
                    .get("timestamp")
                    .or_else(|| entry.get("created_at"))
                    .unwrap_or(&Value::Null),
            );
            if t.is_empty() {
                default_ts.to_string()
            } else {
                t
            }
        };

        // 兼容 Kiro CLI V2/V3 的 user/assistant 嵌套对或扁平 role/content 结构
        if let Some(user_obj) = entry.get("user")
            && let Some(text) = extract_text(user_obj)
        {
            out.push(message_value(
                "user",
                &text,
                &ts,
                source_type,
                "text",
                false,
            ));
        }
        if let Some(assistant_obj) = entry.get("assistant") {
            push_assistant_payload(assistant_obj, &ts, source_type, &mut out);
        }
        if entry.get("user").is_some() || entry.get("assistant").is_some() {
            continue;
        }

        let role = entry["role"].as_str().unwrap_or("unknown");
        if let Some(tool_calls) = entry["tool_calls"]
            .as_array()
            .or_else(|| entry["toolUses"].as_array())
        {
            for call in tool_calls {
                let name = call["name"]
                    .as_str()
                    .or_else(|| call["function"]["name"].as_str())
                    .unwrap_or("tool");
                let args = call
                    .get("input")
                    .or_else(|| call.get("arguments"))
                    .or_else(|| call["function"].get("arguments"))
                    .map(|v| {
                        v.as_str()
                            .map(str::to_string)
                            .unwrap_or_else(|| serde_json::to_string_pretty(v).unwrap_or_default())
                    })
                    .unwrap_or_default();
                let mut msg = message_value(
                    "tool",
                    format!("{name}\n{args}").trim(),
                    &ts,
                    source_type,
                    "tool_call",
                    false,
                );
                msg["tool_name"] = json!(name);
                if let Some(id) = call["id"].as_str().or_else(|| call["toolUseId"].as_str()) {
                    msg["tool_call_id"] = json!(id);
                }
                out.push(msg);
            }
        }
        if let Some(text) = extract_text(entry.get("content").unwrap_or(entry)) {
            let subtype = if role == "tool" {
                "tool_result"
            } else {
                "text"
            };
            let mut msg = message_value(role, &text, &ts, source_type, subtype, role == "system");
            if let Some(id) = entry["tool_call_id"]
                .as_str()
                .or_else(|| entry["toolUseId"].as_str())
            {
                msg["tool_call_id"] = json!(id);
            }
            out.push(msg);
        }
    }
    out
}

fn push_assistant_payload(value: &Value, ts: &str, source_type: &str, out: &mut Vec<Value>) {
    if let Some(tool_uses) = value["ToolUse"]["tool_uses"]
        .as_array()
        .or_else(|| value["tool_uses"].as_array())
    {
        for call in tool_uses {
            let name = call["name"].as_str().unwrap_or("tool");
            let args = call
                .get("args")
                .or_else(|| call.get("input"))
                .map(|v| serde_json::to_string_pretty(v).unwrap_or_default())
                .unwrap_or_default();
            let mut msg = message_value(
                "tool",
                format!("{name}\n{args}").trim(),
                ts,
                source_type,
                "tool_call",
                false,
            );
            msg["tool_name"] = json!(name);
            if let Some(id) = call["id"].as_str() {
                msg["tool_call_id"] = json!(id);
            }
            out.push(msg);
        }
    }
    if let Some(text) = extract_text(value) {
        out.push(message_value(
            "assistant",
            &text,
            ts,
            source_type,
            "text",
            false,
        ));
    }
}

fn extract_text(value: &Value) -> Option<String> {
    if let Some(s) = value.as_str() {
        return (!s.trim().is_empty()).then(|| s.to_string());
    }
    if let Some(arr) = value.as_array() {
        let joined = arr
            .iter()
            .filter_map(|item| item["text"].as_str().or_else(|| item.as_str()))
            .collect::<Vec<_>>()
            .join("\n");
        return (!joined.trim().is_empty()).then_some(joined);
    }
    for key in ["content", "text", "Prompt", "Response", "message"] {
        if let Some(nested) = value.get(key)
            && let Some(text) = extract_text(nested)
        {
            return Some(text);
        }
    }
    None
}

fn select_branch_entries(payload: &Value) -> Vec<Value> {
    if let Some(branches) = payload["branches"].as_object() {
        let active = payload["activeBranchId"]
            .as_str()
            .or_else(|| payload["active_branch"].as_str());
        if let Some(branch_id) = active
            && let Some(arr) = branches.get(branch_id).and_then(Value::as_array)
        {
            return arr.clone();
        }
        if let Some(arr) = branches.values().find_map(Value::as_array) {
            return arr.clone();
        }
    }
    payload["history"]
        .as_array()
        .or_else(|| payload["messages"].as_array())
        .or_else(|| payload["conversation"]["history"].as_array())
        .cloned()
        .unwrap_or_default()
}

fn parse_kiro_payload(
    payload: &Value,
    fallback_id: &str,
    path: &Path,
    kind: KiroEntryKind,
    variant: &'static str,
    source_type: &str,
) -> Result<Option<DiscoveredSession>, String> {
    let entries = select_branch_entries(payload);
    if entries.is_empty()
        && payload.get("history").is_none()
        && payload.get("messages").is_none()
        && payload.get("branches").is_none()
        && payload.get("conversation").is_none()
    {
        return Err(format!(
            "无法识别的 Kiro 会话格式（缺少 history/messages/branches 字段）：{}",
            path.display()
        ));
    }
    let id = payload["conversation_id"]
        .as_str()
        .or_else(|| payload["sessionId"].as_str())
        .or_else(|| payload["id"].as_str())
        .unwrap_or(fallback_id)
        .to_string();
    let title = payload["title"]
        .as_str()
        .or_else(|| payload["name"].as_str())
        .unwrap_or_default()
        .to_string();
    let cwd = payload["cwd"]
        .as_str()
        .or_else(|| payload["directory"].as_str())
        .or_else(|| payload["workspace"].as_str())
        .unwrap_or_default()
        .to_string();
    let created_at = normalize_timestamp(
        payload
            .get("created_at")
            .or_else(|| payload.get("createdAt"))
            .unwrap_or(&Value::Null),
    );
    let updated_at = normalize_timestamp(
        payload
            .get("updated_at")
            .or_else(|| payload.get("updatedAt"))
            .unwrap_or(&Value::Null),
    );
    let messages = normalize_kiro_messages(&entries, &created_at, source_type);
    if messages.is_empty() {
        return Ok(None);
    }
    Ok(Some(DiscoveredSession {
        id,
        kind,
        path: path.to_path_buf(),
        title,
        cwd,
        created_at,
        updated_at,
        variant,
        messages,
        raw_events: entries,
    }))
}

fn load_cli_sqlite(db_path: &Path) -> Result<Vec<DiscoveredSession>, String> {
    let connection = Connection::open_with_flags(
        db_path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|error| format!("无法只读打开 Kiro 数据库（{}）：{error}", db_path.display()))?;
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

    let table_name = if tables.contains("conversations_v2") {
        "conversations_v2"
    } else if tables.contains("conversations") {
        "conversations"
    } else if tables.contains("sessions") {
        "sessions"
    } else {
        return Err("Kiro 本地数据库缺少已知会话表（conversations_v2/conversations/sessions），无法识别格式".to_string());
    };

    let columns: BTreeSet<String> = connection
        .prepare(&format!("pragma table_info({table_name})"))
        .map_err(error_text)?
        .query_map([], |row| row.get::<_, String>(1))
        .map_err(error_text)?
        .collect::<Result<_, _>>()
        .map_err(error_text)?;

    let id_col = if columns.contains("conversation_id") {
        "conversation_id"
    } else if columns.contains("key") {
        "key"
    } else if columns.contains("id") {
        "id"
    } else {
        return Err(format!("Kiro 数据库表 {table_name} 缺少会话 ID 列"));
    };
    let value_col = if columns.contains("value") {
        "value"
    } else if columns.contains("data") {
        "data"
    } else {
        return Err(format!(
            "Kiro 数据库表 {table_name} 缺少会话内容列（value/data）"
        ));
    };

    let mut stmt = connection
        .prepare(&format!("select {id_col}, {value_col} from {table_name}"))
        .map_err(error_text)?;
    let mut rows = stmt.query([]).map_err(error_text)?;
    let mut sessions = Vec::new();
    while let Some(row) = rows.next().map_err(error_text)? {
        let key: String = row.get(0).map_err(error_text)?;
        let raw: String = row.get(1).map_err(error_text)?;
        let payload: Value = serde_json::from_str(&raw)
            .map_err(|error| format!("Kiro 会话 {key} 的 JSON 内容无效：{error}"))?;
        if let Some(session) = parse_kiro_payload(
            &payload,
            &key,
            db_path,
            KiroEntryKind::CliLocalDb,
            "cli_local",
            "kiro_cli_db",
        )? {
            sessions.push(session);
        }
    }
    Ok(sessions)
}

fn load_export_json(path: &Path) -> Result<Vec<DiscoveredSession>, String> {
    let meta = fs::metadata(path).map_err(error_text)?;
    if meta.len() > MAX_JSON_BYTES {
        return Err(format!("Kiro 导出 JSON 超过大小上限：{}", path.display()));
    }
    let text = fs::read_to_string(path).map_err(error_text)?;
    if text.trim().is_empty() {
        return Ok(Vec::new());
    }
    let payload: Value =
        serde_json::from_str(&text).map_err(|error| format!("Kiro 导出 JSON 无效：{error}"))?;
    let fallback_id = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("kiro-export");
    let is_ide =
        payload["client"].as_str() == Some("ide") || payload["source"].as_str() == Some("kiro-ide");
    let variant = if is_ide { "ide_export" } else { "cli_export" };
    let source_type = if is_ide {
        "kiro_ide_export"
    } else {
        "kiro_cli_export"
    };
    Ok(parse_kiro_payload(
        &payload,
        fallback_id,
        path,
        KiroEntryKind::CliExportJson,
        variant,
        source_type,
    )?
    .into_iter()
    .collect())
}

/// 纯内存只读 ZIP 白名单读取：不向磁盘解压，校验条目数、体积上限与路径安全。
fn read_safe_zip_json_entries(path: &Path) -> Result<Vec<(String, Vec<u8>)>, String> {
    let meta = fs::metadata(path).map_err(error_text)?;
    if meta.len() > MAX_ZIP_FILE_BYTES {
        return Err(format!(
            "Kiro ZIP 导出超过体积上限（32 MiB）：{}",
            path.display()
        ));
    }
    let data = fs::read(path).map_err(error_text)?;
    if data.len() < 22 {
        return Err(format!("Kiro ZIP 文件格式无效：{}", path.display()));
    }

    // 在尾部 64 KiB 内查找 EOCD (0x06054b50)
    let search_start = data.len().saturating_sub(65_557);
    let eocd_pos = (search_start..=data.len() - 22)
        .rev()
        .find(|&i| &data[i..i + 4] == b"PK\x05\x06")
        .ok_or_else(|| format!("Kiro ZIP 缺少中央目录结束标记：{}", path.display()))?;

    let entry_count = u16::from_le_bytes([data[eocd_pos + 10], data[eocd_pos + 11]]) as usize;
    let cd_size = u32::from_le_bytes([
        data[eocd_pos + 12],
        data[eocd_pos + 13],
        data[eocd_pos + 14],
        data[eocd_pos + 15],
    ]) as usize;
    let cd_offset = u32::from_le_bytes([
        data[eocd_pos + 16],
        data[eocd_pos + 17],
        data[eocd_pos + 18],
        data[eocd_pos + 19],
    ]) as usize;

    if entry_count > MAX_ZIP_ENTRIES {
        return Err(format!(
            "Kiro ZIP 条目数（{entry_count}）超过安全上限（{MAX_ZIP_ENTRIES}）"
        ));
    }
    if cd_offset.saturating_add(cd_size) > data.len() {
        return Err("Kiro ZIP 中央目录越界".to_string());
    }

    let mut results = Vec::new();
    let mut total_bytes = 0usize;
    let mut cursor = cd_offset;
    for _ in 0..entry_count {
        if cursor + 46 > data.len() || &data[cursor..cursor + 4] != b"PK\x01\x02" {
            return Err("Kiro ZIP 中央目录条目损坏".to_string());
        }
        let method = u16::from_le_bytes([data[cursor + 10], data[cursor + 11]]);
        let comp_size = u32::from_le_bytes([
            data[cursor + 20],
            data[cursor + 21],
            data[cursor + 22],
            data[cursor + 23],
        ]) as usize;
        let uncomp_size = u32::from_le_bytes([
            data[cursor + 24],
            data[cursor + 25],
            data[cursor + 26],
            data[cursor + 27],
        ]) as usize;
        let name_len = u16::from_le_bytes([data[cursor + 28], data[cursor + 29]]) as usize;
        let extra_len = u16::from_le_bytes([data[cursor + 30], data[cursor + 31]]) as usize;
        let comment_len = u16::from_le_bytes([data[cursor + 32], data[cursor + 33]]) as usize;
        let local_offset = u32::from_le_bytes([
            data[cursor + 42],
            data[cursor + 43],
            data[cursor + 44],
            data[cursor + 45],
        ]) as usize;

        let name_end = cursor + 46 + name_len;
        if name_end > data.len() {
            return Err("Kiro ZIP 文件名越界".to_string());
        }
        let name = String::from_utf8_lossy(&data[cursor + 46..name_end]).into_owned();
        cursor = name_end + extra_len + comment_len;

        // 安全校验：拒绝路径穿越与绝对路径
        if name.starts_with('/')
            || name.starts_with('\\')
            || name.contains("..")
            || name.contains('\\')
        {
            return Err(format!("Kiro ZIP 包含不安全路径条目：{name}"));
        }
        // JSON 兼容已有导出；JSONL 只允许官方 IDE 主会话文件。
        if name.ends_with('/')
            || (!name.ends_with(".json") && ide_session_dir(&name, "messages.jsonl").is_none())
        {
            continue;
        }
        if uncomp_size > MAX_ZIP_ENTRY_BYTES {
            return Err(format!("Kiro ZIP 条目 {name} 超过单条目体积上限"));
        }
        total_bytes = total_bytes.saturating_add(uncomp_size);
        if total_bytes > MAX_ZIP_TOTAL_BYTES {
            return Err("Kiro ZIP 总解压体积超过安全上限".to_string());
        }
        if local_offset + 30 > data.len() || &data[local_offset..local_offset + 4] != b"PK\x03\x04"
        {
            return Err(format!("Kiro ZIP 本地文件头损坏：{name}"));
        }
        let local_name_len =
            u16::from_le_bytes([data[local_offset + 26], data[local_offset + 27]]) as usize;
        let local_extra_len =
            u16::from_le_bytes([data[local_offset + 28], data[local_offset + 29]]) as usize;
        let payload_start = local_offset + 30 + local_name_len + local_extra_len;
        let payload_end = payload_start.saturating_add(comp_size);
        if payload_end > data.len() {
            return Err(format!("Kiro ZIP 数据段越界：{name}"));
        }
        if method == 0 && comp_size != uncomp_size {
            return Err(format!("Kiro ZIP Stored 条目体积不一致：{name}"));
        }
        if method != 0 {
            return Err(format!(
                "Kiro ZIP 条目 {name} 使用了压缩方法 {method}，当前只读解析仅支持未压缩（Stored）条目"
            ));
        }
        results.push((name, data[payload_start..payload_end].to_vec()));
    }
    Ok(results)
}

// 官方 IDE 导出只接受同一会话目录中的 session.json / messages.jsonl。
fn ide_session_dir<'a>(name: &'a str, file_name: &str) -> Option<&'a str> {
    let (dir, file) = name.split_once('/')?;
    (!dir.is_empty() && dir != "." && !dir.contains(':') && file == file_name).then_some(dir)
}

fn load_export_zip(path: &Path) -> Result<Vec<DiscoveredSession>, String> {
    let entries = read_safe_zip_json_entries(path)?;
    let mut files = BTreeMap::new();
    for (name, bytes) in entries {
        if files.insert(name.clone(), bytes).is_some() {
            return Err(format!("Kiro ZIP 包含重复条目：{name}"));
        }
    }
    let entries = files;
    if entries.is_empty() {
        return Err(format!(
            "Kiro ZIP 中未包含受支持的 JSON 会话条目：{}",
            path.display()
        ));
    }
    let mut sessions = Vec::new();
    let paired_dirs: BTreeSet<String> = entries
        .keys()
        .filter_map(|name| ide_session_dir(name, "messages.jsonl").map(str::to_owned))
        .collect();
    for dir in &paired_dirs {
        let metadata_name = format!("{dir}/session.json");
        if !entries.contains_key(&metadata_name) {
            return Err(format!("Kiro IDE ZIP 缺少配对元数据：{metadata_name}"));
        }
    }
    for (entry_name, bytes) in &entries {
        if ide_session_dir(entry_name, "messages.jsonl").is_some() {
            continue;
        }
        let mut payload: Value = serde_json::from_slice(bytes)
            .map_err(|error| format!("Kiro ZIP 条目 {entry_name} 不是有效 JSON：{error}"))?;
        if let Some(dir) = ide_session_dir(entry_name, "session.json")
            && paired_dirs.contains(dir)
        {
            let message_name = format!("{dir}/messages.jsonl");
            let text = std::str::from_utf8(&entries[&message_name])
                .map_err(|error| format!("Kiro IDE ZIP 条目 {message_name} 不是 UTF-8：{error}"))?;
            let mut records = Vec::new();
            for (index, line) in text.lines().enumerate() {
                if line.trim().is_empty() {
                    continue;
                }
                let record: Value = serde_json::from_str(line).map_err(|error| {
                    format!(
                        "Kiro IDE ZIP 条目 {message_name} 第 {} 行无效：{error}",
                        index + 1
                    )
                })?;
                if !record.is_object() {
                    return Err(format!(
                        "Kiro IDE ZIP 条目 {message_name} 第 {} 行不是消息对象",
                        index + 1
                    ));
                }
                records.push(record);
            }
            let metadata = payload
                .as_object_mut()
                .ok_or_else(|| format!("Kiro IDE ZIP 条目 {entry_name} 不是元数据对象"))?;
            // 正文以同目录 JSONL 为准，不把元数据中的历史或分支当成正文。
            for key in ["history", "branches", "conversation"] {
                metadata.remove(key);
            }
            metadata.insert("messages".to_string(), Value::Array(records));
            if let Some(session) = parse_kiro_payload(
                &payload,
                dir,
                path,
                KiroEntryKind::ZipExport {
                    entry_name: entry_name.clone(),
                    is_ide: true,
                },
                "ide_zip",
                "kiro_ide_zip",
            )? {
                sessions.push(session);
            }
            continue;
        }
        let is_ide = payload["client"].as_str() == Some("ide")
            || payload["source"].as_str() == Some("kiro-ide")
            || entry_name.contains("ide");
        let variant = if is_ide { "ide_zip" } else { "cli_zip" };
        let source_type = if is_ide {
            "kiro_ide_zip"
        } else {
            "kiro_cli_zip"
        };
        let fallback_id = Path::new(entry_name)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("kiro-zip");
        if let Some(session) = parse_kiro_payload(
            &payload,
            fallback_id,
            path,
            KiroEntryKind::ZipExport {
                entry_name: entry_name.clone(),
                is_ide,
            },
            variant,
            source_type,
        )? {
            sessions.push(session);
        }
    }
    Ok(sessions)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sessions::SourceFormat;
    use tempfile::tempdir;

    fn test_source(root: PathBuf) -> Source {
        Source {
            kind: "kiro",
            display_name: "Kiro",
            root,
            format: SourceFormat::Kilo, // 仅占位，下面会覆盖为 SourceFormat::Kiro
            archived: false,
        }
    }

    fn build_stored_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut central = Vec::new();
        for (name, body) in entries {
            let offset = out.len() as u32;
            let name_bytes = name.as_bytes();
            let size = body.len() as u32;
            // Local file header
            out.extend_from_slice(b"PK\x03\x04");
            out.extend_from_slice(&20u16.to_le_bytes()); // version
            out.extend_from_slice(&0u16.to_le_bytes()); // flags
            out.extend_from_slice(&0u16.to_le_bytes()); // method=0 (stored)
            out.extend_from_slice(&0u16.to_le_bytes()); // mod time
            out.extend_from_slice(&0u16.to_le_bytes()); // mod date
            out.extend_from_slice(&0u32.to_le_bytes()); // crc
            out.extend_from_slice(&size.to_le_bytes());
            out.extend_from_slice(&size.to_le_bytes());
            out.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(name_bytes);
            out.extend_from_slice(body);

            // Central directory header
            central.extend_from_slice(b"PK\x01\x02");
            central.extend_from_slice(&20u16.to_le_bytes());
            central.extend_from_slice(&20u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u32.to_le_bytes());
            central.extend_from_slice(&size.to_le_bytes());
            central.extend_from_slice(&size.to_le_bytes());
            central.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u32.to_le_bytes());
            central.extend_from_slice(&offset.to_le_bytes());
            central.extend_from_slice(name_bytes);
        }
        let cd_offset = out.len() as u32;
        let cd_size = central.len() as u32;
        out.extend_from_slice(&central);
        // EOCD
        out.extend_from_slice(b"PK\x05\x06");
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        out.extend_from_slice(&cd_size.to_le_bytes());
        out.extend_from_slice(&cd_offset.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out
    }

    #[test]
    fn 区分_cli_本地库与_ide_zip_导出并验证去重分支空会话与未知格式诊断() {
        let dir = tempdir().unwrap();
        let root = dir.path().join(".kiro");
        fs::create_dir_all(root.join("exports")).unwrap();

        // 1. CLI 本地 SQLite：含有效分支会话 + 空会话
        let db = root.join("data.sqlite3");
        let conn = Connection::open(&db).unwrap();
        conn.execute(
            "create table conversations_v2 (conversation_id text primary key, value text)",
            [],
        )
        .unwrap();
        conn.execute(
            "insert into conversations_v2 values ('cli-1', ?1)",
            [json!({
                "conversation_id": "cli-1",
                "title": "Kiro CLI 本地会话",
                "cwd": "/work/kiro",
                "activeBranchId": "b2",
                "branches": {
                    "b1": [{"role":"user","content":"旧分支内容"}],
                    "b2": [
                        {"role":"user","content":"检查 Kiro CLI 分支"},
                        {"role":"assistant","content":"准备调用工具","tool_calls":[{"id":"c1","name":"fs_read","arguments":{"path":"Cargo.toml"}}]},
                        {"role":"tool","tool_call_id":"c1","content":"package name"}
                    ]
                }
            }).to_string()],
        )
        .unwrap();
        conn.execute(
            "insert into conversations_v2 values ('empty-1', ?1)",
            [json!({"conversation_id":"empty-1","history":[]}).to_string()],
        )
        .unwrap();
        drop(conn);

        // 2. 重名导出 JSON（应被本地库去重覆盖）+ 未知格式 JSON（应产生诊断错误）
        fs::write(
            root.join("exports/cli-1.json"),
            json!({"conversation_id":"cli-1","history":[{"role":"user","content":"导出重复副本"}]})
                .to_string(),
        )
        .unwrap();
        fs::write(root.join("exports/unknown.json"), r#"{"foo":"bar"}"#).unwrap();

        // 3. Kiro IDE 便携 ZIP 导出（Stored）
        let ide_json = json!({
            "id": "ide-chat-1",
            "client": "ide",
            "title": "Kiro IDE 便携导出",
            "messages": [
                {"role":"user","content":"IDE 导出问题"},
                {"role":"assistant","content":"IDE 导出回复"}
            ]
        })
        .to_string();
        let zip_bytes = build_stored_zip(&[
            ("ide-chat-1.json", ide_json.as_bytes()),
            ("README.txt", b"ignored non-json"),
        ]);
        fs::write(root.join("exports/ide-export.zip"), zip_bytes).unwrap();

        let mut source = test_source(root.clone());
        source.format = SourceFormat::Kiro;
        let parsed = parse_source(&source, &IndexCache::disabled()).unwrap();

        // 未知格式 JSON 产生清晰诊断错误；空会话过滤；重名去重后剩 2 条。
        assert_eq!(parsed.errors.len(), 1);
        assert!(parsed.errors[0].1.contains("无法识别的 Kiro 会话格式"));
        assert_eq!(parsed.sessions.len(), 2);

        let cli = parsed
            .sessions
            .iter()
            .find(|s| s.summary["id"] == "cli-1")
            .unwrap();
        assert_eq!(cli.summary["kiro_variant"], "cli_local");
        assert!(cli.search_text.contains("检查 Kiro CLI 分支"));
        assert!(!cli.search_text.contains("旧分支内容"));
        assert!(!cli.search_text.contains("导出重复副本"));
        assert_eq!(cli.summary["resume_supported"], cfg!(unix));

        let ide = parsed
            .sessions
            .iter()
            .find(|s| s.summary["id"] == "ide-chat-1")
            .unwrap();
        assert_eq!(ide.summary["kiro_variant"], "ide_zip");
        assert_eq!(ide.summary["resume_supported"], false);

        // 详情与导出一致
        let mut exported = Vec::new();
        let detail =
            visit_detail(&source, &cli.locator, &mut |m| exported.push(m.clone())).unwrap();
        assert_eq!(
            detail["conversation_messages"].as_array().unwrap().len(),
            exported.len()
        );
        assert_eq!(exported.len(), 4);
    }

    #[test]
    fn ide_zip配对主会话元数据与逐行正文() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("ide.zip");
        let bytes = build_stored_zip(&[
            ("chat-a/messages.jsonl", b"{\"role\":\"user\",\"content\":\"first question\"}\n{\"role\":\"assistant\",\"content\":\"first answer\"}\n"),
            ("chat-b/session.json", b"{\"title\":\"second chat\"}"),
            ("chat-a/session.json", b"{\"title\":\"first chat\"}"),
            ("chat-b/messages.jsonl", b"{\"role\":\"user\",\"content\":\"second question\"}\n"),
            ("chat-a/sub-executions/sub.jsonl", b"{\"role\":\"assistant\",\"content\":\"separate execution\"}\n"),
            ("legacy.json", b"{\"id\":\"legacy\",\"messages\":[{\"role\":\"user\",\"content\":\"legacy question\"}]}"),
        ]);
        fs::write(&path, bytes).unwrap();
        let mut source = test_source(dir.path().to_path_buf());
        source.format = SourceFormat::Kiro;
        let parsed = parse_source(&source, &IndexCache::disabled()).unwrap();
        assert!(parsed.errors.is_empty());
        assert_eq!(parsed.sessions.len(), 3);
        let first = parsed
            .sessions
            .iter()
            .find(|s| s.summary["id"] == "chat-a")
            .unwrap();
        assert_eq!(first.summary["kiro_variant"], "ide_zip");
        assert_eq!(first.summary["resume_supported"], false);
        assert!(first.search_text.contains("first answer"));
        assert!(!first.search_text.contains("second question"));
        assert!(!first.search_text.contains("separate execution"));
        let second = parsed
            .sessions
            .iter()
            .find(|s| s.summary["id"] == "chat-b")
            .unwrap();
        assert!(second.search_text.contains("second question"));
        let mut exported = Vec::new();
        let detail =
            visit_detail(&source, &first.locator, &mut |m| exported.push(m.clone())).unwrap();
        assert_eq!(detail["conversation_messages"].as_array().unwrap().len(), 2);
        assert_eq!(exported[1]["text"], "first answer");
    }

    #[test]
    fn ide_zip拒绝无配对元数据及重复条目() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("ide.zip");
        fs::write(&path, build_stored_zip(&[("chat/messages.jsonl", b"{}")])).unwrap();
        assert!(
            load_export_zip(&path)
                .err()
                .unwrap()
                .contains("缺少配对元数据")
        );
        fs::write(
            &path,
            build_stored_zip(&[
                ("chat/session.json", b"{}"),
                ("chat/messages.jsonl", b"{}"),
                ("chat/messages.jsonl", b"{}"),
            ]),
        )
        .unwrap();
        assert!(load_export_zip(&path).err().unwrap().contains("重复条目"));
    }

    #[test]
    fn ide_zip限制逐行正文体积() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("ide.zip");
        let oversized = vec![b'x'; MAX_ZIP_ENTRY_BYTES + 1];
        fs::write(
            &path,
            build_stored_zip(&[
                ("chat/session.json", b"{}"),
                ("chat/messages.jsonl", &oversized),
            ]),
        )
        .unwrap();
        assert!(load_export_zip(&path).err().unwrap().contains("体积上限"));
    }

    #[test]
    fn zip_白名单拦截路径穿越() {
        let dir = tempdir().unwrap();
        let bad_zip = dir.path().join("evil.zip");
        fs::write(&bad_zip, build_stored_zip(&[("../escape.json", b"{}")])).unwrap();
        let err = load_export_zip(&bad_zip).err().expect("路径穿越必须被拒绝");
        assert!(err.contains("不安全路径"));
    }
}
