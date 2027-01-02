use super::session_db::{self, DetailLocator, ParsedSession, ParsedSource};
use super::{
    DETAIL_EVENT_LIMIT, DETAIL_MESSAGE_LIMIT, HeadTail, ParseState, SEARCH_TEXT_LIMIT, Source,
    append_limited, attach_message_key, message_value, summary_search_text, timestamp_from_millis,
    truncate_message,
};
use rusqlite::{Connection, OpenFlags, Row};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeSet, HashSet},
    time::Duration,
};

fn readable(row: &Row<'_>, index: usize) -> rusqlite::Result<String> {
    let rusqlite::types::ValueRef::Text(bytes) = row.get_ref(index)? else {
        return Ok(String::new());
    };
    let Ok(text) = std::str::from_utf8(bytes) else {
        return Ok(String::new());
    };
    let text = text.trim();
    // 部分版本的正文是编码后的密文，避免将其写入摘要、索引或导出。
    if text.contains('\0')
        || (text.len() >= 80
            && text
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"+/=_-\r\n".contains(&b)))
    {
        return Ok(String::new());
    }
    Ok(text.to_owned())
}
fn timestamp(ms: i64) -> String {
    if ms <= 0 {
        String::new()
    } else {
        timestamp_from_millis(ms).unwrap_or_default()
    }
}
struct Entry {
    request: String,
    id: String,
    role: String,
    text: String,
    time: i64,
    record: bool,
    attachments: Option<Value>,
}

// 仅识别消息正文中的内嵌图片，不读取外部地址、路径或工具参数。
fn blocks(value: &Value) -> &Value {
    if value.is_array() {
        value
    } else {
        value
            .get("parts")
            .or_else(|| value.get("content"))
            .unwrap_or(value)
    }
}

// 识别图片与允许预览是两个条件。即使没有可预览的附件，也不能回显原始图片结构。
fn images(value: &Value, id: &Value) -> Option<Value> {
    let parts = blocks(value);
    let mut attachments = super::image_attachments(parts, &[])?;
    let fingerprint = super::json_fingerprint(parts);
    attachments.as_array_mut()?.retain_mut(|item| {
        let locator = &mut item["locator"];
        let Ok(block) = super::attachment::value_at_path(parts, &locator["path"]) else {
            return false;
        };
        if ![
            &block["url"],
            &block["image_url"],
            &block["image_url"]["url"],
            &block["imageUrl"]["url"],
        ]
        .iter()
        .any(|url| {
            url.as_str()
                .is_some_and(super::attachment::is_image_data_url)
        }) && !block["source"]["data"].is_string()
            && !block["data"].is_string()
            && !block["inlineData"]["data"].is_string()
            && !block["inline_data"]["data"].is_string()
        {
            return false;
        }
        locator["row_id"] = id.clone();
        locator["record_fingerprint"] = json!(fingerprint);
        true
    });
    Some(attachments)
}

fn has_images(attachments: &Value) -> bool {
    attachments
        .as_array()
        .is_some_and(|items| !items.is_empty())
}

fn ide_content(raw: String, id: &str) -> (String, Option<Value>) {
    if (raw.starts_with('[') || raw.starts_with('{'))
        && let Ok(value) = serde_json::from_str::<Value>(&raw)
        && let Some(attachments) = images(&value, &json!(id))
    {
        let text = blocks(&value)
            .as_array()
            .into_iter()
            .flatten()
            .filter(|part| part["type"] == "text")
            .filter_map(|part| part["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n");
        return (
            if text.trim().is_empty() {
                "[image]".into()
            } else {
                text
            },
            has_images(&attachments).then_some(attachments),
        );
    }
    (raw, None)
}

#[cfg(test)]
#[test]
fn 回归_不可预览图片不将原始结构写入正文() {
    for raw in [
        r#"[{"type":"image_url","image_url":{"url":"https://example.invalid/private"}}]"#,
        r#"{"type":"image","path":"private.png"}"#,
        r#"{"parts":[{"type":"image","source":{"url":"private"}}]}"#,
    ] {
        let (text, attachments) = ide_content(raw.into(), "id");
        assert_eq!(text, "[image]");
        assert!(attachments.is_none());
    }
    let raw = r#"[{"type":"text","text":"说明"},{"type":"image","path":"private.png"}]"#;
    assert_eq!(ide_content(raw.into(), "id").0, "说明");
    let plain = r#"{"example":123}"#;
    assert_eq!(ide_content(plain.into(), "id").0, plain);
}

pub(super) fn read_attachment(
    source: &Source,
    locator: &DetailLocator,
    request: &Value,
) -> Result<Value, String> {
    use super::attachment;
    let db = Connection::open_with_flags(&source.root, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(super::error_text)?;
    let id = &request["row_id"];
    let raw: String = if source.kind == "qoder_desktop" {
        db.query_row(
            "SELECT payload_json FROM chat_session_messages JOIN chat_sessions USING(session_id)
            WHERE session_id=?1 AND sequence=?2 AND deleted_at IS NULL AND registration_json IS NULL
            AND session_kind='standard' AND coalesce(payload_schema_version,1) IN (1,2)",
            rusqlite::params![
                locator.session_id,
                id.as_i64().ok_or("缺少 Qoder 消息序号")?
            ],
            |row| row.get(0),
        )
    } else {
        db.query_row(
            "SELECT content FROM chat_message WHERE session_id=?1 AND id=?2",
            rusqlite::params![
                locator.session_id,
                id.as_str().ok_or("缺少 Qoder 消息编号")?
            ],
            |row| row.get(0),
        )
    }
    .map_err(super::error_text)?;
    let value: Value = serde_json::from_str(&raw).map_err(super::error_text)?;
    let block = attachment::located_block(blocks(&value), request)?;
    attachment::image_value_from_block(block, attachment::MAX_IMAGE_BYTES)
}

fn desktop_entry(row: &Row<'_>) -> rusqlite::Result<Option<Entry>> {
    // 只在消息行内降级，预编译、遍历和缺列等数据库错误仍向上传递。
    let version = match row.get_ref(6)? {
        rusqlite::types::ValueRef::Null => 1,
        value => value.as_i64().unwrap_or_default(),
    };
    let payload = match (version, row.get_ref(4)?) {
        (1 | 2, rusqlite::types::ValueRef::Text(raw)) => serde_json::from_slice::<Value>(raw)
            .ok()
            .filter(Value::is_object),
        _ => None,
    };
    let envelope_role = row.get_ref(3)?.as_str().ok();
    let role = match (version, &payload) {
        (1, Some(value)) => value["role"].as_str(),
        _ => envelope_role,
    };
    let role = match role {
        Some(role @ ("user" | "assistant" | "system" | "tool")) => role,
        Some(_) if payload.is_some() => return Ok(None),
        _ => "system",
    };
    let text = match &payload {
        Some(value) => match value["parts"].as_array() {
            Some(parts) if !parts.is_empty() => parts
                .iter()
                .filter(|part| part["type"] == "text")
                .filter_map(|part| part["text"].as_str())
                .collect::<Vec<_>>()
                .join("\n"),
            _ if version == 1 => value["text"].as_str().unwrap_or_default().to_owned(),
            _ => String::new(),
        },
        None => String::new(),
    };
    let sequence = row.get_ref(7)?.as_i64().unwrap_or_default();
    let attachments = payload
        .as_ref()
        .and_then(|value| images(value, &json!(sequence)))
        .filter(has_images);
    let text = if payload.is_some() && text.trim().is_empty() {
        if attachments.is_none() {
            return Ok(None);
        }
        "[image]".to_owned()
    } else {
        text
    };
    Ok(Some(Entry {
        attachments,
        request: row.get_ref(1)?.as_str().unwrap_or_default().to_owned(),
        id: row
            .get_ref(2)?
            .as_str()
            .map(str::to_owned)
            .unwrap_or_else(|_| format!("sequence:{sequence}")),
        role: role.to_owned(),
        text,
        time: row.get_ref(5)?.as_i64().unwrap_or_default(),
        record: false,
    }))
}

fn read_sessions(
    source: &Source,
    only: Option<&str>,
    mut accept: impl FnMut(ParseState, Vec<Entry>, bool),
) -> rusqlite::Result<()> {
    let mut db = Connection::open_with_flags(
        &source.root,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    db.busy_timeout(Duration::from_secs(2))?;
    let tx = db.transaction()?;
    if !tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table')",
        [],
        |row| row.get::<_, bool>(0),
    )? {
        return Ok(());
    }
    let filter = if only.is_some() {
        "WHERE session_id=?1"
    } else {
        ""
    };
    let desktop = source.kind == "qoder_desktop";
    // 两种库各自只读必要字段。按会话排序，一次只保留一组正文。
    let (session_sql, entry_sql) = if desktop {
        (format!("SELECT session_id,title,cwd,created_at,updated_at,archived
                  FROM chat_sessions WHERE deleted_at IS NULL AND registration_json IS NULL
                  AND session_kind='standard' {} ORDER BY session_id",
                 if only.is_some(){"AND session_id=?1"}else{""}),
        format!("SELECT session_id,turn_id,message_id,role,payload_json,created_at,payload_schema_version,sequence
                 FROM chat_session_messages {filter} ORDER BY session_id,sequence"))
    } else {
        (format!("SELECT session_id,session_title,project_uri,gmt_create,gmt_modified,0
                  FROM chat_session {filter} ORDER BY session_id"),
         format!("SELECT session_id,request_id,id,role,content,gmt_create,NULL,NULL,0
                  FROM chat_message {filter}
                  UNION ALL SELECT session_id,request_id,'question','user',question,gmt_create,answer,gmt_modified,1
                  FROM chat_record {filter} ORDER BY 1,6,3"))
    };
    let mut sessions = tx.prepare(&session_sql)?;
    let mut rows = sessions.query(rusqlite::params_from_iter(only))?;
    let mut entries = tx.prepare(&entry_sql)?;
    let mut messages = entries.query(rusqlite::params_from_iter(only))?;
    let mut next = messages.next()?;
    while let Some(row) = rows.next()? {
        let mut state = ParseState::new(&source.root);
        let Ok(id) = row.get_ref(0)?.as_str() else {
            continue;
        };
        state.id = id.to_owned();
        if state.id.is_empty() {
            continue;
        }
        state.custom_title = readable(row, 1)?;
        let uri = readable(row, 2)?;
        state.cwd = url::Url::parse(&uri)
            .ok()
            .and_then(|url| url.to_file_path().ok())
            .map(|path| path.to_string_lossy().into_owned())
            .unwrap_or(uri);
        state.timestamp = timestamp(row.get_ref(3)?.as_i64().unwrap_or_default());
        state.last_timestamp = timestamp(row.get_ref(4)?.as_i64().unwrap_or_default());
        state.originator = source.kind.into();
        let mut parts = Vec::new();
        while let Some(item) = next {
            let id = item.get_ref(0)?.as_str().unwrap_or_default();
            if id > state.id.as_str() {
                break;
            }
            if id == state.id && desktop {
                if let Some(entry) = desktop_entry(item)? {
                    parts.push(entry)
                }
            } else if id == state.id {
                let record = item.get::<_, bool>(8)?;
                let request = item.get::<_, Option<String>>(1)?.unwrap_or_default();
                let time = item.get::<_, Option<i64>>(5)?.unwrap_or_default();
                let role = item
                    .get::<_, Option<String>>(3)?
                    .unwrap_or_default()
                    .to_ascii_lowercase();
                if matches!(role.as_str(), "user" | "assistant" | "system" | "tool") {
                    let id: String = item.get(2)?;
                    let raw = readable(item, 4)?;
                    let (text, attachments) = ide_content(raw, &id);
                    parts.push(Entry {
                        request: request.clone(),
                        id,
                        role,
                        text,
                        attachments: if record { None } else { attachments },
                        time,
                        record,
                    });
                }
                if record {
                    parts.push(Entry {
                        request,
                        id: "answer".into(),
                        attachments: None,
                        role: "assistant".into(),
                        text: ide_content(readable(item, 6)?, "answer").0,
                        time: item.get::<_, Option<i64>>(7)?.unwrap_or(time).max(time),
                        record,
                    });
                }
            }
            next = messages.next()?;
        }
        accept(
            state,
            parts,
            row.get_ref(5)?.as_i64().unwrap_or_default() != 0,
        );
    }
    Ok(())
}

fn aggregate(
    source: &Source,
    state: &mut ParseState,
    mut parts: Vec<Entry>,
    archived: bool,
    mut visit: impl FnMut(Value),
) -> ParsedSession {
    // 同一请求的多个助手片段均保留，仅在该角色没有可读消息时补录问答。
    let mut present = HashSet::new();
    let mut fallback = HashSet::new();
    let desktop = source.kind == "qoder_desktop";
    if !desktop {
        for entry in &parts {
            if !entry.text.is_empty() && !entry.request.is_empty() {
                let key = (entry.request.clone(), entry.role.clone());
                if entry.record {
                    fallback.insert(key);
                } else {
                    present.insert(key);
                }
            }
        }
        parts.sort_by_key(|p| {
            (
                p.time,
                match p.role.as_str() {
                    "user" => 0,
                    "assistant" if p.record => 2,
                    _ => 1,
                },
            )
        });
    }
    let mut hash = Sha256::new();
    for part in parts {
        let key = (part.request.clone(), part.role.clone());
        let hidden = part.text.is_empty();
        if (part.record && (hidden || present.contains(&key)))
            || (hidden && (fallback.contains(&key) || present.contains(&key)))
        {
            continue;
        }
        let text = if hidden {
            "[正文不可用]"
        } else {
            &part.text
        };
        let kind = if desktop {
            "chat_session_messages"
        } else if part.record {
            "chat_record"
        } else {
            "chat_message"
        };
        state.event_count += 1;
        let message = message_value(&part.role, text, &timestamp(part.time), kind, "", false);
        if let Some(mut message) = state.accept_message(message) {
            if let Some(attachments) = part.attachments {
                message["attachments"] = attachments;
            }
            attach_message_key(
                &mut message,
                json!({"source_kind":source.kind,"session_id":state.id,"request_id":part.request,"message_id":part.id,"role":part.role}),
            );
            hash.update(message.to_string().as_bytes());
            visit(message);
        }
    }
    let mut summary = state.summary(&source.root, source);
    summary["source"] = json!(if desktop { "desktop" } else { "ide" });
    summary["archived"] = json!(archived);
    summary["source_read_only"] = json!(true);
    let mut search_text = summary_search_text(&summary);
    append_limited(&mut search_text, &[&state.search_text], SEARCH_TEXT_LIMIT);
    ParsedSession {
        summary,
        search_text,
        path: source.root.clone(),
        detail_locator: DetailLocator {
            database_path: source.root.clone(),
            session_id: state.id.clone(),
            content_fingerprint: hash
                .finalize()
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect(),
        },
    }
}
pub(super) fn parse_source(source: &Source) -> Result<ParsedSource, String> {
    let mut sessions = Vec::new();
    read_sessions(source, None, |mut state, parts, archived| {
        sessions.push(aggregate(source, &mut state, parts, archived, |_| {}));
    })
    .map_err(|e| format!("无法读取 {} 会话库：{e}", source.display_name))?;
    Ok(ParsedSource {
        sessions,
        active_paths: BTreeSet::from([source.root.to_string_lossy().into_owned()]),
    })
}
pub(super) fn visit_detail(
    source: &Source,
    locator: &DetailLocator,
    visitor: &mut dyn FnMut(&Value),
) -> Result<Value, String> {
    let mut messages = HeadTail::new(DETAIL_MESSAGE_LIMIT);
    let mut events = HeadTail::new(DETAIL_EVENT_LIMIT);
    let mut summary = None;
    read_sessions(
        source,
        Some(&locator.session_id),
        |mut state, parts, archived| {
            let session = aggregate(source, &mut state, parts, archived, |mut value| {
                visitor(&value);
                truncate_message(&mut value);
                events.push(json!({
                    "line_number":null,
                    "timestamp":value["timestamp"],
                    "type":value["source_type"],
                    "payload":value
                }));
                messages.push(value);
            });
            summary = Some(session.summary);
        },
    )
    .map_err(|e| format!("无法读取 {} 详情：{e}", source.display_name))?;
    session_db::finish_detail(summary.ok_or("Qoder 会话已不存在")?, messages, events)
}
