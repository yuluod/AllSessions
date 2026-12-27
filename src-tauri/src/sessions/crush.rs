//! Crush (Charmbracelet) SQLite 本地会话适配器。
//!
//! 仅限只读打开 SQLite（含 WAL 边车指纹），支持：
//! - 显式数据库路径（`<project>/.crush/crush.db` 或 `<data-dir>/crush.db`）
//! - 项目目录或显式数据根目录（检查 `<root>/crush.db` 与 `<root>/.crush/crush.db`）
//!
//! 绝不执行 `crushrc` 或任何配置脚本，绝不读取 API 密钥文件，不跟随符号链接。
//! 首版只读，待确认 `--session` 与同项目/数据根映射后再开放终端恢复。

use std::{
    collections::BTreeSet,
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

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct DetailLocator {
    session_id: String,
    database_path: PathBuf,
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

struct CrushSessionRow {
    id: String,
    parent_session_id: Option<String>,
    title: String,
    prompt_tokens: u64,
    completion_tokens: u64,
    created_at: String,
    updated_at: String,
}

fn is_symlink(path: &Path) -> bool {
    fs::symlink_metadata(path)
        .map(|meta| meta.file_type().is_symlink())
        .unwrap_or(false)
}

pub(super) fn database_path(root: &Path) -> PathBuf {
    if root.is_file()
        || root
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| matches!(ext, "db" | "sqlite" | "sqlite3"))
    {
        return root.to_path_buf();
    }
    let direct = root.join("crush.db");
    if direct.is_file() {
        return direct;
    }
    let nested = root.join(".crush").join("crush.db");
    if nested.is_file() {
        return nested;
    }
    direct
}

fn open_readonly(path: &Path) -> Result<Connection, String> {
    if is_symlink(path) {
        return Err(format!("Crush 数据库不能是符号链接：{}", path.display()));
    }
    let connection = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|error| format!("无法只读打开 Crush 数据库（{}）：{error}", path.display()))?;
    connection
        .busy_timeout(Duration::from_secs(2))
        .map_err(error_text)?;
    Ok(connection)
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

fn read_value_ref(value: rusqlite::types::ValueRef<'_>) -> Value {
    match value {
        rusqlite::types::ValueRef::Integer(n) => json!(n),
        rusqlite::types::ValueRef::Real(f) => json!(f),
        rusqlite::types::ValueRef::Text(bytes) => json!(String::from_utf8_lossy(bytes)),
        _ => Value::Null,
    }
}

fn verify_schema(connection: &Connection) -> Result<bool, String> {
    let tables: BTreeSet<String> = connection
        .prepare("select name from sqlite_master where type = 'table'")
        .map_err(error_text)?
        .query_map([], |row| row.get::<_, String>(0))
        .map_err(error_text)?
        .collect::<Result<_, _>>()
        .map_err(error_text)?;
    if tables.is_empty() {
        return Ok(false);
    }
    if !tables.contains("sessions") || !tables.contains("messages") {
        return Err("Crush 数据库缺少 sessions 或 messages 表，无法识别格式".to_string());
    }
    Ok(true)
}

fn load_sessions(connection: &Connection) -> Result<Vec<CrushSessionRow>, String> {
    let columns: BTreeSet<String> = connection
        .prepare("pragma table_info(sessions)")
        .map_err(error_text)?
        .query_map([], |row| row.get::<_, String>(1))
        .map_err(error_text)?
        .collect::<Result<_, _>>()
        .map_err(error_text)?;

    let col =
        |name: &'static str| -> &'static str { if columns.contains(name) { name } else { "null" } };
    let sql = format!(
        "select id, {}, {}, {}, {}, {}, {} from sessions order by {} desc, id",
        col("parent_session_id"),
        col("title"),
        col("prompt_tokens"),
        col("completion_tokens"),
        col("created_at"),
        col("updated_at"),
        if columns.contains("updated_at") {
            "updated_at"
        } else {
            "rowid"
        }
    );
    let mut stmt = connection.prepare(&sql).map_err(error_text)?;
    let mut rows = stmt.query([]).map_err(error_text)?;
    let mut out = Vec::new();
    while let Some(row) = rows.next().map_err(error_text)? {
        let id: String = row.get(0).map_err(error_text)?;
        let parent_session_id = row
            .get::<_, Option<String>>(1)
            .unwrap_or(None)
            .filter(|v| !v.trim().is_empty());
        let title = row
            .get::<_, Option<String>>(2)
            .unwrap_or(None)
            .unwrap_or_default();
        let prompt_tokens = row
            .get::<_, Option<i64>>(3)
            .unwrap_or(None)
            .unwrap_or(0)
            .max(0) as u64;
        let completion_tokens = row
            .get::<_, Option<i64>>(4)
            .unwrap_or(None)
            .unwrap_or(0)
            .max(0) as u64;
        let created_at = row
            .get_ref(5)
            .ok()
            .map(read_value_ref)
            .map(|v| normalize_timestamp(&v))
            .unwrap_or_default();
        let updated_at = row
            .get_ref(6)
            .ok()
            .map(read_value_ref)
            .map(|v| normalize_timestamp(&v))
            .unwrap_or_default();
        out.push(CrushSessionRow {
            id,
            parent_session_id,
            title,
            prompt_tokens,
            completion_tokens,
            created_at,
            updated_at,
        });
    }
    Ok(out)
}

fn load_session_messages(
    connection: &Connection,
    session_id: &str,
    default_ts: &str,
) -> Result<(Vec<Value>, Vec<Value>, String, String), String> {
    let columns: BTreeSet<String> = connection
        .prepare("pragma table_info(messages)")
        .map_err(error_text)?
        .query_map([], |row| row.get::<_, String>(1))
        .map_err(error_text)?
        .collect::<Result<_, _>>()
        .map_err(error_text)?;

    let col =
        |name: &'static str| -> &'static str { if columns.contains(name) { name } else { "null" } };
    let sql = format!(
        "select id, role, {}, {}, {}, {} from messages where session_id = ?1 order by {}, rowid",
        col("parts"),
        col("model"),
        col("provider"),
        col("created_at"),
        if columns.contains("created_at") {
            "created_at"
        } else {
            "rowid"
        }
    );
    let mut stmt = connection.prepare(&sql).map_err(error_text)?;
    let mut rows = stmt.query([session_id]).map_err(error_text)?;
    let mut normalized = Vec::new();
    let mut raw_events = Vec::new();
    let mut model = String::new();
    let mut provider = String::new();

    while let Some(row) = rows.next().map_err(error_text)? {
        crate::request_control::check()?;
        let msg_id: String = row.get(0).map_err(error_text)?;
        let role: String = row
            .get::<_, Option<String>>(1)
            .unwrap_or(None)
            .unwrap_or_else(|| "unknown".into());
        let parts_text: String = row
            .get::<_, Option<String>>(2)
            .unwrap_or(None)
            .unwrap_or_default();
        if let Some(m) = row.get::<_, Option<String>>(3).unwrap_or(None)
            && !m.trim().is_empty()
        {
            model = m;
        }
        if let Some(p) = row.get::<_, Option<String>>(4).unwrap_or(None)
            && !p.trim().is_empty()
        {
            provider = p;
        }
        let ts = row
            .get_ref(5)
            .ok()
            .map(read_value_ref)
            .map(|v| normalize_timestamp(&v))
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| default_ts.to_string());

        let parts_value: Value = serde_json::from_str(&parts_text)
            .unwrap_or_else(|_| json!([{ "type": "text", "data": { "text": parts_text } }]));
        raw_events.push(json!({
            "id": msg_id,
            "role": role,
            "timestamp": ts,
            "parts": parts_value,
        }));

        for part in parts_value.as_array().into_iter().flatten() {
            let part_type = part["type"].as_str().unwrap_or("text");
            let data = part.get("data").unwrap_or(part);
            match part_type {
                "text" => {
                    let text = data["text"]
                        .as_str()
                        .or_else(|| part["text"].as_str())
                        .unwrap_or_default();
                    if !text.trim().is_empty() {
                        normalized.push(message_value(
                            &role,
                            text,
                            &ts,
                            "crush_part",
                            "text",
                            role == "system",
                        ));
                    }
                }
                "reasoning" | "thinking" => {
                    let text = data["thinking"]
                        .as_str()
                        .or_else(|| data["text"].as_str())
                        .unwrap_or_default();
                    if !text.trim().is_empty() {
                        normalized.push(message_value(
                            "assistant",
                            text,
                            &ts,
                            "crush_part",
                            "thinking",
                            true,
                        ));
                    }
                }
                "tool_call" | "tool-call" => {
                    let name = data["name"].as_str().unwrap_or("tool");
                    let input = data["input"]
                        .as_str()
                        .map(str::to_string)
                        .unwrap_or_else(|| {
                            serde_json::to_string_pretty(&data["input"]).unwrap_or_default()
                        });
                    let finished = data["finished"].as_bool();
                    let status = if finished == Some(false) {
                        "running"
                    } else {
                        "completed"
                    };
                    let mut msg = message_value(
                        "tool",
                        format!("{name}\n{input}").trim(),
                        &ts,
                        "crush_part",
                        "tool_call",
                        false,
                    );
                    msg["tool_name"] = json!(name);
                    msg["tool_status"] = json!(status);
                    if let Some(id) = data["id"].as_str() {
                        msg["tool_call_id"] = json!(id);
                    }
                    normalized.push(msg);
                }
                "tool_result" | "tool-result" => {
                    let content = data["content"]
                        .as_str()
                        .or_else(|| data["output"].as_str())
                        .unwrap_or_default();
                    let is_error = data["is_error"].as_bool() == Some(true);
                    let mut msg =
                        message_value("tool", content, &ts, "crush_part", "tool_result", false);
                    if let Some(name) = data["name"].as_str() {
                        msg["tool_name"] = json!(name);
                    }
                    if let Some(id) = data["tool_call_id"].as_str() {
                        msg["tool_call_id"] = json!(id);
                    }
                    if is_error {
                        msg["is_error"] = json!(true);
                    }
                    normalized.push(msg);
                }
                "finish" => {
                    if let Some(reason) = data["reason"].as_str()
                        && reason == "error"
                    {
                        let detail = data["message"].as_str().unwrap_or("aborted");
                        normalized.push(message_value(
                            "system",
                            &format!("[Crush finish: {detail}]"),
                            &ts,
                            "crush_part",
                            "finish",
                            true,
                        ));
                    }
                }
                _ => {}
            }
        }
    }

    Ok((normalized, raw_events, model, provider))
}

fn infer_project_cwd(db_path: &Path) -> String {
    let Some(parent) = db_path.parent() else {
        return String::new();
    };
    if parent.file_name().and_then(|n| n.to_str()) == Some(".crush")
        && let Some(project_dir) = parent.parent()
    {
        return project_dir.to_string_lossy().into_owned();
    }
    String::new()
}

pub(super) fn cached_source(source: &Source, cache: &IndexCache) -> Option<Vec<ParsedSession>> {
    let stamp = sqlite_source_stamp(&source.root)?;
    let payload = cache.get_source(source.kind, &source.root, &stamp)?;
    serde_json::from_value(payload).ok()
}

pub(super) fn parse_source(source: &Source, cache: &IndexCache) -> Result<ParsedSource, String> {
    if !source.root.exists() {
        return Ok(ParsedSource::default());
    }
    let stamp = sqlite_source_stamp(&source.root);
    if let Some(stamp) = &stamp
        && let Some(payload) = cache.get_source(source.kind, &source.root, stamp)
        && let Ok(sessions) = serde_json::from_value::<Vec<ParsedSession>>(payload)
    {
        return Ok(ParsedSource {
            sessions,
            errors: Vec::new(),
        });
    }

    let connection = open_readonly(&source.root)?;
    let connection = connection.unchecked_transaction().map_err(error_text)?;
    if !verify_schema(&connection)? {
        return Ok(ParsedSource::default());
    }

    let cwd = infer_project_cwd(&source.root);
    let mut sessions = Vec::new();
    for row in load_sessions(&connection)? {
        let (messages, _, model, provider) =
            load_session_messages(&connection, &row.id, &row.created_at)?;
        if messages.is_empty() {
            continue;
        }
        let mut state = ParseState::new(&source.root);
        state.id = row.id.clone();
        state.cwd = cwd.clone();
        state.custom_title = row.title.clone();
        state.timestamp = row.created_at.clone();
        state.last_timestamp = if row.updated_at.is_empty() {
            row.created_at.clone()
        } else {
            row.updated_at.clone()
        };
        if !provider.is_empty() {
            state.provider = provider;
        }
        if let Some(parent) = row.parent_session_id {
            state.parent_session_id = parent;
            state.hidden = true;
            state.hidden_reason = "subagent".into();
        }
        let usage = TokenUsage {
            input: row.prompt_tokens,
            output: row.completion_tokens,
            cache_read: 0,
            cache_write: 0,
        };
        if usage.sum() > 0 {
            state.record_usage(&state.last_timestamp.clone(), usage, &model);
        }

        let mut hasher = Sha256::new();
        hasher.update(row.id.as_bytes());
        hasher.update(row.updated_at.as_bytes());
        for message in &messages {
            state.accept_message(message.clone());
            hasher.update(message.to_string().as_bytes());
        }

        let mut summary = state.summary(&source.root, source);
        if !row.title.trim().is_empty() {
            summary["title"] = Value::String(row.title);
        }
        if !model.is_empty() {
            summary["model"] = Value::String(model);
        }
        summary["source_read_only"] = Value::Bool(true);
        summary["resume_supported"] = Value::Bool(false);

        let mut search_text = summary_search_text(&summary);
        append_limited(&mut search_text, &[&state.search_text], SEARCH_TEXT_LIMIT);
        let fingerprint = hasher
            .finalize()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        sessions.push(ParsedSession {
            summary,
            search_text,
            path: source.root.clone(),
            locator: DetailLocator {
                session_id: row.id,
                database_path: source.root.clone(),
                content_fingerprint: fingerprint,
            },
        });
    }

    if let Some(stamp) = stamp
        && let Ok(payload) = serde_json::to_value(&sessions)
    {
        cache.put_source(source.kind, &source.root, &stamp, &payload);
    }

    Ok(ParsedSource {
        sessions,
        errors: Vec::new(),
    })
}

pub(super) fn visit_detail(
    source: &Source,
    locator: &DetailLocator,
    visitor: &mut dyn FnMut(&Value),
) -> Result<Value, String> {
    let connection = open_readonly(&locator.database_path)?;
    let connection = connection.unchecked_transaction().map_err(error_text)?;
    let row = load_sessions(&connection)?
        .into_iter()
        .find(|s| s.id == locator.session_id)
        .ok_or_else(|| format!("未在 Crush 数据库找到会话 {}", locator.session_id))?;
    let (normalized, raw_list, model, provider) =
        load_session_messages(&connection, &row.id, &row.created_at)?;

    let mut state = ParseState::new(&locator.database_path);
    state.id = row.id.clone();
    state.cwd = infer_project_cwd(&locator.database_path);
    state.custom_title = row.title.clone();
    state.timestamp = row.created_at.clone();
    state.last_timestamp = if row.updated_at.is_empty() {
        row.created_at.clone()
    } else {
        row.updated_at.clone()
    };
    if !provider.is_empty() {
        state.provider = provider;
    }
    let usage = TokenUsage {
        input: row.prompt_tokens,
        output: row.completion_tokens,
        cache_read: 0,
        cache_write: 0,
    };
    if usage.sum() > 0 {
        state.record_usage(&state.last_timestamp.clone(), usage, &model);
    }

    let mut messages = HeadTail::new(DETAIL_MESSAGE_LIMIT);
    let mut events = HeadTail::new(DETAIL_EVENT_LIMIT);
    for (index, mut message) in normalized.into_iter().enumerate() {
        state.accept_message(message.clone());
        attach_message_key(
            &mut message,
            json!({
                "source_kind": source.kind,
                "session_id": row.id,
                "index": index,
            }),
        );
        visitor(&message);
        truncate_message(&mut message);
        messages.push(message);
    }
    for (index, event) in raw_list.into_iter().enumerate() {
        events.push(json!({
            "line_number": index + 1,
            "timestamp": event["timestamp"],
            "type": event["role"].as_str().unwrap_or("message"),
            "payload": event,
        }));
    }

    let mut summary = state.summary(&locator.database_path, source);
    if !row.title.trim().is_empty() {
        summary["title"] = Value::String(row.title);
    }
    if !model.is_empty() {
        summary["model"] = Value::String(model);
    }
    summary["source_read_only"] = Value::Bool(true);
    summary["resume_supported"] = Value::Bool(false);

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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sessions::SourceFormat;
    use tempfile::tempdir;

    #[test]
    fn 读取_crush_sqlite_片段工具状态与时间单位并响应_wal_刷新() {
        let dir = tempdir().unwrap();
        let project = dir.path().join("demo-project");
        let crush_dir = project.join(".crush");
        fs::create_dir_all(&crush_dir).unwrap();
        // 放置配置脚本与密钥文件，验证不会被读取或执行。
        fs::write(project.join(".crushrc"), "exit 1").unwrap();
        fs::write(
            crush_dir.join("crush.json"),
            r#"{"api_key":"secret-crush-key"}"#,
        )
        .unwrap();

        let db_path = crush_dir.join("crush.db");
        let conn = Connection::open(&db_path).unwrap();
        conn.execute_batch(
            "create table sessions (
                id text primary key,
                parent_session_id text,
                title text,
                prompt_tokens integer,
                completion_tokens integer,
                created_at integer,
                updated_at integer
            );
            create table messages (
                id text primary key,
                session_id text,
                role text,
                parts text,
                model text,
                provider text,
                created_at integer
            );",
        )
        .unwrap();
        // 秒级时间戳与毫秒级时间戳混用均应正确解析。
        conn.execute(
            "insert into sessions values ('ses_1', null, 'Crush 调试会话', 300, 120, 1787184000, 1787184060)",
            [],
        )
        .unwrap();
        conn.execute(
            "insert into messages values ('m1', 'ses_1', 'user', ?1, 'claude-sonnet-4', 'anthropic', 1787184001)",
            [json!([{"type":"text","data":{"text":"检查 Crush SQLite 结构"}}]).to_string()],
        )
        .unwrap();
        conn.execute(
            "insert into messages values ('m2', 'ses_1', 'assistant', ?1, 'claude-sonnet-4', 'anthropic', 1787184005000)",
            [json!([
                {"type":"reasoning","data":{"thinking":"先读取数据库表"}},
                {"type":"tool_call","data":{"id":"tc1","name":"bash","input":"ls","finished":true}},
                {"type":"tool_result","data":{"tool_call_id":"tc1","name":"bash","content":"crush.db","is_error":false}},
                {"type":"text","data":{"text":"已完成检查"}}
            ]).to_string()],
        )
        .unwrap();
        drop(conn);

        assert_eq!(database_path(&project), db_path);
        let source = Source {
            kind: "crush",
            display_name: "Crush",
            root: db_path.clone(),
            format: SourceFormat::Crush,
            archived: false,
        };
        let cache = IndexCache::open_at(&dir.path().join("cache.sqlite"));
        let parsed = parse_source(&source, &cache).unwrap();
        assert_eq!(parsed.sessions.len(), 1);
        let s = &parsed.sessions[0];
        assert_eq!(s.summary["title"], "Crush 调试会话");
        assert_eq!(s.summary["cwd"], project.to_string_lossy().as_ref());
        assert_eq!(s.summary["input_tokens"], 300);
        assert_eq!(s.summary["output_tokens"], 120);
        assert_eq!(s.summary["source_read_only"], true);
        assert_eq!(s.summary["resume_supported"], false);
        assert!(s.search_text.contains("检查 Crush SQLite 结构"));
        assert!(!s.search_text.contains("secret-crush-key"));

        // 详情与完整导出一致
        let mut exported = Vec::new();
        let detail = visit_detail(&source, &s.locator, &mut |m| exported.push(m.clone())).unwrap();
        assert_eq!(
            detail["conversation_messages"].as_array().unwrap().len(),
            exported.len()
        );
        assert_eq!(exported.len(), 5);

        // WAL 变化使缓存失效
        assert!(cached_source(&source, &cache).is_some());
        fs::write(crush_dir.join("crush.db-wal"), b"wal frame").unwrap();
        assert!(cached_source(&source, &cache).is_none());
    }

    #[test]
    fn crush_缺表时返回明确诊断() {
        let dir = tempdir().unwrap();
        let db_path = dir.path().join("crush.db");
        let conn = Connection::open(&db_path).unwrap();
        conn.execute("create table other (id text)", []).unwrap();
        drop(conn);
        let source = Source {
            kind: "crush",
            display_name: "Crush",
            root: db_path,
            format: SourceFormat::Crush,
            archived: false,
        };
        let err = parse_source(&source, &IndexCache::disabled())
            .err()
            .expect("缺表应报错");
        assert!(err.contains("sessions"));
        assert!(err.contains("messages"));
    }
}
