//! MiniMax Code CLI 的 V2 展示消息库适配器。

use std::{
    path::{Path, PathBuf},
    time::Duration,
};

use rusqlite::{Connection, OpenFlags, OptionalExtension, Row, Statement};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::attachment::{self, MAX_IMAGE_ATTACHMENTS, MAX_IMAGE_BYTES};
use super::helpers::sqlite_source_stamp;
use super::{
    DETAIL_EVENT_LIMIT, DETAIL_MESSAGE_LIMIT, HeadTail, ParseState, SEARCH_TEXT_LIMIT, Source,
    append_limited, attach_message_key, error_text, message_value, summary_search_text,
    timestamp_from_millis, truncate_message,
};
use crate::cache::IndexCache;

const SESSION_SELECT: &str = "select session_id, workspace_dir, title, created_at_ms,
    updated_at_ms, archived, extra_data_json
    from local_runtime_sessions
    where columnar_version = 3 and visibility <> 'hidden' and parent_session_id is null
      and session_kind not in ('peek', 'cron')";
const MESSAGE_SELECT: &str = "select id, msg_id, created_at_ms, data_json
    from local_runtime_message_rows where session_id = ?1 order by id";

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct DetailLocator {
    session_id: String,
    pub(super) content_fingerprint: String,
}

#[derive(Serialize, Deserialize)]
pub(super) struct ParsedSession {
    pub(super) summary: Value,
    pub(super) search_text: String,
    pub(super) locator: DetailLocator,
}

#[derive(Default)]
pub(super) struct ParsedSource {
    pub(super) sessions: Vec<ParsedSession>,
    pub(super) errors: Vec<(String, String)>,
}

struct SessionRow {
    id: String,
    cwd: Option<String>,
    title: Option<String>,
    created_at: Option<i64>,
    updated_at: i64,
    archived: bool,
    extra_data: String,
}

impl SessionRow {
    fn read(row: &Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            id: row.get(0)?,
            cwd: row.get(1)?,
            title: row.get(2)?,
            created_at: row.get(3)?,
            updated_at: row.get(4)?,
            archived: row.get(5)?,
            extra_data: row.get(6)?,
        })
    }

    fn state(&self, source: &Source) -> Result<ParseState, String> {
        let extra: Value = serde_json::from_str(&self.extra_data)
            .map_err(|error| format!("MiniMax Code 会话元数据无效：{error}"))?;
        let mut state = ParseState::new(&source.root);
        state.id.clone_from(&self.id);
        state.cwd = self.cwd.clone().unwrap_or_default();
        state.custom_title = self.title.clone().unwrap_or_default();
        state.timestamp =
            timestamp_from_millis(self.created_at.unwrap_or(self.updated_at)).unwrap_or_default();
        state.last_timestamp = timestamp_from_millis(self.updated_at).unwrap_or_default();
        if let Some((provider, _)) = extra["effectiveModel"]
            .as_str()
            .and_then(|model| model.split_once('/'))
        {
            state.provider = provider.to_owned();
        }
        Ok(state)
    }

    fn summary(&self, state: &ParseState, source: &Source) -> Value {
        let mut summary = state.summary(&source.root, source);
        summary["source_read_only"] = json!(true);
        summary["archived"] = json!(self.archived);
        if self.archived {
            summary["archive_source"] = json!(source.kind);
        }
        summary
    }
}

pub(super) fn database_path(root: &Path) -> PathBuf {
    if root.is_file() || root.extension().is_some_and(|ext| ext == "sqlite") {
        root.to_path_buf()
    } else {
        root.join("v2").join("sqlite").join("runtime-state.sqlite")
    }
}

pub(super) fn valid_profile(profile: &str) -> bool {
    let bytes = profile.as_bytes();
    let upper = profile.to_ascii_uppercase();
    let numbered_device = upper
        .strip_prefix("COM")
        .or_else(|| upper.strip_prefix("LPT"));
    (1..=64).contains(&bytes.len())
        && bytes[0].is_ascii_alphanumeric()
        && bytes
            .iter()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
        && !profile.contains("..")
        && !profile.ends_with('.')
        && !matches!(upper.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        && !numbered_device.is_some_and(|suffix| matches!(suffix.as_bytes(), [b'1'..=b'9']))
}

fn open_database(path: &Path) -> Result<Connection, String> {
    let connection = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|error| {
        format!(
            "无法只读打开 MiniMax Code 状态库（{}）：{error}",
            path.display()
        )
    })?;
    connection
        .busy_timeout(Duration::from_secs(2))
        .map_err(error_text)?;
    Ok(connection)
}

fn image_fields(attachment: &Value) -> Option<(Option<&str>, Option<&str>, Option<&str>)> {
    let mime = attachment["meta"]["mimeType"]
        .as_str()
        .or_else(|| attachment["mime_type"].as_str());
    let data = [
        &attachment["local"]["dataUrl"],
        &attachment["data_url"],
        &attachment["cloud"]["dataUrl"],
    ]
    .into_iter()
    .filter_map(Value::as_str)
    .find(|data| !data.trim().is_empty() && !data.contains("://"));
    let path = nonblank_field(&attachment["local"], &["filePath"])
        .or_else(|| nonblank_field(attachment, &["file_path"]))
        .or_else(|| nonblank_field(&attachment["local"], &["desktopPath"]));
    let image = attachment["meta"]["attachmentType"] == "image"
        || attachment["type"] == "image"
        || mime.is_some_and(|mime| mime.starts_with("image/"))
        || data.is_some_and(attachment::is_image_data_url);
    (image && (data.is_some() || path.is_some())).then_some((mime, data, path))
}

fn messages(data: &Value, timestamp: &str, row_id: Option<i64>) -> Vec<Value> {
    let role = data["role"].as_str().unwrap_or_default();
    let mut values = Vec::new();
    if role == "assistant"
        && let Some(thinking) =
            nonblank_field(data, &["thinking_content", "thinkingContent", "thinking"])
    {
        values.push(message_value(
            role,
            thinking,
            timestamp,
            "minimax_code",
            "thinking",
            true,
        ));
    }
    if matches!(role, "user" | "assistant" | "system" | "developer" | "tool") {
        let images: Vec<_> = data["attachments"]
            .as_array()
            .into_iter()
            .flatten()
            .enumerate()
            .filter(|(_, item)| image_fields(item).is_some())
            .take(MAX_IMAGE_ATTACHMENTS)
            .map(|(index, _)| json!({"kind":"image","locator":{"path":["attachments",index]}}))
            .collect();
        let text = nonblank_field(data, &["msg_content", "msgContent", "content"])
            .or((!images.is_empty()).then_some("[image]"));
        if let Some(text) = text {
            let mut message = message_value(role, text, timestamp, "minimax_code", "text", false);
            if let Some(id) = row_id.filter(|_| !images.is_empty()) {
                message["attachments"] = Value::Array(images);
                attachment::bind_record(
                    &mut message,
                    &json!({"row_id": id, "message_id": data["msg_id"]}),
                    data,
                );
            }
            values.push(message);
        }
    }
    for call in data["tool_calls"].as_array().into_iter().flatten() {
        let (Some(name), Some(id)) = (call["tool_name"].as_str(), call["tool_call_id"].as_str())
        else {
            continue;
        };
        let mut input = tool_message(
            name,
            id,
            call["tool_call_args"].as_str().unwrap_or_default(),
            timestamp,
            "tool_call",
        );
        if let Some(parent) = call["parent_tool_call_id"].as_str() {
            input["parent_tool_call_id"] = json!(parent);
        }
        values.push(input);
        if matches!(call["tool_call_status"].as_i64(), Some(2 | 3)) {
            let mut result = tool_message(
                name,
                id,
                call["tool_call_result_data"].as_str().unwrap_or_default(),
                timestamp,
                "tool_result",
            );
            if call["tool_call_status"] == 3 {
                result["is_error"] = json!(true);
            }
            values.push(result);
        }
    }
    values
}

fn nonblank_field<'a>(value: &'a Value, keys: &[&str]) -> Option<&'a str> {
    keys.iter()
        .find_map(|key| value[*key].as_str())
        .filter(|text| !text.trim().is_empty())
}

fn tool_message(name: &str, id: &str, text: &str, timestamp: &str, kind: &str) -> Value {
    let mut message = message_value("tool", text, timestamp, "minimax_code", kind, false);
    message["tool_name"] = json!(name);
    message["tool_call_id"] = json!(id);
    message["tool_kind"] = json!(kind);
    message
}

struct MessageRow {
    id: i64,
    msg_id: String,
    created_at: i64,
    raw: String,
    data: Value,
}

fn visit_messages(
    statement: &mut Statement<'_>,
    state: &mut ParseState,
    detail: bool,
    mut visitor: impl FnMut(MessageRow, Vec<Value>),
) -> Result<(), String> {
    let mut rows = statement.query([&state.id]).map_err(error_text)?;
    while let Some(row) = rows.next().map_err(error_text)? {
        crate::request_control::check()?;
        let id: i64 = row.get(0).map_err(error_text)?;
        let msg_id: String = row.get(1).map_err(error_text)?;
        let created_at = row.get(2).map_err(error_text)?;
        let raw: String = row.get(3).map_err(error_text)?;
        let data: Value = serde_json::from_str(&raw)
            .map_err(|error| format!("MiniMax Code 消息 {msg_id} 无法解析：{error}"))?;
        if msg_id.is_empty() || data["msg_id"].as_str() != Some(msg_id.as_str()) {
            return Err(format!("MiniMax Code 消息 {msg_id} 与库中的标识不一致"));
        }
        if data["kind"] == "undelivered_user" {
            continue;
        }
        let timestamp = timestamp_from_millis(created_at).unwrap_or_default();
        let values = messages(&data, &timestamp, detail.then_some(id))
            .into_iter()
            .filter_map(|value| state.accept_message(value))
            .collect();
        state.event_count += 1;
        if timestamp > state.last_timestamp {
            state.last_timestamp.clone_from(&timestamp);
        }
        visitor(
            MessageRow {
                id,
                msg_id,
                created_at,
                raw,
                data,
            },
            values,
        );
    }
    Ok(())
}

pub(super) fn cached_source(source: &Source, cache: &IndexCache) -> Option<Vec<ParsedSession>> {
    let stamp = sqlite_source_stamp(&source.root)?;
    let payload = cache.get_source(source.kind, &source.root, &stamp)?;
    serde_json::from_value(payload).ok()
}

pub(super) fn parse_source(source: &Source, cache: &IndexCache) -> Result<ParsedSource, String> {
    if let Some(sessions) = cached_source(source, cache) {
        return Ok(ParsedSource {
            sessions,
            errors: Vec::new(),
        });
    }
    let stamp = sqlite_source_stamp(&source.root);
    let mut connection = open_database(&source.root)?;
    let transaction = connection.transaction().map_err(error_text)?;
    let mut sessions = transaction.prepare(SESSION_SELECT).map_err(error_text)?;
    let mut messages = transaction.prepare(MESSAGE_SELECT).map_err(error_text)?;
    let mut parsed = ParsedSource::default();
    for row in sessions
        .query_map([], SessionRow::read)
        .map_err(error_text)?
    {
        crate::request_control::check()?;
        let row = row.map_err(error_text)?;
        match scan_session(source, &row, &mut messages) {
            Ok(Some(session)) => parsed.sessions.push(session),
            Ok(None) => {}
            Err(error) => parsed.errors.push((row.id, error)),
        }
    }
    if let Some(stamp) = stamp
        && parsed.errors.is_empty()
        && sqlite_source_stamp(&source.root).as_deref() == Some(&stamp)
    {
        let payload = serde_json::to_value(&parsed.sessions).map_err(error_text)?;
        cache.put_source(source.kind, &source.root, &stamp, &payload);
    }
    Ok(parsed)
}

fn scan_session(
    source: &Source,
    row: &SessionRow,
    statement: &mut Statement<'_>,
) -> Result<Option<ParsedSession>, String> {
    let mut state = row.state(source)?;
    let mut hash = Sha256::new();
    visit_messages(statement, &mut state, false, |row, _| {
        hash.update(row.id.to_le_bytes());
        hash.update(row.created_at.to_le_bytes());
        hash.update(row.raw.as_bytes());
        hash.update([0]);
    })?;
    if state.message_count == 0 {
        return Ok(None);
    }
    let summary = row.summary(&state, source);
    let mut search_text = summary_search_text(&summary);
    append_limited(&mut search_text, &[&state.search_text], SEARCH_TEXT_LIMIT);
    Ok(Some(ParsedSession {
        summary,
        search_text,
        locator: DetailLocator {
            session_id: row.id.clone(),
            content_fingerprint: hash
                .finalize()
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect(),
        },
    }))
}

pub(super) fn read_attachment(
    source: &Source,
    locator: &DetailLocator,
    request: &Value,
) -> Result<Value, String> {
    let id = request["row_id"]
        .as_i64()
        .ok_or(attachment::INVALID_LOCATOR)?;
    let message_id = request["message_id"]
        .as_str()
        .ok_or(attachment::INVALID_LOCATOR)?;
    if !request["path"]
        .as_array()
        .is_some_and(|path| path.len() == 2 && path[0] == "attachments")
    {
        return Err(attachment::INVALID_LOCATOR.into());
    }
    let connection = open_database(&source.root)?;
    let transaction = connection.unchecked_transaction().map_err(error_text)?;
    let session = transaction
        .query_row(
            &format!("{SESSION_SELECT} and session_id = ?1"),
            [&locator.session_id],
            SessionRow::read,
        )
        .optional()
        .map_err(error_text)?
        .ok_or(attachment::STALE_LOCATOR)?;
    let raw: String = transaction.query_row(
        "select data_json from local_runtime_message_rows where session_id = ?1 and id = ?2 and msg_id = ?3",
        rusqlite::params![locator.session_id, id, message_id],
        |row| row.get(0),
    ).optional().map_err(error_text)?.ok_or(attachment::STALE_LOCATOR)?;
    let record: Value = serde_json::from_str(&raw).map_err(error_text)?;
    if record["msg_id"] != message_id
        || record["kind"] == "undelivered_user"
        || !matches!(
            record["role"].as_str(),
            Some("user" | "assistant" | "system" | "developer" | "tool")
        )
    {
        return Err(attachment::STALE_LOCATOR.into());
    }
    let (mime, data, path) = image_fields(attachment::located_block(&record, request)?)
        .ok_or(attachment::INVALID_LOCATOR)?;
    if let Some(data) = data {
        return attachment::image_value_from_data(data, mime, MAX_IMAGE_BYTES);
    }
    let assets = source
        .root
        .parent()
        .filter(|parent| parent.file_name().is_some_and(|name| name == "sqlite"))
        .and_then(Path::parent)
        .filter(|root| root.file_name().is_some_and(|name| name == "v2"))
        .map(|root| root.join("assets"))
        .unwrap_or_default();
    attachment::read_local_image(
        path.ok_or(attachment::INVALID_LOCATOR)?,
        &[
            attachment::LocalImageRoot::Storage(&assets),
            attachment::LocalImageRoot::Project(Path::new(
                session.cwd.as_deref().unwrap_or_default(),
            )),
        ],
        MAX_IMAGE_BYTES,
    )
}

pub(super) fn visit_detail(
    source: &Source,
    locator: &DetailLocator,
    visitor: &mut dyn FnMut(&Value),
) -> Result<Value, String> {
    let mut connection = open_database(&source.root)?;
    let transaction = connection.transaction().map_err(error_text)?;
    let row = transaction
        .query_row(
            &format!("{SESSION_SELECT} and session_id = ?1"),
            [&locator.session_id],
            SessionRow::read,
        )
        .map_err(|error| format!("无法读取 MiniMax Code 会话：{error}"))?;
    let mut state = row.state(source)?;
    let mut messages = HeadTail::new(DETAIL_MESSAGE_LIMIT);
    let mut events = HeadTail::new(DETAIL_EVENT_LIMIT);
    let mut statement = transaction.prepare(MESSAGE_SELECT).map_err(error_text)?;
    visit_messages(&mut statement, &mut state, true, |row, values| {
        for mut message in values {
            attach_message_key(
                &mut message,
                json!({"source_kind": source.kind, "session_id": locator.session_id, "message_id": row.msg_id}),
            );
            visitor(&message);
            truncate_message(&mut message);
            messages.push(message);
        }
        let role = row.data["role"].as_str().unwrap_or("unknown").to_owned();
        let payload = if row.raw.len() > 10_000 {
            json!({"truncated": true, "original_chars": row.raw.chars().count(), "msg_id": row.msg_id})
        } else {
            row.data
        };
        events.push(json!({
            "line_number": row.id,
            "timestamp": timestamp_from_millis(row.created_at),
            "type": role,
            "payload": payload,
        }));
    })?;
    let (mut messages, omitted_messages, total_messages) = messages.finish(json!({
        "role": "system", "text": "", "timestamp": Value::Null,
        "source_type": "viewer", "source_subtype": "truncation", "is_truncation_marker": true,
    }));
    if let Some(marker) = messages
        .iter_mut()
        .find(|value| value["is_truncation_marker"] == true)
    {
        marker["omitted_count"] = json!(omitted_messages);
    }
    let (mut events, omitted_events, total_events) = events.finish(json!({
        "line_number": Value::Null, "timestamp": Value::Null,
        "type": "viewer_truncation", "payload": {},
    }));
    if let Some(marker) = events
        .iter_mut()
        .find(|value| value["type"] == "viewer_truncation")
    {
        marker["payload"]["omitted_events"] = json!(omitted_events);
    }
    let truncated = omitted_messages + omitted_events > 0;
    let mut summary = row.summary(&state, source);
    if truncated {
        summary["detail_truncated"] = json!(true);
    }
    Ok(json!({
        "summary": summary,
        "conversation_messages": messages,
        "raw_events": events,
        "truncation": {
            "truncated": truncated,
            "messages": { "total": total_messages, "omitted": omitted_messages },
            "raw_events": { "total": total_events, "omitted": omitted_events },
        },
    }))
}
