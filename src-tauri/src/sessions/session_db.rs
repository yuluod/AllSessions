use super::helpers::sqlite_source_stamp;
use super::{HeadTail, Source, SourceFormat, qoder_db, zcode};
use crate::cache::IndexCache;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
};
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
    pub(super) database_path: PathBuf,
    pub(super) session_id: String,
    pub(super) content_fingerprint: String,
}

/// 整源缓存的键路径。
pub(super) fn cache_key(source: &Source) -> PathBuf {
    source.root.clone()
}

fn source_stamp(source: &Source) -> Option<String> {
    let stamp = sqlite_source_stamp(&source.root)?;
    // 桌面版现在保留不可读消息和工具文本，旧摘要需要重新索引。
    Some(if source.kind == "qoder_desktop" {
        format!("v2:{stamp}")
    } else {
        stamp
    })
}

/// 仅读缓存，指纹未命中返回 None。热启动路径使用。
pub(super) fn cached_source(source: &Source, cache: &IndexCache) -> Option<ParsedSource> {
    let path = cache_key(source);
    let stamp = source_stamp(source)?;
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
    let stamp = source_stamp(source);
    if let Some(stamp) = &stamp
        && let Some(cached) = cached_at(source, cache, &path, stamp)
    {
        return Ok(cached);
    }
    let parsed = match source.format {
        SourceFormat::QoderDb => qoder_db::parse_source(source)?,
        SourceFormat::ZCode => zcode::parse_source_uncached(source)?,
        _ => return Err("不支持的会话数据库类型".into()),
    };
    if let Some(stamp) = stamp
        && let Ok(payload) = serde_json::to_value(&parsed)
    {
        cache.put_source(source.kind, &path, &stamp, &payload);
    }
    Ok(parsed)
}

pub(super) fn finish_detail(
    mut summary: Value,
    messages: HeadTail<Value>,
    events: HeadTail<Value>,
) -> Result<Value, String> {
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

pub(super) fn visit_detail(
    source: &Source,
    locator: &DetailLocator,
    visitor: &mut dyn FnMut(&Value),
) -> Result<Value, String> {
    match source.format {
        SourceFormat::QoderDb => qoder_db::visit_detail(source, locator, visitor),
        SourceFormat::ZCode => zcode::visit_detail(source, locator, visitor),
        _ => Err("不支持的会话数据库类型".into()),
    }
}
