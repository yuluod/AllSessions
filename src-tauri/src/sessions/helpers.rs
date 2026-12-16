//! 跨模块共享的小工具:文本截断、筛选、分页、统计聚合与错误构造。
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::PathBuf;

use jiff::{Timestamp, tz::TimeZone};
use serde_json::{Value, json};

use crate::error::ApiError;

use super::json_fingerprint;
use super::{PAGE_LIMIT, Source, SourceFormat};

/// 诊断逐条原因的展示上限；剩余条数由前端按 error_count 差值提示。
const DIAGNOSTIC_ENTRY_LIMIT: usize = 20;

pub(crate) fn diagnostic_entries(errors: &BTreeMap<(PathBuf, String), String>) -> Value {
    errors
        .iter()
        .take(DIAGNOSTIC_ENTRY_LIMIT)
        .map(|((path, id), message)| json!({ "path": path.to_string_lossy(), "session_id": id, "message": message }))
        .collect::<Vec<_>>()
        .into()
}
pub(crate) fn search_fingerprint(
    summary: &Value,
    search_text: &str,
    stamps: &[String],
    content_fingerprint: Option<&str>,
) -> String {
    // 普通文件来源保留旧格式，避免追加 null 导致已有索引全部失效。
    match content_fingerprint {
        Some(content) => json_fingerprint(&json!([summary, search_text, stamps, content])),
        None => json_fingerprint(&json!([summary, search_text, stamps])),
    }
}
pub(crate) fn compact_title(text: &str, limit: usize) -> String {
    let line = text
        .lines()
        .find(|line| !line.trim().is_empty())
        .unwrap_or_default()
        .trim()
        .trim_start_matches('#')
        .trim_start_matches('>')
        .trim();
    compact(line, limit)
}
pub(crate) fn compact(text: &str, limit: usize) -> String {
    let normalized = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if normalized.chars().count() <= limit {
        normalized
    } else {
        normalized
            .chars()
            .take(limit.saturating_sub(3))
            .collect::<String>()
            + "..."
    }
}
pub(crate) fn is_synthetic_context(text: &str) -> bool {
    let value = text.trim_start().to_lowercase();
    [
        "<recommended_plugins",
        "<permissions instructions",
        "<app-context",
        "<collaboration_mode",
        "<environment_context",
        "<skills_instructions",
        "<apps_instructions",
        "<plugins_instructions",
        "# agents.md instructions",
        "# files mentioned by the user:",
    ]
    .iter()
    .any(|prefix| value.starts_with(prefix))
}
pub(crate) fn string_at(value: &Value, path: &[&str]) -> Option<String> {
    let mut current = value;
    for key in path {
        current = current.get(*key)?;
    }
    current.as_str().map(ToOwned::to_owned)
}
pub(crate) fn nullable_string(value: &str) -> Value {
    if value.is_empty() {
        Value::Null
    } else {
        Value::String(value.into())
    }
}
pub(crate) fn timestamp_of(summary: &Value) -> &str {
    summary["last_timestamp"]
        .as_str()
        .or_else(|| summary["timestamp"].as_str())
        .unwrap_or_default()
}
/// 时间戳的本地日期键（YYYY-MM-DD），与前端 localDateKey 使用同一规则，
/// 避免带 Z/偏移的 UTC 时间戳在非 UTC 时区被拆到错误的日期。
/// 无法按 RFC3339 解析时回退到字符串前 10 位。
pub(crate) fn local_date_key(timestamp: &str) -> Option<String> {
    timestamp
        .parse::<Timestamp>()
        .ok()
        .map(|parsed| {
            parsed
                .to_zoned_datetime(TimeZone::system())
                .strftime("%Y-%m-%d")
                .to_string()
        })
        .or_else(|| timestamp.get(..10).map(ToOwned::to_owned))
}
pub(crate) fn matches_filters(summary: &Value, query: &HashMap<String, String>) -> bool {
    if super::has_activity_range(query)
        && !super::activity::dates(summary)
            .iter()
            .any(|date| super::in_activity_range(date, query))
    {
        return false;
    }
    for (name, field) in [("provider", "model_provider"), ("cwd", "cwd")] {
        if let Some(expected) = query.get(name).filter(|value| !value.is_empty())
            && summary[field].as_str() != Some(expected)
        {
            return false;
        }
    }
    if let Some(expected) = query.get("source_kind").filter(|value| !value.is_empty()) {
        let kind = summary["source_kind"].as_str().unwrap_or_default();
        if !source_kind_matches(expected, kind) {
            return false;
        }
    }
    if let Some(date) = query.get("date").filter(|value| !value.is_empty()) {
        let Some(key) = local_date_key(timestamp_of(summary)) else {
            return false;
        };
        if !key.starts_with(date.as_str()) {
            return false;
        }
    }
    if summary["archived"] == true
        && summary["archive_source"] == "codex"
        && !bool_query(query, "show_codex_archived")
    {
        return false;
    }
    if summary["workspace"]["archived"] == true && !bool_query(query, "show_archived") {
        return false;
    }
    if summary["workspace"]["removed"] == true && !bool_query(query, "show_removed") {
        return false;
    }
    if bool_query(query, "favorite") && summary["workspace"]["favorite"] != true {
        return false;
    }
    if let Some(tag) = query.get("tag").filter(|value| !value.is_empty()) {
        let matches = summary["workspace"]["tags"]
            .as_array()
            .is_some_and(|tags| tags.iter().any(|value| value.as_str() == Some(tag)));
        if !matches {
            return false;
        }
    }
    !(summary["hidden"] == true && !bool_query(query, "show_hidden"))
}
/// 来源栏把归档 Codex 与 VS Code Copilot Chat 归入对应分组，
/// 筛选沿用同一口径，避免徽章计数与列表结果不一致。
fn source_kind_matches(filter: &str, kind: &str) -> bool {
    kind == filter
        || matches!(
            (filter, kind),
            ("codex", "codex_archived")
                | ("copilot", "vscode_copilot")
                | ("qoder", "qoder_cn")
                | ("qoder", "qoder_ide")
                | ("qoder", "qoder_desktop")
                | ("workbuddy", "workbuddy_ai")
        )
}

pub(crate) fn bool_query(query: &HashMap<String, String>, key: &str) -> bool {
    matches!(query.get(key).map(String::as_str), Some("1" | "true"))
}
pub(crate) fn paginate(
    sessions: Vec<Value>,
    query: &HashMap<String, String>,
    base: Value,
) -> Value {
    paginate_with(sessions, query, base, std::convert::identity)
}

pub(super) fn paginate_with<T: std::borrow::Borrow<Value>>(
    mut sessions: Vec<T>,
    query: &HashMap<String, String>,
    mut base: Value,
    materialize: impl Fn(T) -> Value,
) -> Value {
    if let Some(cursor) = query.get("cursor")
        && let Some(index) = sessions
            .iter()
            .position(|summary| summary.borrow()["_key"].as_str() == Some(cursor))
    {
        sessions = sessions.into_iter().skip(index + 1).collect();
    }
    let limit = query
        .get("limit")
        .and_then(|value| value.parse().ok())
        .unwrap_or(PAGE_LIMIT)
        .clamp(1, 200);
    let has_more = sessions.len() > limit;
    sessions.truncate(limit);
    let mut sessions = sessions.into_iter().map(materialize).collect::<Vec<_>>();
    // 用量账本只供聚合使用，列表和搜索结果沿用轻量摘要。
    for summary in &mut sessions {
        if let Some(object) = summary.as_object_mut() {
            object.remove("usage");
            object.remove("activity");
        }
    }
    let next = has_more
        .then(|| {
            sessions
                .last()
                .and_then(|summary| summary["_key"].as_str())
                .map(ToOwned::to_owned)
        })
        .flatten();
    if let Some(object) = base.as_object_mut() {
        object.insert("sessions".into(), Value::Array(sessions));
        object.insert("has_more".into(), Value::Bool(has_more));
        object.insert(
            "next_cursor".into(),
            next.map(Value::String).unwrap_or(Value::Null),
        );
    }
    base
}
#[cfg(test)]
pub(crate) fn search_query_matches(text: &str, query: &str) -> bool {
    let text = text.to_lowercase();
    query
        .to_lowercase()
        .split_whitespace()
        .all(|term| text.contains(term))
}
pub(crate) fn insert_string(target: &mut BTreeSet<String>, value: &Value) {
    if let Some(value) = value.as_str().filter(|value| !value.is_empty()) {
        target.insert(value.into());
    }
}
pub(crate) fn increment(target: &mut HashMap<String, u64>, value: &Value) {
    if let Some(value) = value.as_str().filter(|value| !value.is_empty()) {
        *target.entry(value.into()).or_default() += 1;
    }
}
pub(crate) fn count_values(values: HashMap<String, u64>, limit: usize) -> Vec<Value> {
    let mut values = values.into_iter().collect::<Vec<_>>();
    values.sort_by(|left, right| right.1.cmp(&left.1).then_with(|| left.0.cmp(&right.0)));
    values
        .into_iter()
        .take(limit)
        .map(|(label, count)| json!({ "label": label, "count": count }))
        .collect()
}
pub(crate) fn agent_kind(source_kind: &Value) -> Option<&str> {
    match source_kind.as_str()? {
        "codex_archived" => Some("codex"),
        "claude_code" | "claude_cowork" => Some("claude"),
        "vscode_copilot" => Some("copilot"),
        "qoder_cn" => Some("qoder"),
        "qoder_ide" => Some("qoder"),
        "qoder_desktop" => Some("qoder"),
        "workbuddy_ai" => Some("workbuddy"),
        value => Some(value),
    }
}

/// VS Code 打开 Copilot Chat 面板就会生成空会话文件；dsh 新建未开始的
/// 会话也只有注入的上下文；Air 里打开即弃或鉴权未过的线程同样没有
/// 正文；WorkBuddy 新建工作区后未发送提问时也只有元数据行。
/// 没有消息的占位会话不进入列表。
pub(crate) fn is_placeholder_session(source: &Source, summary: &Value) -> bool {
    matches!(
        source.format,
        SourceFormat::VsCodeCopilot
            | SourceFormat::DeepSeek
            | SourceFormat::JetBrainsAir
            | SourceFormat::WorkBuddy
            | SourceFormat::CodeBuddy
            | SourceFormat::Qoder
    ) && summary["message_count"].as_u64() == Some(0)
}
pub(crate) fn diagnostic_source_kind(kind: &str) -> &str {
    match kind {
        "claude_code" => "claude",
        "workbuddy_ai" => "workbuddy",
        value => value,
    }
}
/// 复合指纹：把一组文件的 size 与 mtime 累加成二元组，任一文件变化
/// 都会让缓存失效。用于元数据存放在相邻文件里的来源（Kimi/Copilot/Grok）。
pub(crate) fn mixed_stamp(paths: &[std::path::PathBuf]) -> (i64, i64) {
    let mut size = 0_i64;
    let mut modified = 0_i64;
    for path in paths {
        if let Ok(metadata) = std::fs::metadata(path) {
            size += i64::try_from(metadata.len()).unwrap_or(i64::MAX);
            modified += metadata
                .modified()
                .ok()
                .and_then(|value| value.duration_since(std::time::UNIX_EPOCH).ok())
                .and_then(|value| i64::try_from(value.as_nanos()).ok())
                .unwrap_or(0);
        }
    }
    (size, modified)
}

/// WAL 模式下提交可能只修改边车，缓存指纹需覆盖主库和 WAL。
pub(super) fn sqlite_source_stamp(path: &std::path::Path) -> Option<String> {
    use std::{fs, time::UNIX_EPOCH};

    let metadata = fs::metadata(path).ok()?;
    let modified = metadata.modified().ok()?.duration_since(UNIX_EPOCH).ok()?;
    let mut stamp = format!("{}:{}", metadata.len(), modified.as_nanos());
    let mut wal = path.as_os_str().to_os_string();
    wal.push("-wal");
    if let Ok(wal) = fs::metadata(&wal) {
        let modified = wal
            .modified()
            .ok()
            .and_then(|value| value.duration_since(UNIX_EPOCH).ok())
            .map(|value| value.as_nanos())
            .unwrap_or(0);
        stamp.push_str(&format!(":wal:{}:{}", wal.len(), modified));
    }
    Some(stamp)
}

pub(crate) fn scan_timestamp() -> String {
    Timestamp::now()
        .strftime("%Y-%m-%dT%H:%M:%S%.3fZ")
        .to_string()
}
pub(crate) fn read_only_source_error() -> ApiError {
    ApiError::new(
        ApiError::READ_ONLY_SOURCE,
        "该来源当前为只读模式；请在原 Agent 中删除会话",
    )
}

pub(crate) fn error_text(error: impl std::fmt::Display) -> String {
    error.to_string()
}
