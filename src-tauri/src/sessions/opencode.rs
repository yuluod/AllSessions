use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    time::Duration,
};

use rusqlite::{Connection, OpenFlags, OptionalExtension, Row};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::attachment::{self, MAX_IMAGE_ATTACHMENTS, MAX_IMAGE_BYTES};
use super::helpers::sqlite_source_stamp as source_stamp;
use super::usage::TokenUsage;
use super::{
    DETAIL_EVENT_LIMIT, DETAIL_MESSAGE_LIMIT, HeadTail, ParseState, SEARCH_TEXT_LIMIT, Source,
    append_limited, attach_message_key, error_text, message_value, summary_search_text,
    timestamp_from_millis, truncate_message,
};
use crate::cache::IndexCache;

#[derive(Serialize, Deserialize)]
pub(super) struct ParsedSource {
    pub sessions: Vec<ParsedSession>,
    pub active_paths: BTreeSet<String>,
}

#[derive(Serialize, Deserialize)]
pub(super) struct ParsedSession {
    pub summary: Value,
    pub search_text: String,
    pub path: PathBuf,
    pub detail_locator: DetailLocator,
}

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct DetailLocator {
    database_path: PathBuf,
    session_id: String,
    layout: Layout,
    pub(super) content_fingerprint: String,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
enum Layout {
    Legacy,
    /// `session` 表与新版 `session_message`/`session_part` 并存的数据库布局（如部分 Kilo v7.11+）。
    CurrentLegacySession,
    Current,
}

impl Layout {
    fn session_table(self) -> &'static str {
        match self {
            Self::Legacy | Self::CurrentLegacySession => "session",
            Self::Current => "session_v2",
        }
    }

    fn is_current(self) -> bool {
        matches!(self, Self::Current | Self::CurrentLegacySession)
    }
}

struct SessionRow {
    id: String,
    parent_id: Option<String>,
    directory: String,
    title: String,
    agent: Option<String>,
    model: Option<String>,
    time_created: i64,
    time_updated: i64,
}

#[derive(Clone)]
struct MessageRow {
    session_id: String,
    time_created: i64,
    data: Value,
}

struct PartRow {
    id: String,
    message_id: String,
    session_id: String,
    time_created: i64,
    data: Value,
}

struct SessionAccumulator {
    row: SessionRow,
    layout: Layout,
    state: ParseState,
    content_hash: Sha256,
}

fn open_database(path: &Path) -> Result<Connection, String> {
    let connection = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|error| {
        format!(
            "无法只读打开 OpenCode 数据库（{}）：{error}",
            path.display()
        )
    })?;
    connection
        .busy_timeout(Duration::from_secs(2))
        .map_err(|error| format!("无法配置 OpenCode 数据库读取超时：{error}"))?;
    Ok(connection)
}

fn parse_json(text: String, record: &str, id: &str) -> Result<Value, String> {
    serde_json::from_str(&text)
        .map_err(|error| format!("OpenCode {record} {id} 的 JSON 无效：{error}"))
}

fn session_row(row: &Row<'_>) -> rusqlite::Result<SessionRow> {
    Ok(SessionRow {
        id: row.get(0)?,
        parent_id: row.get(1)?,
        directory: row.get(2)?,
        title: row.get(3)?,
        agent: row.get(4)?,
        model: row.get(5)?,
        time_created: row.get(6)?,
        time_updated: row.get(7)?,
    })
}

fn load_sessions(
    connection: &Connection,
    layout: Layout,
    has_legacy: bool,
) -> Result<Vec<SessionRow>, String> {
    let filter = if layout == Layout::CurrentLegacySession && has_legacy {
        "where exists (select 1 from session_message m where m.session_id = session.id) "
    } else {
        ""
    };
    let mut statement = connection
        .prepare(&format!(
            "select id, parent_id, directory, coalesce(title, ''), agent, model, time_created, time_updated \
             from {} {filter}order by time_updated desc, id", layout.session_table(),
        ))
        .map_err(|error| format!("OpenCode 数据库不是受支持的最新格式：{error}"))?;
    let rows = statement
        .query_map([], session_row)
        .map_err(|error| format!("无法查询 OpenCode 会话：{error}"))?;
    rows.collect::<Result<Vec<_>, _>>()
        .map_err(|error| format!("无法读取 OpenCode 会话：{error}"))
}

fn load_session(
    connection: &Connection,
    layout: Layout,
    session_id: &str,
) -> Result<SessionRow, String> {
    connection
        .query_row(
            &format!("select id, parent_id, directory, coalesce(title, ''), agent, model, time_created, time_updated \
             from {} where id = ?1", layout.session_table()),
            [session_id],
            session_row,
        )
        .map_err(|error| format!("无法读取 OpenCode 会话 {session_id}：{error}"))
}

fn visit_parts(
    connection: &Connection,
    layout: Layout,
    scope: Option<(&str, Option<&str>)>,
    exclude_current_table: Option<&'static str>,
    mut visitor: impl FnMut(MessageRow, PartRow) -> Result<(), String>,
) -> Result<(), String> {
    if layout.is_current() {
        return visit_current_parts(connection, scope, visitor);
    }
    let filter = if matches!(scope, Some((_, Some(_)))) {
        "where p.session_id = ?1 and p.message_id = ?2"
    } else if scope.is_some() {
        "where p.session_id = ?1"
    } else if exclude_current_table == Some("session_v2") {
        "where not exists (select 1 from session_v2 s where s.id = p.session_id)"
    } else if exclude_current_table == Some("session_message") {
        "where not exists (select 1 from session_message m where m.session_id = p.session_id)"
    } else {
        ""
    };
    let mut statement = connection
        .prepare(&format!(
            "select p.id, p.message_id, p.session_id, p.time_created, p.data, \
                    m.session_id, m.time_created, m.data \
             from part p join message m on m.id = p.message_id \
             {filter} order by p.session_id, m.time_created, m.id, p.id"
        ))
        .map_err(|error| format!("OpenCode 数据库不是受支持的最新格式：{error}"))?;
    let mut rows = match scope {
        Some((session, Some(message))) => statement.query([session, message]),
        Some((session, None)) => statement.query([session]),
        None => statement.query([]),
    }
    .map_err(|error| format!("无法查询 OpenCode 消息片段：{error}"))?;
    while let Some(row) = rows
        .next()
        .map_err(|error| format!("无法读取 OpenCode 消息片段：{error}"))?
    {
        // 详情请求（IPC 读线程）逐行响应取消；扫描线程无取消令牌，此处恒通过。
        crate::request_control::check()?;
        let id = row
            .get::<_, String>(0)
            .map_err(|error| format!("无法读取 OpenCode 片段 ID：{error}"))?;
        let message_id = row
            .get::<_, String>(1)
            .map_err(|error| format!("无法读取 OpenCode 消息 ID：{error}"))?;
        let part = PartRow {
            id: id.clone(),
            message_id: message_id.clone(),
            session_id: row
                .get(2)
                .map_err(|error| format!("无法读取 OpenCode 会话 ID：{error}"))?,
            time_created: row
                .get(3)
                .map_err(|error| format!("无法读取 OpenCode 片段时间：{error}"))?,
            data: parse_json(
                row.get::<_, String>(4)
                    .map_err(|error| format!("无法读取 OpenCode 片段数据：{error}"))?,
                "片段",
                &id,
            )?,
        };
        let message = MessageRow {
            session_id: row
                .get(5)
                .map_err(|error| format!("无法读取 OpenCode 会话 ID：{error}"))?,
            time_created: row
                .get(6)
                .map_err(|error| format!("无法读取 OpenCode 消息时间：{error}"))?,
            data: parse_json(
                row.get::<_, String>(7)
                    .map_err(|error| format!("无法读取 OpenCode 消息数据：{error}"))?,
                "消息",
                &message_id,
            )?,
        };
        visitor(message, part)?;
    }
    Ok(())
}

fn visit_current_parts(
    connection: &Connection,
    scope: Option<(&str, Option<&str>)>,
    mut visitor: impl FnMut(MessageRow, PartRow) -> Result<(), String>,
) -> Result<(), String> {
    let filter = if matches!(scope, Some((_, Some(_)))) {
        "where m.session_id = ?1 and m.id = ?2"
    } else if scope.is_some() {
        "where m.session_id = ?1"
    } else {
        ""
    };
    let has_session_part = connection
        .query_row(
            "select count(*) from sqlite_master where type = 'table' and name = 'session_part'",
            [],
            |row| row.get::<_, i64>(0),
        )
        .map_err(error_text)?
        == 1;
    let has_seq = connection
        .prepare("pragma table_info(session_message)")
        .and_then(|mut stmt| {
            let names = stmt
                .query_map([], |row| row.get::<_, String>(1))?
                .collect::<Result<Vec<_>, _>>()?;
            Ok(names.iter().any(|name| name == "seq"))
        })
        .unwrap_or(true);
    let order_by = if has_seq {
        "m.session_id, m.seq, m.id"
    } else {
        "m.session_id, m.time_created, m.id"
    };
    if !has_session_part {
        // Kilo v7.11.3 等版本只有 session_message，没有 session_part，消息片段直接内联在 m.data 中。
        let mut statement = connection
            .prepare(&format!(
                "select m.id, m.session_id, m.type, m.time_created, m.data \
                 from session_message m {filter} order by {order_by}"
            ))
            .map_err(|error| format!("无法读取 OpenCode v2 消息结构：{error}"))?;
        let mut rows = match scope {
            Some((session, Some(message))) => statement.query([session, message]),
            Some((session, None)) => statement.query([session]),
            None => statement.query([]),
        }
        .map_err(error_text)?;
        while let Some(row) = rows.next().map_err(error_text)? {
            crate::request_control::check()?;
            let message_id = row.get::<_, String>(0).map_err(error_text)?;
            let kind = row.get::<_, String>(2).map_err(error_text)?;
            let mut data = parse_json(row.get(4).map_err(error_text)?, "消息", &message_id)?;
            let fields = data
                .as_object_mut()
                .ok_or_else(|| format!("OpenCode 消息 {message_id} 的数据不是 JSON 对象"))?;
            fields.insert("role".into(), json!(kind));
            let message = MessageRow {
                session_id: row.get(1).map_err(error_text)?,
                time_created: row.get(3).map_err(error_text)?,
                data,
            };
            visit_message_parts(
                &message_id,
                &message,
                standalone_parts(&message.data).into_iter(),
                &mut visitor,
            )?;
        }
        return Ok(());
    }
    let mut statement = connection
        .prepare(&format!(
            "select m.id, m.session_id, m.type, m.time_created, m.data,
                p.ordinal, p.type, p.call_id, p.time_created, p.data
         from session_message m
         left join session_part p on p.message_id = m.id and p.session_id = m.session_id
         {filter} order by {order_by}, p.ordinal"
        ))
        .map_err(|error| format!("无法读取 OpenCode v2 消息结构：{error}"))?;
    let mut rows = match scope {
        Some((session, Some(message))) => statement.query([session, message]),
        Some((session, None)) => statement.query([session]),
        None => statement.query([]),
    }
    .map_err(error_text)?;
    let mut current: Option<(String, MessageRow)> = None;
    while let Some(row) = rows.next().map_err(error_text)? {
        crate::request_control::check()?;
        let message_id = row.get::<_, String>(0).map_err(error_text)?;
        let ordinal = row.get::<_, Option<i64>>(5).map_err(error_text)?;
        if current.as_ref().is_none_or(|(id, _)| id != &message_id) {
            if let Some((id, message)) = current.take() {
                visit_inline_parts(&id, &message, &mut visitor)?;
            }
            let kind = row.get::<_, String>(2).map_err(error_text)?;
            let mut data = parse_json(row.get(4).map_err(error_text)?, "消息", &message_id)?;
            let fields = data
                .as_object_mut()
                .ok_or_else(|| format!("OpenCode 消息 {message_id} 的数据不是 JSON 对象"))?;
            fields.insert("role".into(), json!(kind));
            let message = MessageRow {
                session_id: row.get(1).map_err(error_text)?,
                time_created: row.get(3).map_err(error_text)?,
                data,
            };
            if ordinal.is_none() {
                visit_message_parts(
                    &message_id,
                    &message,
                    standalone_parts(&message.data).into_iter(),
                    &mut visitor,
                )?;
                continue;
            }
            current = Some((message_id.clone(), message));
        }
        if let Some(ordinal) = ordinal
            && let Some((_, message)) = &current
        {
            let id = format!("{message_id}:part:{ordinal}");
            let mut data = parse_json(row.get(9).map_err(error_text)?, "片段", &id)?;
            let fields = data
                .as_object_mut()
                .ok_or_else(|| format!("OpenCode 片段 {id} 的数据不是 JSON 对象"))?;
            fields.insert(
                "type".into(),
                json!(row.get::<_, String>(6).map_err(error_text)?),
            );
            if let Some(call_id) = row.get::<_, Option<String>>(7).map_err(error_text)? {
                fields.insert("callID".into(), json!(call_id));
            }
            let part = PartRow {
                id,
                message_id,
                session_id: message.session_id.clone(),
                time_created: row.get(8).map_err(error_text)?,
                data,
            };
            visitor(message.clone(), part)?;
        }
    }
    if let Some((id, message)) = current {
        visit_inline_parts(&id, &message, &mut visitor)?;
    }
    Ok(())
}

fn visit_inline_parts(
    id: &str,
    message: &MessageRow,
    visitor: &mut impl FnMut(MessageRow, PartRow) -> Result<(), String>,
) -> Result<(), String> {
    if message.data["role"] == "assistant"
        && let Some(parts) = message.data["content"].as_array()
    {
        visit_message_parts(id, message, parts.iter().cloned(), visitor)?;
    }
    Ok(())
}

fn visit_message_parts(
    id: &str,
    message: &MessageRow,
    parts: impl Iterator<Item = Value>,
    visitor: &mut impl FnMut(MessageRow, PartRow) -> Result<(), String>,
) -> Result<(), String> {
    for (index, data) in parts.enumerate() {
        crate::request_control::check()?;
        visitor(
            message.clone(),
            PartRow {
                id: format!("{id}:message:{index}"),
                message_id: id.to_owned(),
                session_id: message.session_id.clone(),
                time_created: message.time_created,
                data,
            },
        )?;
    }
    Ok(())
}

fn standalone_parts(data: &Value) -> Vec<Value> {
    match data["role"].as_str().unwrap_or_default() {
        "user" => {
            let mut parts =
                if let Some(content) = data["content"].as_array().filter(|a| !a.is_empty()) {
                    content.clone()
                } else {
                    let text = data["text"]
                        .as_str()
                        .or_else(|| data["content"].as_str())
                        .unwrap_or_default();
                    vec![json!({ "type": "text", "text": text })]
                };
            if let Some(files) = data["files"].as_array() {
                parts.extend(files.iter().map(|file| json!({
                    "type": "file", "filename": file["filename"].as_str().or(file["name"].as_str()), "mime": file["mime"],
                    "uri": file["uri"], "url": file["url"], "data": file["data"],
                })));
            }
            parts
        }
        "assistant" => data["content"]
            .as_array()
            .filter(|parts| !parts.is_empty())
            .cloned()
            .or_else(|| {
                data["parts"]
                    .as_array()
                    .filter(|parts| !parts.is_empty())
                    .cloned()
            })
            .or_else(|| {
                data["text"]
                    .as_str()
                    .or_else(|| data["content"].as_str())
                    .filter(|text| !text.trim().is_empty())
                    .map(|text| vec![json!({ "type": "text", "text": text })])
            })
            .unwrap_or_else(|| vec![json!({ "type": "assistant" })]),
        "system" | "synthetic" | "skill" => {
            vec![json!({ "type": "text", "text": data["text"], "synthetic": true })]
        }
        "compaction" => vec![json!({ "type": "compaction" })],
        "shell" => {
            let status = match (data["status"].as_str(), data["exit"].as_i64()) {
                (Some("exited"), Some(0) | None) => "completed",
                (Some("exited" | "timeout" | "killed"), _) => "error",
                _ => "running",
            };
            let output = &data["output"]["output"];
            let mut state = json!({
                "status": status,
                "input": { "command": data["command"] },
                "output": output,
            });
            if status == "error" {
                state["error"] = json!(format!(
                    "{}{}{}",
                    data["status"].as_str().unwrap_or_default(),
                    data["exit"]
                        .as_i64()
                        .map(|code| format!(" ({code})"))
                        .unwrap_or_default(),
                    output
                        .as_str()
                        .filter(|text| !text.is_empty())
                        .map(|text| format!("\n{text}"))
                        .unwrap_or_default(),
                ));
            }
            vec![
                json!({ "type": "tool", "tool": "shell", "callID": data["shellID"], "state": state }),
            ]
        }
        kind => vec![json!({ "type": kind })],
    }
}

fn layouts(connection: &Connection, source: &Source) -> Result<Vec<Layout>, String> {
    let mut statement = connection
        .prepare("select name from sqlite_master where type = 'table'")
        .map_err(|error| format!("无法检查 OpenCode 数据库结构：{error}"))?;
    let tables = statement
        .query_map([], |row| row.get::<_, String>(0))
        .map_err(error_text)?
        .collect::<Result<BTreeSet<_>, _>>()
        .map_err(error_text)?;
    let mut layouts = Vec::new();
    if tables.contains("session") && tables.contains("message") && tables.contains("part") {
        layouts.push(Layout::Legacy);
    }
    // OpenCode v2 带 session_v2 + session_message (+ 可选 session_part)；
    // Kilo v7.11.3 官方表仅包含 session/session_v2 + session_message，不含 session_part。
    if tables.contains("session_v2") && tables.contains("session_message") {
        layouts.push(Layout::Current);
    } else if tables.contains("session") && tables.contains("session_message") {
        layouts.push(Layout::CurrentLegacySession);
    }
    // 安装后尚未使用的空库按来源暂无数据处理。
    if layouts.is_empty() && !tables.is_empty() {
        return Err(format!(
            "{} 数据库缺少会话、消息或片段表（需要 session/message/part 或 session[_v2]/session_message），无法识别会话格式",
            source.display_name
        ));
    }
    Ok(layouts)
}

fn model_provider(row: &SessionRow) -> Result<Option<String>, String> {
    let Some(model) = row.model.as_deref() else {
        return Ok(None);
    };
    let value: Value = serde_json::from_str(model)
        .map_err(|error| format!("OpenCode 会话 {} 的 model JSON 无效：{error}", row.id))?;
    Ok(value["providerID"].as_str().map(str::to_string))
}

fn message_provider(message: &Value) -> Option<String> {
    message["providerID"]
        .as_str()
        .or_else(|| message["model"]["providerID"].as_str())
        .map(str::to_string)
}

fn message_timestamp(message: &MessageRow, part: &PartRow) -> String {
    let milliseconds = part.data["time"]["start"]
        .as_i64()
        .or_else(|| message.data["time"]["created"].as_i64())
        .unwrap_or(part.time_created.max(message.time_created));
    timestamp_from_millis(milliseconds).unwrap_or_default()
}

fn readable_json(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::String(text) => text.clone(),
        _ => serde_json::to_string_pretty(value).unwrap_or_else(|_| value.to_string()),
    }
}

fn file_placeholder(part: &Value) -> String {
    let name = part["filename"]
        .as_str()
        .or(part["name"].as_str())
        .unwrap_or("file");
    let mime = part["mime"].as_str().unwrap_or_default();
    if mime.starts_with("image/") {
        format!("[image: {name}]")
    } else if mime.starts_with("audio/") {
        format!("[audio: {name}]")
    } else if mime.starts_with("video/") {
        format!("[video: {name}]")
    } else {
        format!("[file: {name}]")
    }
}

fn image_uri(file: &Value) -> Option<&str> {
    [&file["uri"], &file["url"]]
        .into_iter()
        .filter_map(Value::as_str)
        .find(|uri| attachment::is_image_data_url(uri) || uri.starts_with("media:"))
}

fn image_file(file: &Value) -> bool {
    (file["type"].is_null() || file["type"] == "file")
        && (image_uri(file).is_some_and(attachment::is_image_data_url)
            || attachment::is_image_mime(&file["mime"])
                && (file["data"].is_string() || image_uri(file).is_some()))
}

fn image_paths(data: &Value) -> impl Iterator<Item = Value> + '_ {
    (data["type"] == "file" && image_file(data))
        .then(|| json!(["file"]))
        .into_iter()
        .chain(["content", "attachments"].into_iter().flat_map(move |key| {
            data["state"][key]
                .as_array()
                .into_iter()
                .flatten()
                .enumerate()
                .filter(move |(_, file)| data["type"] == "tool" && image_file(file))
                .map(move |(index, _)| json!(["file", "state", key, index]))
        }))
        .take(MAX_IMAGE_ATTACHMENTS)
}

fn add_images(message: &mut Value, part: &PartRow) {
    let mut paths = image_paths(&part.data).peekable();
    if paths.peek().is_none() {
        return;
    }
    let record = json!({"file": part.data});
    message["attachments"] = paths
        .map(|path| json!({"kind":"image","locator":{"path":path}}))
        .collect::<Vec<_>>()
        .into();
    attachment::bind_record(
        message,
        &json!({"message_id":part.message_id, "part_id":part.id}),
        &record,
    );
}

fn part_messages(message: &MessageRow, part: &PartRow, source_kind: &str) -> Vec<Value> {
    let role = message.data["role"].as_str().unwrap_or("unknown");
    let timestamp = message_timestamp(message, part);
    let part_type = part.data["type"].as_str().unwrap_or("unknown");
    let source_type = if source_kind == "kilo" {
        "kilo_part"
    } else {
        "opencode_part"
    };
    match part_type {
        "text" if part.data["ignored"].as_bool() == Some(true) => Vec::new(),
        "text" => {
            let text = part.data["text"].as_str().unwrap_or_default();
            if text.trim().is_empty() {
                return Vec::new();
            }
            let synthetic = part.data["synthetic"].as_bool() == Some(true);
            vec![message_value(
                if synthetic { "system" } else { role },
                text,
                &timestamp,
                source_type,
                "text",
                synthetic,
            )]
        }
        "reasoning" => part.data["text"]
            .as_str()
            .filter(|text| !text.trim().is_empty())
            .map(|text| message_value("assistant", text, &timestamp, source_type, "thinking", true))
            .into_iter()
            .collect(),
        "file" => vec![message_value(
            role,
            &file_placeholder(&part.data),
            &timestamp,
            source_type,
            "file",
            false,
        )],
        "compaction" => vec![message_value(
            "system",
            &format!(
                "[{} context compaction]",
                if source_kind == "kilo" {
                    "Kilo"
                } else {
                    "OpenCode"
                }
            ),
            &timestamp,
            source_type,
            "compaction",
            true,
        )],
        "subtask" => {
            let agent = part.data["agent"].as_str().unwrap_or("subtask");
            let description = part.data["description"].as_str().unwrap_or_default();
            let prompt = part.data["prompt"].as_str().unwrap_or_default();
            let text = [description, prompt]
                .into_iter()
                .filter(|value| !value.trim().is_empty())
                .collect::<Vec<_>>()
                .join("\n\n");
            if text.is_empty() {
                return Vec::new();
            }
            let mut value = message_value("tool", &text, &timestamp, source_type, "subtask", true);
            value["tool_name"] = Value::String(agent.to_string());
            value["tool_kind"] = Value::String("subtask".into());
            vec![value]
        }
        "tool" => {
            let state = &part.data["state"];
            let status = state["status"].as_str().unwrap_or("unknown");
            let input = readable_json(&state["input"]);
            let output = state["content"]
                .as_array()
                .map(|items| {
                    items
                        .iter()
                        .filter_map(|item| match item["type"].as_str() {
                            Some("text") => item["text"].as_str().map(str::to_owned),
                            Some("file") => Some(file_placeholder(item)),
                            _ => None,
                        })
                        .collect::<Vec<_>>()
                        .join("\n")
                })
                .unwrap_or_else(|| readable_json(&state["output"]));
            let result = if status == "error" {
                let error = state["error"]["message"]
                    .as_str()
                    .map(str::to_owned)
                    .unwrap_or_else(|| readable_json(&state["error"]));
                [error, output]
                    .into_iter()
                    .filter(|value| !value.is_empty())
                    .collect::<Vec<_>>()
                    .join("\n")
            } else {
                output
            };
            let text = match (input.trim().is_empty(), result.trim().is_empty()) {
                (false, false) => format!("[input]\n{input}\n\n[output]\n{result}"),
                (false, true) => input,
                (true, false) => result,
                (true, true) => format!("[tool: {status}]"),
            };
            let mut value = message_value("tool", &text, &timestamp, source_type, status, false);
            value["tool_name"] = Value::String(
                part.data["tool"]
                    .as_str()
                    .or_else(|| part.data["name"].as_str())
                    .unwrap_or("unknown_tool")
                    .to_string(),
            );
            value["tool_kind"] = Value::String(
                if matches!(status, "completed" | "error") {
                    "tool_result"
                } else {
                    "tool_call"
                }
                .into(),
            );
            if let Some(call_id) = part.data["callID"]
                .as_str()
                .or_else(|| part.data["id"].as_str())
            {
                value["tool_call_id"] = Value::String(call_id.to_string());
            }
            if status == "error" {
                value["is_error"] = Value::Bool(true);
            }
            super::parse::annotate_combined_tool(&mut value, &state["input"]);
            vec![value]
        }
        _ => Vec::new(),
    }
}

fn initial_state(path: &Path, row: &SessionRow, source: &Source) -> Result<ParseState, String> {
    let mut state = ParseState::new(path);
    state.id = row.id.clone();
    state.cwd = row.directory.clone();
    state.timestamp = timestamp_from_millis(row.time_created).unwrap_or_default();
    state.last_timestamp = timestamp_from_millis(row.time_updated).unwrap_or_default();
    state.originator = source.kind.into();
    state.provider = model_provider(row)?.unwrap_or_else(|| "unknown".into());
    state.agent_id = row.agent.clone().unwrap_or_default();
    if let Some(parent_id) = &row.parent_id {
        state.parent_session_id = parent_id.clone();
        state.hidden = true;
        state.hidden_reason = "subagent".into();
    }
    Ok(state)
}

/// OpenCode/Kilo 的 assistant 消息带本次 API 调用的 tokens（单次响应增量，
/// 非 session 累计），按 message_id 去重。旧表的 output 已包含推理量，
/// v2 则按上游总量定义把两个字段相加。
fn record_message_usage(
    state: &mut ParseState,
    message: &MessageRow,
    message_id: &str,
    timestamp: &str,
    layout: Layout,
) {
    if message.data["role"].as_str() != Some("assistant") {
        return;
    }
    let tokens = &message.data["tokens"];
    let mut output = tokens["output"].as_u64().unwrap_or(0);
    if layout.is_current() {
        output = output.saturating_add(tokens["reasoning"].as_u64().unwrap_or(0));
    }
    let usage = TokenUsage {
        input: tokens["input"].as_u64().unwrap_or(0),
        output,
        cache_read: tokens["cache"]["read"].as_u64().unwrap_or(0),
        cache_write: tokens["cache"]["write"].as_u64().unwrap_or(0),
    };
    if usage.sum() == 0 || !state.counted_response_ids.insert(message_id.to_string()) {
        return;
    }
    let model = message.data["modelID"]
        .as_str()
        .or_else(|| message.data["model"]["id"].as_str())
        .unwrap_or_default();
    state.record_usage(timestamp, usage, model);
}

fn accept_part(
    state: &mut ParseState,
    message: &MessageRow,
    part: &PartRow,
    layout: Layout,
) -> Vec<Value> {
    if state.provider == "unknown"
        && let Some(provider) = message_provider(&message.data)
    {
        state.provider = provider;
    }
    state.event_count += 1;
    record_message_usage(
        state,
        message,
        &part.message_id,
        &message_timestamp(message, part),
        layout,
    );
    part_messages(message, part, &state.originator)
        .into_iter()
        .filter_map(|value| state.accept_message(value))
        .collect()
}

fn finish_summary(
    state: &ParseState,
    row: &SessionRow,
    path: &Path,
    source: &Source,
) -> (Value, String) {
    let mut summary = state.summary(path, source);
    if !row.title.trim().is_empty() {
        summary["title"] = Value::String(row.title.clone());
    }
    summary["source_read_only"] = Value::Bool(true);
    if source.kind == "kilo" {
        if let Some(command) = crate::resume::kilo_resume_command(path, &row.id) {
            summary["resume_supported"] = Value::Bool(true);
            summary["resume_command"] = Value::String(command);
        } else {
            summary["resume_supported"] = Value::Bool(false);
        }
    }
    let mut search_text = summary_search_text(&summary);
    append_limited(&mut search_text, &[&state.search_text], SEARCH_TEXT_LIMIT);
    (summary, search_text)
}

/// 整源缓存的键路径。
pub(super) fn cache_key(source: &Source) -> PathBuf {
    source.root.clone()
}

/// 仅读缓存，指纹未命中返回 None。热启动路径使用：绝不触发全量解析。
pub(super) fn cached_source(source: &Source, cache: &IndexCache) -> Option<ParsedSource> {
    let path = cache_key(source);
    let stamp = source_stamp(&path)?;
    cached_at(source, cache, &path, &stamp)
}

fn cached_at(
    source: &Source,
    cache: &IndexCache,
    path: &Path,
    stamp: &str,
) -> Option<ParsedSource> {
    let payload = cache.get_source(source.kind, path, stamp)?;
    serde_json::from_value::<ParsedSource>(payload).ok()
}

pub(super) fn parse_source(source: &Source, cache: &IndexCache) -> Result<ParsedSource, String> {
    let path = cache_key(source);
    // 指纹必须在解析前计算：解析期间库被写入时，用解析后的新指纹配
    // 解析前的旧内容会把过期数据钉死在缓存里，直到库再次变化。
    let stamp = source_stamp(&path);
    if let Some(stamp) = &stamp
        && let Some(cached) = cached_at(source, cache, &path, stamp)
    {
        return Ok(cached);
    }
    let parsed = parse_source_uncached(source)?;
    if let Some(stamp) = stamp
        && let Ok(payload) = serde_json::to_value(&parsed)
    {
        cache.put_source(source.kind, &path, &stamp, &payload);
    }
    Ok(parsed)
}

fn parse_source_uncached(source: &Source) -> Result<ParsedSource, String> {
    let path = &source.root;
    let connection = open_database(path)?;
    let connection = connection.unchecked_transaction().map_err(error_text)?;
    let layouts = layouts(&connection, source)?;
    let has_legacy = layouts.contains(&Layout::Legacy);
    let mut accumulators = BTreeMap::new();
    for &layout in layouts.iter().rev() {
        for row in load_sessions(&connection, layout, has_legacy)? {
            if accumulators.contains_key(&row.id) {
                continue;
            }
            let state = initial_state(path, &row, source)?;
            accumulators.insert(
                row.id.clone(),
                SessionAccumulator {
                    row,
                    layout,
                    state,
                    content_hash: Sha256::new(),
                },
            );
        }
    }
    let exclude_current_table = if layouts.contains(&Layout::Current) {
        Some("session_v2")
    } else if layouts.contains(&Layout::CurrentLegacySession) {
        Some("session_message")
    } else {
        None
    };
    for layout in layouts {
        visit_parts(
            &connection,
            layout,
            None,
            exclude_current_table,
            |message, part| {
                if message.session_id != part.session_id {
                    return Ok(());
                }
                if let Some(accumulator) = accumulators.get_mut(&part.session_id)
                    && accumulator.layout == layout
                {
                    // 摘要扫描已读取全部分片，顺便记录内容指纹，覆盖原地编辑和删除。
                    accumulator.content_hash.update(
                        json!([
                            message.time_created,
                            message.data,
                            part.id,
                            part.message_id,
                            part.time_created,
                            part.data
                        ])
                        .to_string()
                        .as_bytes(),
                    );
                    accept_part(&mut accumulator.state, &message, &part, layout);
                }
                Ok(())
            },
        )?;
    }
    let sessions = accumulators
        .into_values()
        .map(|accumulator| {
            let (summary, search_text) =
                finish_summary(&accumulator.state, &accumulator.row, path, source);
            let session_id = accumulator.row.id;
            ParsedSession {
                summary,
                search_text,
                path: path.clone(),
                detail_locator: DetailLocator {
                    database_path: path.clone(),
                    session_id,
                    layout: accumulator.layout,
                    content_fingerprint: accumulator
                        .content_hash
                        .finalize()
                        .iter()
                        .map(|byte| format!("{byte:02x}"))
                        .collect(),
                },
            }
        })
        .collect();
    Ok(ParsedSource {
        sessions,
        active_paths: BTreeSet::from([path.to_string_lossy().into_owned()]),
    })
}

fn raw_payload(message: &MessageRow, part: &PartRow) -> Value {
    let payload = json!({ "message": message.data, "part": part.data });
    let size = serde_json::to_string(&payload)
        .map(|value| value.chars().count())
        .unwrap_or_default();
    if size > 10_000 {
        json!({
            "truncated": true,
            "original_chars": size,
            "message_id": part.message_id,
            "part_id": part.id,
            "part_type": part.data["type"],
        })
    } else {
        payload
    }
}

pub(super) fn parse_detail(source: &Source, locator: &DetailLocator) -> Result<Value, String> {
    visit_detail(source, locator, &mut |_| {})
}

pub(super) fn read_attachment(locator: &DetailLocator, request: &Value) -> Result<Value, String> {
    let message_id = request["message_id"]
        .as_str()
        .ok_or(attachment::INVALID_LOCATOR)?;
    let part_id = request["part_id"]
        .as_str()
        .ok_or(attachment::INVALID_LOCATOR)?;
    let connection = open_database(&locator.database_path)?;
    let transaction = connection.unchecked_transaction().map_err(error_text)?;
    load_session(&transaction, locator.layout, &locator.session_id)?;
    let mut found = None;
    visit_parts(
        &transaction,
        locator.layout,
        Some((&locator.session_id, Some(message_id))),
        None,
        |message, part| {
            if part.id == part_id
                && message.session_id == locator.session_id
                && image_paths(&part.data).any(|path| path == request["path"])
            {
                found = Some(part.data);
            }
            Ok(())
        },
    )?;
    let record = json!({"file": found.ok_or(attachment::STALE_LOCATOR)?});
    let file = attachment::located_block(&record, request)?;
    if let Some(uri) = image_uri(file) {
        if attachment::is_image_data_url(uri) {
            return attachment::image_value_from_data(uri, None, MAX_IMAGE_BYTES);
        }
        let hash = uri
            .strip_prefix("media:")
            .filter(|hash| hash.len() == 64 && hash.bytes().all(|byte| byte.is_ascii_hexdigit()))
            .ok_or(attachment::INVALID_LOCATOR)?;
        let bytes = read_media_bytes(
            &transaction,
            &media_blob_roots(&locator.database_path),
            &locator.session_id,
            message_id,
            hash,
        )?;
        return attachment::image_value_from_bytes(&bytes, MAX_IMAGE_BYTES, None);
    }
    attachment::image_value_from_data(
        file["data"].as_str().ok_or(attachment::INVALID_LOCATOR)?,
        file["mime"].as_str(),
        MAX_IMAGE_BYTES,
    )
}

fn media_blob_roots(database_path: &Path) -> Vec<PathBuf> {
    let data_dir =
        super::roots::opencode_data_dir(&dirs::home_dir().unwrap_or_else(|| PathBuf::from(".")));
    let configured_db = std::env::var_os("OPENCODE_DB")
        .map(|value| super::roots::opencode_db_path(&data_dir, value));
    resolve_media_blob_roots(database_path, &data_dir, configured_db.as_deref())
}

fn resolve_media_blob_roots(
    database_path: &Path,
    data_dir: &Path,
    configured_db: Option<&Path>,
) -> Vec<PathBuf> {
    // 官方媒体与 OPENCODE_DB 选择的库分别定位；独立导入的库仍使用相邻的资产目录。
    let is_configured_db = configured_db.is_some_and(|configured| {
        configured == database_path
            || std::fs::canonicalize(configured)
                .ok()
                .is_some_and(|expected| {
                    std::fs::canonicalize(database_path).ok().as_ref() == Some(&expected)
                })
    });
    if is_configured_db || database_path.starts_with(data_dir) {
        return vec![data_dir.join("blobs")];
    }
    database_path
        .parent()
        .map(|parent| vec![parent.join("blobs")])
        .unwrap_or_default()
}

/// 读取 `media:<hash>` 的字节。OpenCode v2.6.7 起新媒体写入
/// blob_v2/blob_ref_v2：元数据在库内、字节在 `<全局数据目录>/blobs/<hash>`
/// 文件（hash 即文件名），旧版字节仍在 blob.data。两代表可能并存，也可能
/// 缺失其一（v2-only 新库或纯旧库），按表存在性查询；v2 元数据命中但文件
/// 不可读时回落旧表，与上游 read() 的回落一致。归属始终由
/// blob_ref_v2.session_id/message_id（或旧 blob_ref）限定，不跨会话取图。
fn read_media_bytes(
    connection: &Connection,
    blob_roots: &[PathBuf],
    session_id: &str,
    message_id: &str,
    hash: &str,
) -> Result<Vec<u8>, String> {
    let miss = || "图片已不存在、引用已失效或体积超过 8 MiB".to_string();
    let table_present = |name: &str| {
        connection
            .query_row(
                "select count(*) from sqlite_master where type = 'table' and name = ?1",
                [name],
                |row| row.get::<_, i64>(0),
            )
            .map(|count| count == 1)
            .map_err(error_text)
    };
    if table_present("blob_v2")? && table_present("blob_ref_v2")? {
        let declared: Option<i64> = connection
            .query_row(
                "select bv.bytes from blob_v2 bv join blob_ref_v2 r on r.blob_id = bv.id
                 where r.session_id = ?1 and r.message_id = ?2 and bv.hash = ?3
                   and bv.bytes between 1 and ?4",
                rusqlite::params![session_id, message_id, hash, MAX_IMAGE_BYTES as i64],
                |row| row.get(0),
            )
            .optional()
            .map_err(error_text)?;
        if let Some(declared) = declared {
            // 复用其他外部图片的路径与限量读取约束，并核验内容地址。
            for root in blob_roots {
                if let Ok(bytes) = attachment::read_local_image_bytes(
                    hash,
                    &[attachment::LocalImageRoot::Storage(root)],
                    declared as usize,
                ) && bytes.len() == declared as usize
                    && crate::maintenance::encode_hex(Sha256::digest(&bytes))
                        .eq_ignore_ascii_case(hash)
                {
                    return Ok(bytes);
                }
            }
        }
    }
    if table_present("blob")? && table_present("blob_ref")? {
        return connection
            .query_row(
                "select b.data from blob b join blob_ref r on r.hash = b.hash
                 where r.session_id = ?1 and r.message_id = ?2 and b.hash = ?3
                   and b.bytes = length(b.data) and b.bytes between 1 and ?4",
                rusqlite::params![session_id, message_id, hash, MAX_IMAGE_BYTES as i64],
                |row| row.get(0),
            )
            .optional()
            .map_err(error_text)?
            .ok_or_else(miss);
    }
    Err(miss())
}

pub(super) fn visit_detail(
    source: &Source,
    locator: &DetailLocator,
    visitor: &mut dyn FnMut(&Value),
) -> Result<Value, String> {
    let connection = open_database(&locator.database_path)?;
    let connection = connection.unchecked_transaction().map_err(error_text)?;
    let row = load_session(&connection, locator.layout, &locator.session_id)?;
    let mut state = initial_state(&locator.database_path, &row, source)?;
    let mut messages = HeadTail::new(DETAIL_MESSAGE_LIMIT);
    let mut events = HeadTail::new(DETAIL_EVENT_LIMIT);
    visit_parts(
        &connection,
        locator.layout,
        Some((&locator.session_id, None)),
        None,
        |message, part| {
            for mut value in accept_part(&mut state, &message, &part, locator.layout) {
                add_images(&mut value, &part);
                attach_message_key(
                    &mut value,
                    json!({
                        "source_kind": source.kind,
                        "session_id": locator.session_id,
                        "message_id": part.message_id,
                        "part_id": part.id,
                    }),
                );
                visitor(&value);
                truncate_message(&mut value);
                messages.push(value);
            }
            events.push(json!({
                "line_number": Value::Null,
                "timestamp": message_timestamp(&message, &part),
                "type": part.data["type"].as_str().unwrap_or("unknown"),
                "payload": raw_payload(&message, &part),
            }));
            Ok(())
        },
    )?;
    let (mut message_values, omitted_messages, total_messages) = messages.finish(json!({
        "role": "system",
        "text": "",
        "timestamp": Value::Null,
        "source_type": "viewer",
        "source_subtype": "truncation",
        "is_truncation_marker": true,
    }));
    if omitted_messages > 0
        && let Some(marker) = message_values
            .iter_mut()
            .find(|value| value["is_truncation_marker"] == true)
    {
        marker["omitted_count"] = json!(omitted_messages);
    }
    let (mut event_values, omitted_events, total_events) = events.finish(json!({
        "line_number": Value::Null,
        "timestamp": Value::Null,
        "type": "viewer_truncation",
        "payload": { "omitted_events": 0 },
    }));
    if omitted_events > 0
        && let Some(marker) = event_values
            .iter_mut()
            .find(|value| value["type"] == "viewer_truncation")
    {
        marker["payload"]["omitted_events"] = json!(omitted_events);
    }
    let (mut summary, _) = finish_summary(&state, &row, &locator.database_path, source);
    if omitted_messages + omitted_events > 0 {
        summary["detail_truncated"] = Value::Bool(true);
    }
    Ok(json!({
        "summary": summary,
        "conversation_messages": message_values,
        "raw_events": event_values,
        "truncation": {
            "truncated": omitted_messages + omitted_events > 0,
            "messages": { "total": total_messages, "omitted": omitted_messages },
            "raw_events": { "total": total_events, "omitted": omitted_events },
        },
    }))
}

#[cfg(test)]
mod tests {
    use crate::cache::IndexCache;
    use rusqlite::{Connection, params};
    use serde_json::json;
    use tempfile::tempdir;

    use super::{
        cached_source, parse_detail, parse_source, parse_source_uncached, read_media_bytes,
        resolve_media_blob_roots, visit_detail,
    };
    use crate::sessions::{Source, SourceFormat};

    #[test]
    fn v2按消息和片段顺序回放且保留仅旧版会话() {
        use crate::sessions::tests::{TEST_IMAGE, TEST_IMAGE_BYTES};
        use sha2::{Digest, Sha256};
        let (_directory, source) = fixture();
        let connection = Connection::open(&source.root).unwrap();
        connection.execute_batch(
            "create table session_v2 as select * from session where 0;
             create table session_message (id text primary key, session_id text, type text, seq integer,
                 time_created integer, time_updated integer, data text);
             create table session_part (message_id text, session_id text, ordinal integer, type text,
                 call_id text, time_created integer, time_updated integer, data text,
                 primary key(message_id, ordinal));
             create table blob (hash text primary key, mime text, bytes integer, data blob);
             create table blob_ref (session_id text, message_id text, hash text,
                 primary key(session_id, message_id, hash));
             insert into session_v2 values ('ses_main', null, '/new', null, null, null, 1760514473000, 1760514490000);
             update session set model = '{' where id = 'ses_main';
             update message set data = '{' where session_id = 'ses_main';"
        ).unwrap();
        let hash: String = Sha256::digest(TEST_IMAGE_BYTES)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        connection
            .execute(
                "insert into blob values (?1, 'image/png', 8, ?2)",
                params![hash, TEST_IMAGE_BYTES],
            )
            .unwrap();
        connection
            .execute(
                "insert into blob_ref values ('ses_main', 'msg_z', ?1)",
                [&hash],
            )
            .unwrap();
        for (id, kind, seq, data) in [
            (
                "msg_z",
                "user",
                1,
                json!({"text":"合成新版提问", "files":[{"name":"图.png","mime":"image/png","uri":format!("media:{hash}")}]}),
            ),
            (
                "msg_a",
                "assistant",
                2,
                json!({"model":{"id":"gpt-5","providerID":"openai"},"tokens":{"input":20,"output":5,"reasoning":3,"cache":{"read":4,"write":0}},"content":[{"type":"text","text":"合成内嵌尾部"}]}),
            ),
            (
                "msg_shell",
                "shell",
                3,
                json!({"command":"pwd","shellID":"sh_1","status":"exited","exit":1,"output":{"output":"合成结果"}}),
            ),
            (
                "msg_only_usage",
                "assistant",
                4,
                json!({"model":{"id":"gpt-5","providerID":"openai"},"tokens":{"input":2,"output":1,"reasoning":1,"cache":{"read":0,"write":0}},"content":[]}),
            ),
        ] {
            connection.execute(
                "insert into session_message values (?1, 'ses_main', ?2, ?3, 1760514473000, 1760514473000, ?4)",
                params![id, kind, seq, data.to_string()],
            ).unwrap();
        }
        for (ordinal, kind, call_id, data) in [
            (
                1,
                "tool",
                Some("call_1"),
                json!({"name":"read","state":{"status":"completed","input":{"path":"test.txt"},"content":[{"type":"text","text":"读取结果"},{"type":"file","name":"输出.txt","mime":"text/plain","uri":"media:synthetic"}, {"type":"file","name":"截图.png","mime":"image/png","uri":TEST_IMAGE}]}}),
            ),
            (0, "text", None, json!({"text":"合成新版回答"})),
        ] {
            connection.execute(
                "insert into session_part values ('msg_a', 'ses_main', ?1, ?2, ?3, 1760514473000, 1760514473000, ?4)",
                params![ordinal, kind, call_id, data.to_string()],
            ).unwrap();
        }
        let parsed = parse_source_uncached(&source).unwrap();
        assert!(
            parsed
                .sessions
                .iter()
                .any(|session| session.summary["id"] == "ses_child")
        );
        let main = parsed
            .sessions
            .iter()
            .find(|session| session.summary["id"] == "ses_main")
            .unwrap();
        assert_eq!(main.summary["cwd"], "/new");
        assert_eq!(main.summary["model_provider"], "openai");
        assert_eq!(main.summary["input_tokens"], 22);
        assert_eq!(main.summary["output_tokens"], 10);
        assert!(main.search_text.contains("合成新版提问"));
        assert!(main.search_text.contains("读取结果"));
        assert!(main.search_text.contains("合成内嵌尾部"));
        let mut exported = Vec::new();
        let detail = visit_detail(&source, &main.detail_locator, &mut |message| {
            exported.push(message.clone())
        })
        .unwrap();
        assert_eq!(detail["summary"]["output_tokens"], 10);
        assert_eq!(exported.len(), 6);
        assert_eq!(exported[0]["text"], "合成新版提问");
        assert_eq!(exported[1]["text"], "[image: 图.png]");
        let read = |request| super::read_attachment(&main.detail_locator, request);
        let blob = &exported[1]["attachments"][0]["locator"];
        assert_eq!(read(blob).unwrap()["data_url"], TEST_IMAGE);
        assert_eq!(
            read(&exported[3]["attachments"][0]["locator"]).unwrap()["data_url"],
            TEST_IMAGE
        );
        connection
            .execute("update blob_ref set session_id = 'ses_child'", [])
            .unwrap();
        assert!(read(blob).is_err());
        assert_eq!(exported[2]["text"], "合成新版回答");
        assert_eq!(exported[3]["tool_call_id"], "call_1");
        assert!(
            exported[3]["text"]
                .as_str()
                .unwrap()
                .contains("[file: 输出.txt]")
        );
        assert_eq!(exported[4]["text"], "合成内嵌尾部");
        assert_eq!(exported[5]["is_error"], true);
        assert!(exported[5]["text"].as_str().unwrap().contains("合成结果"));
        connection
            .execute_batch("drop table session; drop table message; drop table part;")
            .unwrap();
        assert_eq!(parse_source_uncached(&source).unwrap().sessions.len(), 1);
    }

    #[test]
    fn v2媒体从库外文件读取且旧表可缺失() {
        use crate::sessions::tests::{TEST_IMAGE, TEST_IMAGE_BYTES};
        use sha2::{Digest, Sha256};
        let (directory, source) = fixture();
        let connection = Connection::open(&source.root).unwrap();
        connection
            .execute_batch(
                "create table session_v2 as select * from session where 0;
                 create table session_message (id text primary key, session_id text, type text, seq integer,
                     time_created integer, time_updated integer, data text);
                 create table session_part (message_id text, session_id text, ordinal integer, type text,
                     call_id text, time_created integer, time_updated integer, data text,
                     primary key(message_id, ordinal));
                 create table blob_v2 (id text primary key, session_id text, hash text,
                     mime text, bytes integer);
                 create table blob_ref_v2 (session_id text, message_id text, blob_id text, seq integer,
                     primary key(session_id, message_id, blob_id));
                 create table blob (hash text primary key, mime text, bytes integer, data blob);
                 create table blob_ref (session_id text, message_id text, hash text,
                     primary key(session_id, message_id, hash));
                 insert into session_v2 values ('ses_main', null, '/new', null, null, null, 1760514473000, 1760514490000);",
            )
            .unwrap();
        let hash: String = Sha256::digest(TEST_IMAGE_BYTES)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        // v2：id 与 hash 不同，证明 join 走 blob_id；字节在库外 blobs/<hash> 文件。
        connection
            .execute(
                "insert into blob_v2 values ('bl_1', 'ses_main', ?1, 'image/png', ?2)",
                params![hash, TEST_IMAGE_BYTES.len() as i64],
            )
            .unwrap();
        connection
            .execute(
                "insert into blob_ref_v2 values ('ses_main', 'msg_z', 'bl_1', 1)",
                [],
            )
            .unwrap();
        std::fs::create_dir_all(directory.path().join("blobs")).unwrap();
        std::fs::write(directory.path().join("blobs").join(&hash), TEST_IMAGE_BYTES).unwrap();
        // 旧代表会话继续用旧表字节（GIF 魔数，避免与 v2 的 hash 撞名）。
        let legacy_hash: String = Sha256::digest(b"GIF89a\0\0")
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        connection
            .execute(
                "insert into blob values (?1, 'image/gif', 8, ?2)",
                params![legacy_hash, &b"GIF89a\0\0"[..]],
            )
            .unwrap();
        connection
            .execute(
                "insert into blob_ref values ('ses_child', 'msg_child', ?1)",
                [&legacy_hash],
            )
            .unwrap();
        connection
            .execute(
                "insert into message values ('msg_child', 'ses_child', 1760514475000, ?1)",
                [json!({"role":"user","time":{"created":1_787_184_004_000_i64}}).to_string()],
            )
            .unwrap();
        connection
            .execute(
                "insert into part values ('prt_child', 'msg_child', 'ses_child', 1760514475000, ?1)",
                [json!({"type":"tool","callID":"call_child","tool":"bash","state":{"status":"completed","input":{"command":"pwd"},"output":"ok","content":[
                    {"type":"file","name":"旧图.gif","mime":"image/gif","uri":format!("media:{legacy_hash}")}
                ]}}).to_string()],
            )
            .unwrap();
        connection
            .execute(
                "insert into session_message values ('msg_z', 'ses_main', 'user', 1, 1760514473000, 1760514473000, ?1)",
                [json!({"text":"合成新版提问", "files":[{"name":"图.png","mime":"image/png","uri":format!("media:{hash}")}]}).to_string()],
            )
            .unwrap();

        let parsed = parse_source_uncached(&source).unwrap();
        let main = parsed
            .sessions
            .iter()
            .find(|session| session.summary["id"] == "ses_main")
            .unwrap();
        let child = parsed
            .sessions
            .iter()
            .find(|session| session.summary["id"] == "ses_child")
            .unwrap();
        let main_detail = visit_detail(&source, &main.detail_locator, &mut |_| {}).unwrap();
        let read_main = |request| super::read_attachment(&main.detail_locator, request);
        let v2_blob = &main_detail["conversation_messages"][1]["attachments"][0]["locator"];
        assert_eq!(read_main(v2_blob).unwrap()["data_url"], TEST_IMAGE);
        // 旧代表会话经旧表回落读取。
        let child_detail = visit_detail(&source, &child.detail_locator, &mut |_| {}).unwrap();
        let read_child = |request| super::read_attachment(&child.detail_locator, request);
        let legacy_blob = child_detail["conversation_messages"]
            .as_array()
            .unwrap()
            .iter()
            .find(|message| {
                message["attachments"]
                    .as_array()
                    .is_some_and(|items| !items.is_empty())
            })
            .unwrap()["attachments"][0]["locator"]
            .clone();
        let legacy_value = read_child(&legacy_blob).unwrap()["data_url"]
            .as_str()
            .unwrap()
            .to_string();
        assert!(legacy_value.starts_with("data:image/gif;base64,"));

        // 归属校验：v2 引用改挂其他会话后不可读。
        connection
            .execute("update blob_ref_v2 set session_id = 'ses_child'", [])
            .unwrap();
        assert!(read_main(v2_blob).is_err());
        connection
            .execute("update blob_ref_v2 set session_id = 'ses_main'", [])
            .unwrap();
        // 元数据声明的字节数与文件不符时回落旧表并最终报错。
        connection
            .execute("update blob_v2 set bytes = 9 where id = 'bl_1'", [])
            .unwrap();
        assert!(read_main(v2_blob).is_err());
        connection
            .execute("update blob_v2 set bytes = 8 where id = 'bl_1'", [])
            .unwrap();
        // 库外文件缺失时报错而非裸抛 IO 细节。
        std::fs::remove_file(directory.path().join("blobs").join(&hash)).unwrap();
        assert!(read_main(v2_blob).is_err());
        std::fs::write(directory.path().join("blobs").join(&hash), TEST_IMAGE_BYTES).unwrap();
        // 旧表整体缺失（v2-only 新库）不再抛 no such table，v2 读取不受影响。
        connection
            .execute_batch("drop table blob; drop table blob_ref;")
            .unwrap();
        assert_eq!(read_main(v2_blob).unwrap()["data_url"], TEST_IMAGE);

        // OPENCODE_DB 可以指向全局数据目录之外的数据库。
        let data_dir = directory.path().join("official-data");
        let blob_dir = data_dir.join("blobs");
        std::fs::create_dir_all(&blob_dir).unwrap();
        std::fs::rename(
            directory.path().join("blobs").join(&hash),
            blob_dir.join(&hash),
        )
        .unwrap();
        let roots = resolve_media_blob_roots(&source.root, &data_dir, Some(&source.root));
        assert_eq!(roots, vec![blob_dir.clone()]);
        let read_external = || read_media_bytes(&connection, &roots, "ses_main", "msg_z", &hash);
        assert_eq!(read_external().unwrap(), TEST_IMAGE_BYTES);
        assert_eq!(
            resolve_media_blob_roots(&source.root, &data_dir, None),
            vec![directory.path().join("blobs")]
        );
        assert_eq!(
            resolve_media_blob_roots(&data_dir.join("nested/custom.db"), &data_dir, None),
            vec![blob_dir.clone()]
        );
        // 即使长度一致，也不能返回摘要不匹配的内容。
        let mut wrong_bytes = TEST_IMAGE_BYTES.to_vec();
        let last = wrong_bytes.len() - 1;
        wrong_bytes[last] ^= 1;
        std::fs::write(blob_dir.join(&hash), wrong_bytes).unwrap();
        assert!(read_external().is_err());

        #[cfg(unix)]
        {
            let outside = directory.path().join("synthetic-image.png");
            std::fs::write(&outside, TEST_IMAGE_BYTES).unwrap();
            std::fs::remove_file(blob_dir.join(&hash)).unwrap();
            std::os::unix::fs::symlink(outside, blob_dir.join(&hash)).unwrap();
            assert!(read_external().is_err());
        }
    }

    fn fixture() -> (tempfile::TempDir, Source) {
        let directory = tempdir().unwrap();
        let path = directory.path().join("opencode.db");
        let connection = Connection::open(&path).unwrap();
        connection
            .execute_batch(
                "create table session (
                    id text primary key,
                    parent_id text,
                    directory text not null,
                    title text not null,
                    agent text,
                    model text,
                    time_created integer not null,
                    time_updated integer not null
                );
                create table message (
                    id text primary key,
                    session_id text not null,
                    time_created integer not null,
                    data text not null
                );
                create table part (
                    id text primary key,
                    message_id text not null,
                    session_id text not null,
                    time_created integer not null,
                    data text not null
                );",
            )
            .unwrap();
        connection
            .execute(
                "insert into session values (?1, null, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![
                    "ses_main",
                    "/work/project",
                    "修复构建流程",
                    "build",
                    json!({"id":"gpt-5","providerID":"openai","variant":"high"}).to_string(),
                    1_787_184_000_000_i64,
                    1_787_184_010_000_i64,
                ],
            )
            .unwrap();
        connection
            .execute(
                "insert into session values (?1, ?2, ?3, ?4, ?5, null, ?6, ?7)",
                params![
                    "ses_child",
                    "ses_main",
                    "/work/project",
                    "后台检查",
                    "explore",
                    1_787_184_002_000_i64,
                    1_787_184_003_000_i64,
                ],
            )
            .unwrap();
        let user = json!({
            "role":"user",
            "time":{"created":1_787_184_000_000_i64},
            "agent":"build",
            "model":{"providerID":"openai","modelID":"gpt-5"}
        });
        let assistant = json!({
            "role":"assistant",
            "time":{"created":1_787_184_001_000_i64,"completed":1_787_184_010_000_i64},
            "parentID":"msg_user",
            "modelID":"gpt-5",
            "providerID":"openai",
            "agent":"build",
            "cost":0.01,
            "tokens":{"input":100,"output":20,"reasoning":5,"cache":{"read":50,"write":10}}
        });
        connection
            .execute(
                "insert into message values (?1, ?2, ?3, ?4)",
                params![
                    "msg_user",
                    "ses_main",
                    1_787_184_000_000_i64,
                    user.to_string()
                ],
            )
            .unwrap();
        connection
            .execute(
                "insert into message values (?1, ?2, ?3, ?4)",
                params![
                    "msg_assistant",
                    "ses_main",
                    1_787_184_001_000_i64,
                    assistant.to_string()
                ],
            )
            .unwrap();
        let parts = [
            (
                "prt_01",
                "msg_user",
                json!({"type":"text","text":"请检查发布构建","synthetic":false,"ignored":false}),
            ),
            (
                "prt_02",
                "msg_user",
                json!({"type":"text","text":"内部上下文","synthetic":true,"ignored":false}),
            ),
            (
                "prt_03",
                "msg_user",
                json!({"type":"text","text":"不应展示","ignored":true}),
            ),
            (
                "prt_04",
                "msg_assistant",
                json!({"type":"reasoning","text":"先定位失败步骤","time":{"start":1_787_184_002_000_i64}}),
            ),
            (
                "prt_05",
                "msg_assistant",
                json!({"type":"text","text":"已经找到问题。"}),
            ),
            (
                "prt_06",
                "msg_assistant",
                json!({"type":"tool","callID":"call_ok","tool":"bash","state":{"status":"completed","input":{"command":"pwd"},"output":"/work/project","title":"pwd","metadata":{},"time":{"start":1_787_184_003_000_i64,"end":1_787_184_004_000_i64}}}),
            ),
            (
                "prt_07",
                "msg_assistant",
                json!({"type":"tool","callID":"call_error","tool":"bash","state":{"status":"error","input":{"command":"false"},"error":"failed","time":{"start":1_787_184_005_000_i64,"end":1_787_184_006_000_i64}}}),
            ),
        ];
        for (id, message_id, data) in parts {
            connection
                .execute(
                    "insert into part values (?1, ?2, ?3, ?4, ?5)",
                    params![
                        id,
                        message_id,
                        "ses_main",
                        1_787_184_001_000_i64,
                        data.to_string()
                    ],
                )
                .unwrap();
        }
        drop(connection);
        let source = Source {
            kind: "opencode",
            display_name: "OpenCode",
            root: path,
            format: SourceFormat::OpenCode,
            archived: false,
        };
        (directory, source)
    }

    #[test]
    fn kilo_复用数据库解析但保持独立来源标识() {
        use crate::sessions::tests::TEST_IMAGE;
        let (_directory, mut source) = fixture();
        source.kind = "kilo";
        source.display_name = "Kilo";
        source.format = SourceFormat::Kilo;
        Connection::open(&source.root)
            .unwrap()
            .execute(
                "insert into part values ('prt_08', 'msg_user', 'ses_main', 1787184001000, ?1)",
                [
                    json!({"type":"file","mime":"image/png","filename":"图.png","url":TEST_IMAGE})
                        .to_string(),
                ],
            )
            .unwrap();
        let parsed = parse_source(&source, &IndexCache::disabled()).unwrap();
        let main = parsed
            .sessions
            .iter()
            .find(|session| session.summary["id"] == "ses_main")
            .unwrap();
        assert_eq!(main.summary["_key"], "kilo:ses_main");
        assert_eq!(main.summary["source_kind"], "kilo");
        assert_eq!(main.summary["originator"], "kilo");
        assert_eq!(main.summary["source_read_only"], true);
        assert!(main.search_text.contains("请检查发布构建"));
        let detail = parse_detail(&source, &main.detail_locator).unwrap();
        assert_eq!(detail["summary"]["source_kind"], "kilo");
        let file = detail["conversation_messages"]
            .as_array()
            .unwrap()
            .iter()
            .find(|message| message["attachments"].is_array())
            .unwrap();
        assert_eq!(
            super::read_attachment(&main.detail_locator, &file["attachments"][0]["locator"])
                .unwrap()["data_url"],
            TEST_IMAGE
        );
        assert_eq!(
            detail["conversation_messages"][0]["source_type"],
            "kilo_part"
        );
        assert_eq!(
            detail["conversation_messages"][0]["_delete_ref"],
            serde_json::Value::Null
        );
    }

    #[test]
    fn 会话指纹隔离其他会话并识别正文尾部编辑和删除() {
        let (_directory, source) = fixture();
        let connection = Connection::open(&source.root).unwrap();
        let fingerprint = || {
            parse_source(&source, &IndexCache::disabled())
                .unwrap()
                .sessions
                .into_iter()
                .find(|s| s.summary["id"] == "ses_main")
                .unwrap()
                .detail_locator
                .content_fingerprint
        };
        let before = fingerprint();
        connection
            .execute(
                "update session set title='其他会话更新' where id='ses_child'",
                [],
            )
            .unwrap();
        assert_eq!(before, fingerprint());
        let text = "长正文".repeat(30_000);
        let replace = |suffix: &str| {
            connection.execute("update part set data=?1 where id=(select id from part where session_id='ses_main' order by id limit 1)",
                [json!({"type":"text","text":format!("{text}{suffix}")}).to_string()]).unwrap();
        };
        replace("旧内容");
        let long = fingerprint();
        replace("新内容");
        assert_ne!(long, fingerprint());
        let edited = fingerprint();
        connection.execute("delete from part where id=(select id from part where session_id='ses_main' order by id limit 1)",[]).unwrap();
        assert_ne!(edited, fingerprint());
    }

    #[test]
    fn 最新_sqlite_格式会聚合会话摘要并标记子_agent() {
        let (_directory, source) = fixture();
        let parsed = parse_source(&source, &IndexCache::disabled()).unwrap();
        assert_eq!(parsed.sessions.len(), 2);
        let main = parsed
            .sessions
            .iter()
            .find(|session| session.summary["id"] == "ses_main")
            .unwrap();
        assert_eq!(main.summary["title"], "修复构建流程");
        assert_eq!(main.summary["cwd"], "/work/project");
        assert_eq!(main.summary["model_provider"], "openai");
        // assistant 消息带 4 个分片，用量按 message_id 去重只记一次；reasoning
        // 已含在 output 里不重复计。
        assert_eq!(main.summary["input_tokens"], 100);
        assert_eq!(main.summary["output_tokens"], 20);
        assert_eq!(main.summary["cached_input_tokens"], 60);
        assert_eq!(
            main.summary["usage"]["by_model"]["gpt-5"]["totals"]["input"],
            100
        );
        assert_eq!(
            main.summary["usage"]["by_model"]["gpt-5"]["totals"]["cache_read"],
            50
        );
        assert!(main.summary["usage"]["by_model"][""].is_null());
        assert_eq!(main.summary["tool_counts"]["bash"], 2);
        assert_eq!(
            main.summary["command_counts"],
            json!({ "pwd": 1, "false": 1 })
        );
        assert_eq!(main.summary["source_read_only"], true);
        assert!(main.search_text.contains("请检查发布构建"));
        assert!(!main.search_text.contains("不应展示"));
        let child = parsed
            .sessions
            .iter()
            .find(|session| session.summary["id"] == "ses_child")
            .unwrap();
        assert_eq!(child.summary["hidden"], true);
        assert_eq!(child.summary["hidden_reason"], "subagent");
        assert_eq!(child.summary["parent_session_id"], "ses_main");
    }

    #[test]
    fn 共享数据库的修改时间不归属于单个会话() {
        let (_directory, source) = fixture();
        let parsed = parse_source(&source, &IndexCache::disabled()).unwrap();
        for session in parsed.sessions {
            let record = crate::sessions::StoredSession {
                summary: session.summary,
                search_text: session.search_text,
                path: session.path,
                source: source.clone(),
                detail_locator: Some(crate::sessions::DetailLocator::OpenCode(
                    session.detail_locator,
                )),
            };
            let mut summary = record.summary.clone();
            record.annotate_write_times(&mut summary);
            assert!(summary["file_mtime_ms"].is_number());
            assert!(summary["session_write_ms"].is_null());
        }
    }

    #[test]
    fn 详情会映射文本_思考和工具结果且不暴露删除引用() {
        let (_directory, source) = fixture();
        let parsed = parse_source(&source, &IndexCache::disabled()).unwrap();
        let session = parsed
            .sessions
            .into_iter()
            .find(|session| session.summary["id"] == "ses_main")
            .unwrap();
        let detail = parse_detail(&source, &session.detail_locator).unwrap();
        let messages = detail["conversation_messages"].as_array().unwrap();
        assert_eq!(messages.len(), 6);
        assert_eq!(messages[0]["role"], "user");
        assert_eq!(messages[1]["role"], "system");
        assert_eq!(messages[1]["synthetic_context"], true);
        assert_eq!(messages[2]["source_subtype"], "thinking");
        assert_eq!(messages[3]["text"], "已经找到问题。");
        assert_eq!(messages[4]["tool_name"], "bash");
        assert_eq!(messages[4]["tool_kind"], "tool_result");
        assert!(
            messages[4]["text"]
                .as_str()
                .unwrap()
                .contains("/work/project")
        );
        assert_eq!(messages[5]["is_error"], true);
        assert!(
            messages
                .iter()
                .all(|message| message["_message_key"].is_string())
        );
        assert!(
            messages
                .iter()
                .all(|message| message["_delete_ref"].is_null())
        );
        assert_eq!(detail["raw_events"].as_array().unwrap().len(), 7);
    }

    #[test]
    fn 旧格式不会被当作最新_sqlite_格式读取() {
        let directory = tempdir().unwrap();
        let path = directory.path().join("opencode.db");
        let connection = Connection::open(&path).unwrap();
        // 带有别张表但缺少必需表,才是真正的旧格式/格式不符。
        connection
            .execute("create table legacy_item(id text primary key)", [])
            .unwrap();
        drop(connection);
        let source = Source {
            kind: "opencode",
            display_name: "OpenCode",
            root: path,
            format: SourceFormat::OpenCode,
            archived: false,
        };
        let error = match parse_source(&source, &IndexCache::disabled()) {
            Ok(_) => panic!("旧格式不应被识别为最新 OpenCode 数据库"),
            Err(error) => error,
        };
        assert!(error.contains("缺少会话、消息或片段表"));
    }

    #[test]
    fn 空数据库按无数据处理而不是格式错误() {
        let directory = tempdir().unwrap();
        let path = directory.path().join("opencode.db");
        // 安装后尚未使用的常见形态:0 字节空文件,没有任何表。
        std::fs::File::create(&path).unwrap();
        let source = Source {
            kind: "opencode",
            display_name: "OpenCode",
            root: path,
            format: SourceFormat::OpenCode,
            archived: false,
        };
        let parsed = parse_source(&source, &IndexCache::disabled()).unwrap();
        assert!(parsed.sessions.is_empty());
    }

    #[test]
    fn 指纹未变时整源复用缓存而库变化后失效() {
        let (directory, source) = fixture();
        let cache = IndexCache::open_at(&directory.path().join("cache.sqlite"));
        assert!(cached_source(&source, &cache).is_none());
        let parsed = parse_source(&source, &cache).unwrap();
        assert!(!parsed.sessions.is_empty());
        let cached = cached_source(&source, &cache).expect("指纹未变应命中整源缓存");
        assert_eq!(cached.sessions.len(), parsed.sessions.len());

        // 库文件变化(size/mtime 改变)后指纹失效,回到未命中。
        let database = directory.path().join("opencode.db");
        let connection = Connection::open(&database).unwrap();
        connection
            .execute(
                "insert into session values (?1, null, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![
                    "ses_new",
                    "/work/other",
                    "新会话",
                    "build",
                    json!({"id":"gpt-5","providerID":"openai","variant":"high"}).to_string(),
                    1_787_184_001_000_i64,
                    1_787_184_002_000_i64,
                ],
            )
            .unwrap();
        drop(connection);
        assert!(cached_source(&source, &cache).is_none());
        let reparsed = parse_source(&source, &cache).unwrap();
        assert_eq!(reparsed.sessions.len(), parsed.sessions.len() + 1);
    }

    #[test]
    fn wal_边车变化会让整源指纹失效() {
        let (directory, source) = fixture();
        let cache = IndexCache::open_at(&directory.path().join("cache.sqlite"));
        assert!(!parse_source(&source, &cache).unwrap().sessions.is_empty());
        assert!(cached_source(&source, &cache).is_some());

        // WAL 模式下源应用提交只追加 -wal 而不改主库：主库不动、
        // 只出现/更新 -wal 也必须视为变化，否则缓存会命中过期内容。
        let wal = directory.path().join("opencode.db-wal");
        std::fs::write(&wal, b"wal frames").unwrap();
        assert!(cached_source(&source, &cache).is_none());
    }

    #[test]
    fn kilo_支持_session_message_新表且双表并存不重复计数() {
        let directory = tempdir().unwrap();
        let db_path = directory.path().join("kilo.db");
        let connection = Connection::open(&db_path).unwrap();
        connection
            .execute_batch(
                "create table session (id text primary key, parent_id text, directory text, title text, agent text, model text, time_created integer, time_updated integer);
                 create table message (id text primary key, session_id text, time_created integer, data text);
                 create table part (id text primary key, message_id text, session_id text, time_created integer, data text);
                 create table session_message (id text primary key, session_id text, type text, seq integer, time_created integer, time_updated integer, data text);
                 create table session_part (session_id text, message_id text, ordinal integer, type text, call_id text, time_created integer, data text);",
            )
            .unwrap();
        // ses_both 同时存在于 legacy 和 session_message，仅应按新表计一次。
        connection
            .execute(
                "insert into session values ('ses_both', null, '/work/kilo', 'Kilo 新表会话', 'build', null, 1787184000000, 1787184005000)",
                [],
            )
            .unwrap();
        connection
            .execute(
                "insert into message values ('msg_old', 'ses_both', 1787184000000, ?1)",
                [json!({"role":"user","time":{"created":1787184000000_i64}}).to_string()],
            )
            .unwrap();
        connection
            .execute(
                "insert into part values ('prt_old', 'msg_old', 'ses_both', 1787184000000, ?1)",
                [json!({"type":"text","text":"旧表重复副本"}).to_string()],
            )
            .unwrap();
        connection
            .execute(
                "insert into session_message values ('msg_u1', 'ses_both', 'user', 1, 1787184001000, 1787184001000, ?1)",
                [json!({"text":"检查 Kilo v7.11 新表"}).to_string()],
            )
            .unwrap();
        connection
            .execute(
                "insert into session_message values ('msg_a1', 'ses_both', 'assistant', 2, 1787184002000, 1787184003000, ?1)",
                [json!({
                    "modelID": "claude-sonnet-4",
                    "tokens": {"input": 120, "output": 45, "reasoning": 15, "cache": {"read": 10, "write": 0}}
                }).to_string()],
            )
            .unwrap();
        connection
            .execute(
                "insert into session_part values ('ses_both', 'msg_a1', 0, 'text', null, 1787184002500, ?1)",
                [json!({"text":"已完成检查"}).to_string()],
            )
            .unwrap();
        // ses_legacy_only 仅存在于旧表，必须保留可读。
        connection
            .execute(
                "insert into session values ('ses_legacy_only', null, '/work/kilo', 'Kilo 旧表会话', 'build', null, 1787183000000, 1787183005000)",
                [],
            )
            .unwrap();
        connection
            .execute(
                "insert into message values ('msg_leg', 'ses_legacy_only', 1787183000000, ?1)",
                [json!({"role":"user","time":{"created":1787183000000_i64}}).to_string()],
            )
            .unwrap();
        connection
            .execute(
                "insert into part values ('prt_leg', 'msg_leg', 'ses_legacy_only', 1787183000000, ?1)",
                [json!({"type":"text","text":"仅旧表内容"}).to_string()],
            )
            .unwrap();
        drop(connection);

        let source = Source {
            kind: "kilo",
            display_name: "Kilo",
            root: db_path,
            format: SourceFormat::Kilo,
            archived: false,
        };
        let parsed = parse_source(&source, &IndexCache::disabled()).unwrap();
        assert_eq!(parsed.sessions.len(), 2);
        let both = parsed
            .sessions
            .iter()
            .find(|session| session.summary["id"] == "ses_both")
            .unwrap();
        assert_eq!(both.summary["message_count"], 2);
        assert_eq!(both.summary["input_tokens"], 120);
        assert_eq!(both.summary["output_tokens"], 60);
        assert!(both.search_text.contains("检查 Kilo v7.11 新表"));
        assert!(!both.search_text.contains("旧表重复副本"));
        assert_eq!(both.summary["resume_supported"], cfg!(unix));

        let legacy = parsed
            .sessions
            .iter()
            .find(|session| session.summary["id"] == "ses_legacy_only")
            .unwrap();
        assert_eq!(legacy.summary["message_count"], 1);
        assert!(legacy.search_text.contains("仅旧表内容"));
    }

    #[test]
    fn kilo_缺表时返回可理解错误() {
        let directory = tempdir().unwrap();
        let db_path = directory.path().join("kilo.db");
        let connection = Connection::open(&db_path).unwrap();
        connection
            .execute("create table unrelated (id text primary key)", [])
            .unwrap();
        drop(connection);

        let source = Source {
            kind: "kilo",
            display_name: "Kilo",
            root: db_path,
            format: SourceFormat::Kilo,
            archived: false,
        };
        let error = parse_source(&source, &IndexCache::disabled())
            .err()
            .expect("缺表应报错");
        assert!(error.contains("Kilo"));
        assert!(error.contains("session_message"));
    }

    #[test]
    fn kilo_v711_无_session_part_独立新库与混合库均可读且去重正确() {
        // 1) 新版独立库：仅有 session + session_message（无 session_part、无 message/part）
        let dir_new = tempdir().unwrap();
        let db_new = dir_new.path().join("kilo.db");
        let conn = Connection::open(&db_new).unwrap();
        conn.execute_batch(
            "create table session (id text primary key, parent_id text, directory text, title text, agent text, model text, time_created integer, time_updated integer);
             create table session_message (id text primary key, session_id text, type text, seq integer, time_created integer, time_updated integer, data text);",
        )
        .unwrap();
        conn.execute(
            "insert into session values ('ses_v2_only', null, '/work/kilo', 'Kilo v7.11 独立新库', 'build', null, 1787184000000, 1787184005000)",
            [],
        )
        .unwrap();
        conn.execute(
            "insert into session_message values ('m1', 'ses_v2_only', 'user', 1, 1787184001000, 1787184001000, ?1)",
            [json!({"text":"排查无 session_part 的新库"}).to_string()],
        )
        .unwrap();
        conn.execute(
            "insert into session_message values ('m2', 'ses_v2_only', 'assistant', 2, 1787184002000, 1787184003000, ?1)",
            [json!({
                "modelID": "claude-sonnet-4",
                "content": [
                    {"type": "reasoning", "text": "检查表结构"},
                    {"type": "text", "text": "已直接从 session_message 读取"}
                ],
                "tokens": {"input": 80, "output": 30, "reasoning": 10, "cache": {"read": 5, "write": 0}}
            })
            .to_string()],
        )
        .unwrap();
        drop(conn);

        let src_new = Source {
            kind: "kilo",
            display_name: "Kilo",
            root: db_new,
            format: SourceFormat::Kilo,
            archived: false,
        };
        let parsed_new = parse_source(&src_new, &IndexCache::disabled()).unwrap();
        assert_eq!(parsed_new.sessions.len(), 1);
        let s = &parsed_new.sessions[0];
        assert_eq!(s.summary["id"], "ses_v2_only");
        assert_eq!(s.summary["message_count"], 2);
        assert_eq!(s.summary["input_tokens"], 80);
        assert_eq!(s.summary["output_tokens"], 40);
        assert!(s.search_text.contains("排查无 session_part 的新库"));
        assert!(s.search_text.contains("已直接从 session_message 读取"));
        let detail_new = parse_detail(&src_new, &s.detail_locator).unwrap();
        assert_eq!(
            detail_new["conversation_messages"]
                .as_array()
                .unwrap()
                .len(),
            3
        );

        // 2) 混合库：session + message + part + session_message（无 session_part）
        let dir_mix = tempdir().unwrap();
        let db_mix = dir_mix.path().join("kilo.db");
        let conn = Connection::open(&db_mix).unwrap();
        conn.execute_batch(
            "create table session (id text primary key, parent_id text, directory text, title text, agent text, model text, time_created integer, time_updated integer);
             create table message (id text primary key, session_id text, time_created integer, data text);
             create table part (id text primary key, message_id text, session_id text, time_created integer, data text);
             create table session_message (id text primary key, session_id text, type text, seq integer, time_created integer, time_updated integer, data text);",
        )
        .unwrap();
        // 同 ID 同时存在旧表与新表：新表优先，不读旧表镜像。
        conn.execute(
            "insert into session values ('ses_mix', null, '/work/kilo', '混合会话', 'build', null, 1787184000000, 1787184005000)",
            [],
        )
        .unwrap();
        conn.execute(
            "insert into message values ('old_m', 'ses_mix', 1787184000000, ?1)",
            [json!({"role":"user","time":{"created":1787184000000_i64}}).to_string()],
        )
        .unwrap();
        conn.execute(
            "insert into part values ('old_p', 'old_m', 'ses_mix', 1787184000000, ?1)",
            [json!({"type":"text","text":"旧表镜像内容"}).to_string()],
        )
        .unwrap();
        conn.execute(
            "insert into session_message values ('new_m', 'ses_mix', 'user', 1, 1787184001000, 1787184001000, ?1)",
            [json!({"text":"新版主记录内容"}).to_string()],
        )
        .unwrap();
        // 仅存在于旧表的会话仍保留可读。
        conn.execute(
            "insert into session values ('ses_old', null, '/work/kilo', '纯旧会话', 'build', null, 1787183000000, 1787183005000)",
            [],
        )
        .unwrap();
        conn.execute(
            "insert into message values ('old_m2', 'ses_old', 1787183000000, ?1)",
            [json!({"role":"user","time":{"created":1787183000000_i64}}).to_string()],
        )
        .unwrap();
        conn.execute(
            "insert into part values ('old_p2', 'old_m2', 'ses_old', 1787183000000, ?1)",
            [json!({"type":"text","text":"仅旧表保留"}).to_string()],
        )
        .unwrap();
        drop(conn);

        let src_mix = Source {
            kind: "kilo",
            display_name: "Kilo",
            root: db_mix,
            format: SourceFormat::Kilo,
            archived: false,
        };
        let parsed_mix = parse_source(&src_mix, &IndexCache::disabled()).unwrap();
        assert_eq!(parsed_mix.sessions.len(), 2);
        let mix = parsed_mix
            .sessions
            .iter()
            .find(|item| item.summary["id"] == "ses_mix")
            .unwrap();
        assert_eq!(mix.summary["message_count"], 1);
        assert!(mix.search_text.contains("新版主记录内容"));
        assert!(!mix.search_text.contains("旧表镜像内容"));

        let old = parsed_mix
            .sessions
            .iter()
            .find(|item| item.summary["id"] == "ses_old")
            .unwrap();
        assert_eq!(old.summary["message_count"], 1);
        assert!(old.search_text.contains("仅旧表保留"));
    }
}
