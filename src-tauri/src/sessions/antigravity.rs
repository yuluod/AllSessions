//! Antigravity 本地会话适配器（只读），覆盖桌面版/IDE（`~/.gemini/antigravity`）与
//! CLI（`~/.gemini/antigravity-cli`）两套同构目录布局。
//!
//! 数据来源按两级策略读取，不触碰加密的 `conversations/*.pb` 与内部 protobuf 轨迹库：
//! 1. **主路径（新版富详情）**：`brain/<conversation-id>/.system_generated/logs/transcript_full.jsonl`
//!    （缺失时回退同目录 `transcript.jsonl`）。逐行流式解析 `USER_INPUT`、`PLANNER_RESPONSE`
//!    （思考、正文、工具调用及模型 token 用量）与 `GENERIC`（工具结果），并用
//!    `conversation_summaries.db` 补充标题、工作区路径与父子会话关系。
//! 2. **回退路径（历史会话）**：无 `transcript*.jsonl` 时，从 `conversation_summaries.db` 的
//!    `conversation_summaries` 表与 `conversations_fts`（FTS5）分块还原标题、时间、工作区、
//!    搜索正文与基础问答消息；无 FTS 正文但有 `preview` 时保留摘要消息；既无正文又无预览的
//!    空占位会话不进入列表。
//!
//! 来源整体只读，不生成 `_delete_ref`。

use std::{
    cmp::Ordering,
    collections::{BTreeMap, BTreeSet, VecDeque},
    fs::{self, File},
    io::{BufRead, BufReader},
    path::{Component, Path, PathBuf},
    str::FromStr,
    time::Duration,
};

use jiff::Timestamp;
use rusqlite::{Connection, OpenFlags, Row};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::{
    DETAIL_EVENT_LIMIT, DETAIL_MESSAGE_LIMIT, HeadTail, ParseState, SEARCH_TEXT_LIMIT, Source,
    append_limited, attach_attachment_locator, attach_message_key, compact_title, error_text,
    json_fingerprint, message_value, summary_search_text, truncate_message,
};
use crate::cache::IndexCache;

const SUMMARIES_DB: &str = "conversation_summaries.db";
const TRANSCRIPT_FULL: &str = "transcript_full.jsonl";
const TRANSCRIPT_COMPACT: &str = "transcript.jsonl";
const RAW_PAYLOAD_LIMIT: usize = 10_000;
const SOURCE_STAMP_VERSION: &str = "antigravity-v5";
/// 整源刷新单次扫描 `conversations_fts` 时的有界上限，避免异常巨库撑爆内存。
const FTS_SCAN_TOTAL_CHUNKS_LIMIT: usize = 16_384;
const FTS_SCAN_SESSION_CHUNKS_LIMIT: usize = 512;

type ScanError = (PathBuf, String, String);

pub(super) struct ParsedSource {
    pub sessions: Vec<ParsedSession>,
    pub active_paths: BTreeSet<String>,
    pub errors: Vec<ScanError>,
}

#[derive(Serialize, Deserialize)]
pub(super) struct ParsedSession {
    pub summary: Value,
    pub search_text: String,
    pub path: PathBuf,
    pub detail_locator: DetailLocator,
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub(crate) struct SummaryMeta {
    pub title: String,
    pub preview: String,
    pub cwd: String,
    pub last_modified_time: String,
    pub last_user_input_time: String,
    pub parent_session_id: String,
    pub nesting_depth: i64,
    pub source: String,
    pub step_count: i64,
}

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct DetailLocator {
    root: PathBuf,
    conversation_id: String,
    pub(super) transcript_path: Option<PathBuf>,
    database_path: Option<PathBuf>,
    metadata: SummaryMeta,
    pub(super) content_fingerprint: String,
}

#[derive(Serialize, Deserialize)]
struct CachedSource {
    sessions: Vec<ParsedSession>,
    active_paths: BTreeSet<String>,
}

#[derive(Serialize)]
struct CachedSourceRef<'a> {
    sessions: &'a [ParsedSession],
    active_paths: &'a BTreeSet<String>,
}

struct FtsChunk {
    chunk_index: i64,
    user_body: String,
    agent_body: String,
    last_step_created_at: String,
    last_modified_time: String,
    workspace: String,
    title: String,
}

#[derive(Default)]
struct FtsSummary {
    chunks: Vec<FtsChunk>,
    hash: Sha256,
}

pub(super) fn default_roots(home: &Path) -> Vec<PathBuf> {
    let gemini = home.join(".gemini");
    vec![gemini.join("antigravity"), gemini.join("antigravity-cli")]
}

/// 监听事件过滤：匹配 `conversation_summaries.db`（及 `-wal`，排除 `-shm` 以免
/// 只读连接触发自我刷新）与 `brain/<id>/.system_generated/logs/transcript*.jsonl`。
pub(super) fn matches_path(root: &Path, path: &Path) -> bool {
    let Ok(relative) = path.strip_prefix(root) else {
        return false;
    };
    let parts = relative
        .components()
        .filter_map(|component| match component {
            Component::Normal(name) => name.to_str(),
            _ => None,
        })
        .collect::<Vec<_>>();
    match parts.as_slice() {
        [name] => *name == SUMMARIES_DB || *name == format!("{SUMMARIES_DB}-wal"),
        ["brain", id, ".system_generated", "logs", file] => {
            !id.is_empty() && matches!(*file, TRANSCRIPT_FULL | TRANSCRIPT_COMPACT)
        }
        _ => false,
    }
}

/// 逐层校验路径位于 root 内且不经过任何符号链接。
fn validate_within_root(root: &Path, path: &Path) -> Result<(), String> {
    let relative = path
        .strip_prefix(root)
        .map_err(|_| "Antigravity 会话路径越界".to_string())?;
    let mut current = root.to_path_buf();
    for component in relative.components() {
        let Component::Normal(segment) = component else {
            return Err("Antigravity 会话路径无效".into());
        };
        current.push(segment);
        let metadata = fs::symlink_metadata(&current).map_err(error_text)?;
        if metadata.file_type().is_symlink() {
            return Err("Antigravity 会话路径不能包含符号链接".into());
        }
    }
    Ok(())
}

fn open_database(path: &Path) -> Result<Connection, String> {
    let connection = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|error| {
        format!(
            "无法只读打开 Antigravity 索引库（{}）：{error}",
            path.display()
        )
    })?;
    connection
        .busy_timeout(Duration::from_secs(2))
        .map_err(|error| format!("无法配置 Antigravity 索引库读取超时：{error}"))?;
    Ok(connection)
}

fn table_exists(connection: &Connection, table: &str) -> Result<bool, String> {
    connection
        .query_row(
            "select count(*) from sqlite_master where type = 'table' and name = ?1",
            [table],
            |row| row.get::<_, i64>(0),
        )
        .map(|count| count > 0)
        .map_err(|error| format!("无法检查 Antigravity 索引库表 {table}：{error}"))
}

fn existing_columns(connection: &Connection, table: &str) -> Result<BTreeSet<String>, String> {
    let mut columns = BTreeSet::new();
    let mut statement = connection
        .prepare(&format!("pragma table_info({table})"))
        .map_err(|error| format!("无法检查 Antigravity 表 {table} 列结构：{error}"))?;
    let mut rows = statement
        .query([])
        .map_err(|error| format!("无法读取 Antigravity 表 {table} 列结构：{error}"))?;
    while let Some(row) = rows
        .next()
        .map_err(|error| format!("遍历 Antigravity 表 {table} 列结构失败：{error}"))?
    {
        if let Ok(name) = row.get::<_, String>(1) {
            columns.insert(name);
        }
    }
    Ok(columns)
}

/// 按 RFC 3339 真实时间点比较；处理同秒亚秒差异与时区偏移，无法解析时回退词典序。
fn compare_timestamps(left: &str, right: &str) -> Ordering {
    match (Timestamp::from_str(left), Timestamp::from_str(right)) {
        (Ok(a), Ok(b)) => a.cmp(&b),
        _ => left.cmp(right),
    }
}

/// 统一维护会话的最早与最晚时间戳，避免乱序记录让末次活动时间倒退。
fn update_time_bounds(first: &mut String, last: &mut String, candidate: &str) {
    if candidate.is_empty() {
        return;
    }
    if first.is_empty() || compare_timestamps(candidate, first) == Ordering::Less {
        *first = candidate.to_string();
    }
    if last.is_empty() || compare_timestamps(candidate, last) == Ordering::Greater {
        *last = candidate.to_string();
    }
}

/// 将 SQLite 常见的 `YYYY-MM-DD HH:MM:SS(.ffffff)+00:00` 归一化为 RFC 3339，
/// 确保与 AllSessions 的时间戳排序和本地日期切片一致。
fn normalize_timestamp(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let bytes = trimmed.as_bytes();
    let mut normalized = if bytes.len() >= 19
        && bytes[4] == b'-'
        && bytes[7] == b'-'
        && bytes[10] == b' '
        && bytes[13] == b':'
    {
        format!("{}T{}", &trimmed[..10], &trimmed[11..])
    } else {
        trimmed.to_string()
    };
    if let Some(prefix) = normalized.strip_suffix("+00:00") {
        normalized = format!("{prefix}Z");
    }
    normalized
}

fn percent_decode(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%'
            && index + 2 < bytes.len()
            && let (Some(high), Some(low)) = (
                (bytes[index + 1] as char).to_digit(16),
                (bytes[index + 2] as char).to_digit(16),
            )
        {
            decoded.push(((high << 4) | low) as u8);
            index += 3;
            continue;
        }
        decoded.push(bytes[index]);
        index += 1;
    }
    String::from_utf8(decoded).unwrap_or_else(|_| raw.to_string())
}

/// 将 `file:///Users/foo/project` 或 `file:///C:/foo` 解码为本地路径；非 file URI 原样返回。
fn decode_file_uri(uri: &str) -> String {
    let trimmed = uri.trim();
    let Some(rest) = trimmed
        .strip_prefix("file://localhost")
        .or_else(|| trimmed.strip_prefix("file://"))
    else {
        return trimmed.to_string();
    };
    let decoded = percent_decode(rest);
    let bytes = decoded.as_bytes();
    if bytes.len() >= 3 && bytes[0] == b'/' && bytes[1].is_ascii_alphabetic() && bytes[2] == b':' {
        decoded[1..].to_string()
    } else {
        decoded
    }
}

fn extract_workspace_cwd(raw_uris: &str) -> String {
    let trimmed = raw_uris.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if let Ok(Value::Array(items)) = serde_json::from_str::<Value>(trimmed) {
        for item in items {
            if let Some(uri) = item.as_str().filter(|value| !value.trim().is_empty()) {
                return decode_file_uri(uri);
            }
        }
    }
    if trimmed.starts_with("file://") {
        return decode_file_uri(trimmed);
    }
    String::new()
}

fn load_summary_metadata(connection: &Connection) -> Result<BTreeMap<String, SummaryMeta>, String> {
    if !table_exists(connection, "conversation_summaries")? {
        return Ok(BTreeMap::new());
    }
    let columns = existing_columns(connection, "conversation_summaries")?;
    if !columns.contains("conversation_id") {
        return Ok(BTreeMap::new());
    }
    let col = |name: &str| {
        if columns.contains(name) {
            name.to_string()
        } else {
            "null".to_string()
        }
    };
    let sql = format!(
        "select conversation_id, {title}, {preview}, {workspace_uris}, {last_modified_time}, \
         {last_user_input_time}, {parent_conversation_id}, {nesting_depth}, {source}, {step_count} \
         from conversation_summaries",
        title = col("title"),
        preview = col("preview"),
        workspace_uris = col("workspace_uris"),
        last_modified_time = col("last_modified_time"),
        last_user_input_time = col("last_user_input_time"),
        parent_conversation_id = col("parent_conversation_id"),
        nesting_depth = col("nesting_depth"),
        source = col("source"),
        step_count = col("step_count"),
    );
    let mut statement = connection
        .prepare(&sql)
        .map_err(|error| format!("无法查询 conversation_summaries：{error}"))?;
    let mut rows = statement
        .query([])
        .map_err(|error| format!("无法读取 conversation_summaries：{error}"))?;
    let mut result = BTreeMap::new();
    while let Some(row) = rows
        .next()
        .map_err(|error| format!("遍历 conversation_summaries 失败：{error}"))?
    {
        let id = row.get::<_, String>(0).unwrap_or_default();
        if id.trim().is_empty() {
            continue;
        }
        let workspace_raw = row
            .get::<_, Option<String>>(3)
            .unwrap_or_default()
            .unwrap_or_default();
        result.insert(
            id,
            SummaryMeta {
                title: row
                    .get::<_, Option<String>>(1)
                    .unwrap_or_default()
                    .unwrap_or_default(),
                preview: row
                    .get::<_, Option<String>>(2)
                    .unwrap_or_default()
                    .unwrap_or_default(),
                cwd: extract_workspace_cwd(&workspace_raw),
                last_modified_time: normalize_timestamp(
                    &row.get::<_, Option<String>>(4)
                        .unwrap_or_default()
                        .unwrap_or_default(),
                ),
                last_user_input_time: normalize_timestamp(
                    &row.get::<_, Option<String>>(5)
                        .unwrap_or_default()
                        .unwrap_or_default(),
                ),
                parent_session_id: row
                    .get::<_, Option<String>>(6)
                    .unwrap_or_default()
                    .unwrap_or_default(),
                nesting_depth: row
                    .get::<_, Option<i64>>(7)
                    .unwrap_or_default()
                    .unwrap_or_default(),
                source: row
                    .get::<_, Option<String>>(8)
                    .unwrap_or_default()
                    .unwrap_or_default(),
                step_count: row
                    .get::<_, Option<i64>>(9)
                    .unwrap_or_default()
                    .unwrap_or_default(),
            },
        );
    }
    Ok(result)
}

fn visit_fts_chunks(
    connection: &Connection,
    conversation_id: &str,
    visit: &mut dyn FnMut(&FtsChunk),
) -> Result<(), String> {
    if !table_exists(connection, "conversations_fts")? {
        return Ok(());
    }
    let columns = existing_columns(connection, "conversations_fts")?;
    if !columns.contains("conversation_id") {
        return Ok(());
    }
    let col = |name: &str| {
        if columns.contains(name) {
            name.to_string()
        } else {
            "null".to_string()
        }
    };
    let order = if columns.contains("chunk_index") {
        "order by cast(chunk_index as integer) asc"
    } else {
        ""
    };
    let sql = format!(
        "select {chunk_index}, {user_body}, {agent_body}, {last_step_created_at}, \
         {last_modified_time}, {workspace}, {title} \
         from conversations_fts where conversation_id = ?1 {order}",
        chunk_index = col("chunk_index"),
        user_body = col("user_body"),
        agent_body = col("agent_body"),
        last_step_created_at = col("last_step_created_at"),
        last_modified_time = col("last_modified_time"),
        workspace = col("workspace"),
        title = col("title"),
    );
    let mut statement = connection
        .prepare(&sql)
        .map_err(|error| format!("无法查询 conversations_fts：{error}"))?;
    let mut rows = statement
        .query([conversation_id])
        .map_err(|error| format!("无法读取 conversations_fts：{error}"))?;
    while let Some(row) = rows
        .next()
        .map_err(|error| format!("遍历 conversations_fts 失败：{error}"))?
    {
        crate::request_control::check()?;
        visit(&fts_chunk_from_row(row));
    }
    Ok(())
}

/// 整源扫描只保留有限的摘要分块，但为每个会话计算覆盖全部分块的指纹。
fn load_all_fts_chunks(
    connection: &Connection,
    needed_ids: &BTreeSet<String>,
) -> Result<BTreeMap<String, FtsSummary>, String> {
    if needed_ids.is_empty() || !table_exists(connection, "conversations_fts")? {
        return Ok(BTreeMap::new());
    }
    let columns = existing_columns(connection, "conversations_fts")?;
    if !columns.contains("conversation_id") {
        return Ok(BTreeMap::new());
    }
    let col = |name: &str| {
        if columns.contains(name) {
            name.to_string()
        } else {
            "null".to_string()
        }
    };
    let sql = format!(
        "select {chunk_index}, {user_body}, {agent_body}, {last_step_created_at}, \
         {last_modified_time}, {workspace}, {title}, conversation_id \
         from conversations_fts order by rowid",
        chunk_index = col("chunk_index"),
        user_body = col("user_body"),
        agent_body = col("agent_body"),
        last_step_created_at = col("last_step_created_at"),
        last_modified_time = col("last_modified_time"),
        workspace = col("workspace"),
        title = col("title"),
    );
    let mut statement = connection
        .prepare(&sql)
        .map_err(|error| format!("无法扫描 conversations_fts：{error}"))?;
    let mut rows = statement
        .query([])
        .map_err(|error| format!("无法读取 conversations_fts：{error}"))?;
    let mut grouped: BTreeMap<String, FtsSummary> = BTreeMap::new();
    let mut total_collected = 0_usize;
    while let Some(row) = rows
        .next()
        .map_err(|error| format!("遍历 conversations_fts 失败：{error}"))?
    {
        crate::request_control::check()?;
        let id = row
            .get::<_, Option<String>>(7)
            .unwrap_or_default()
            .unwrap_or_default();
        if !needed_ids.contains(&id) {
            continue;
        }
        let bucket = grouped.entry(id).or_default();
        let chunk = fts_chunk_from_row(row);
        bucket.hash.update(chunk.chunk_index.to_le_bytes());
        for field in [
            &chunk.user_body,
            &chunk.agent_body,
            &chunk.last_step_created_at,
            &chunk.last_modified_time,
            &chunk.workspace,
            &chunk.title,
        ] {
            bucket.hash.update((field.len() as u64).to_le_bytes());
            bucket.hash.update(field.as_bytes());
        }
        if total_collected < FTS_SCAN_TOTAL_CHUNKS_LIMIT
            && bucket.chunks.len() < FTS_SCAN_SESSION_CHUNKS_LIMIT
        {
            bucket.chunks.push(chunk);
            total_collected += 1;
        }
    }
    for bucket in grouped.values_mut() {
        bucket.chunks.sort_by_key(|chunk| chunk.chunk_index);
    }
    Ok(grouped)
}

fn fts_chunk_from_row(row: &Row<'_>) -> FtsChunk {
    let chunk_index = row
        .get::<_, Option<i64>>(0)
        .ok()
        .flatten()
        .or_else(|| {
            row.get::<_, Option<String>>(0)
                .ok()
                .flatten()
                .and_then(|value| value.parse::<i64>().ok())
        })
        .unwrap_or_default();
    let get_str = |index: usize| {
        row.get::<_, Option<String>>(index)
            .unwrap_or_default()
            .unwrap_or_default()
    };
    FtsChunk {
        chunk_index,
        user_body: get_str(1),
        agent_body: get_str(2),
        last_step_created_at: normalize_timestamp(&get_str(3)),
        last_modified_time: normalize_timestamp(&get_str(4)),
        workspace: get_str(5),
        title: get_str(6),
    }
}

/// 扫描 `brain/<conversation-id>/.system_generated/logs/transcript*.jsonl`，
/// 同目录同时存在时优先 `transcript_full.jsonl`。
fn discover_transcripts(root: &Path) -> BTreeMap<String, PathBuf> {
    let mut transcripts = BTreeMap::new();
    let brain = root.join("brain");
    let Ok(brain_meta) = fs::symlink_metadata(&brain) else {
        return transcripts;
    };
    if brain_meta.file_type().is_symlink() || !brain_meta.is_dir() {
        return transcripts;
    }
    let Ok(entries) = fs::read_dir(&brain) else {
        return transcripts;
    };
    for entry in entries.flatten() {
        let dir = entry.path();
        let Ok(meta) = fs::symlink_metadata(&dir) else {
            continue;
        };
        if meta.file_type().is_symlink() || !meta.is_dir() {
            continue;
        }
        let Some(id) = dir
            .file_name()
            .and_then(|value| value.to_str())
            .filter(|value| !value.is_empty())
        else {
            continue;
        };
        let logs = dir.join(".system_generated").join("logs");
        for name in [TRANSCRIPT_FULL, TRANSCRIPT_COMPACT] {
            let candidate = logs.join(name);
            if validate_within_root(root, &candidate).is_ok()
                && fs::symlink_metadata(&candidate).is_ok_and(|m| m.is_file())
            {
                transcripts.insert(id.to_string(), candidate);
                break;
            }
        }
    }
    transcripts
}

/// 提取 `<USER_REQUEST>...</USER_REQUEST>` 内的真实提问；
/// 若以系统注入标签开头且无 `<USER_REQUEST>`，返回错误供调用方标为合成上下文。
fn extract_user_request(text: &str) -> Result<String, bool> {
    if let Some(start) = text.find("<USER_REQUEST>") {
        let body_start = start + "<USER_REQUEST>".len();
        if let Some(end_rel) = text[body_start..].find("</USER_REQUEST>") {
            return Ok(text[body_start..body_start + end_rel].trim().to_string());
        }
    }
    let trimmed = text.trim();
    if trimmed.starts_with("<ADDITIONAL_METADATA>")
        || trimmed.starts_with("<USER_SETTINGS_CHANGE>")
        || trimmed.starts_with("<SYSTEM")
    {
        return Err(true);
    }
    Ok(trimmed.to_string())
}

fn image_uri(media: &Value) -> Option<&str> {
    media["mime_type"].as_str()?.strip_prefix("image/")?;
    media["uri"].as_str().filter(|uri| !uri.is_empty())
}

fn image_path(uri: &str, session_dir: &Path) -> Result<PathBuf, String> {
    let path = if uri.starts_with("file://") {
        let decoded = percent_encoding::percent_decode_str(uri)
            .decode_utf8()
            .map_err(error_text)?;
        if decoded.split(['/', '\\']).any(|part| part == "..") {
            return Err("Antigravity 会话路径无效".into());
        }
        let url = url::Url::parse(uri).map_err(error_text)?;
        if url.host_str().is_some() || url.query().is_some() || url.fragment().is_some() {
            return Err("仅支持本地图片文件".into());
        }
        url.to_file_path().map_err(|_| "图片文件地址无效")?
    } else {
        PathBuf::from(uri)
    };
    if !path.is_absolute() {
        return Err("仅支持本地图片文件".into());
    }
    let relative = path
        .strip_prefix(session_dir)
        .map_err(|_| "图片路径超出会话目录")?;
    if relative.as_os_str().is_empty()
        || relative
            .components()
            .any(|part| !matches!(part, Component::Normal(_)))
    {
        return Err("Antigravity 会话路径无效".into());
    }
    Ok(path)
}

/// Antigravity 转录中的 `tool_calls[].args` 常将字符串参数再做一层 JSON 编码
/// （例如 `"\"/path/to/file\""`）；解析前先解包一层，不复制别名键以避免放大正文。
fn normalize_tool_args(args: &Value) -> Value {
    let Some(map) = args.as_object() else {
        return args.clone();
    };
    let mut normalized = serde_json::Map::with_capacity(map.len());
    for (key, value) in map {
        let next = match value.as_str() {
            Some(raw) => serde_json::from_str::<Value>(raw).unwrap_or_else(|_| value.clone()),
            None => value.clone(),
        };
        normalized.insert(key.clone(), next);
    }
    Value::Object(normalized)
}

fn tool_call_message(call: &Value, timestamp: &str) -> Value {
    let name = call["name"].as_str().unwrap_or("unknown_tool");
    let args = normalize_tool_args(&call["args"]);
    let args_text = match &args {
        Value::Null => String::new(),
        Value::Object(map) if map.is_empty() => String::new(),
        Value::String(text) => text.clone(),
        _ => serde_json::to_string(&args).unwrap_or_default(),
    };
    let text = if args_text.is_empty() {
        format!("[{name}]")
    } else {
        format!("[{name}] {args_text}")
    };
    let mut value = message_value(
        "tool",
        &text,
        timestamp,
        "PLANNER_RESPONSE",
        "tool_call",
        false,
    );
    value["tool_name"] = Value::String(name.into());
    value["tool_kind"] = Value::String("tool_call".into());
    value
}

fn apply_summary_meta(state: &mut ParseState, id: &str, meta: &SummaryMeta) {
    state.id = id.to_string();
    if state.cwd.is_empty() && !meta.cwd.is_empty() {
        state.cwd = meta.cwd.clone();
    }
    if state.custom_title.is_empty() && !meta.title.trim().is_empty() {
        state.ai_title = meta.title.trim().to_string();
    }
    if state.parent_session_id.is_empty() && !meta.parent_session_id.trim().is_empty() {
        state.parent_session_id = meta.parent_session_id.trim().to_string();
    }
    if meta.nesting_depth > 0 || !meta.parent_session_id.trim().is_empty() {
        state.hidden = true;
        state.hidden_reason = "subagent".into();
    }
    if state.timestamp.is_empty() {
        let initial = if !meta.last_user_input_time.is_empty() {
            &meta.last_user_input_time
        } else {
            &meta.last_modified_time
        };
        update_time_bounds(&mut state.timestamp, &mut state.last_timestamp, initial);
    }
    update_time_bounds(
        &mut state.timestamp,
        &mut state.last_timestamp,
        &meta.last_modified_time,
    );
}

fn finalize_summary(
    state: &ParseState,
    path: &Path,
    source: &Source,
    meta: &SummaryMeta,
    has_transcript: bool,
) -> (Value, String) {
    let mut summary = state.summary(path, source);
    let source_upper = meta.source.trim().to_ascii_uppercase();
    let is_cli = source_upper.contains("CLI");
    let is_desktop_import = (!source_upper.is_empty() && !is_cli) || (!has_transcript && !is_cli);
    if is_cli {
        summary["originator"] = json!("antigravity_cli");
        summary["antigravity_import"] = Value::Bool(false);
        summary["resume_supported"] = Value::Bool(true);
    } else if is_desktop_import {
        summary["antigravity_import"] = Value::Bool(true);
        summary["resume_supported"] = Value::Bool(false);
        summary["resume_unsupported_reason"] = json!("Antigravity 桌面或导入会话不支持 CLI 恢复");
    }
    if !has_transcript {
        summary["preview_text"] = if !meta.preview.trim().is_empty() {
            json!(compact_title(&meta.preview, 160))
        } else {
            summary["preview_text"].clone()
        };
    }
    let mut search_text = summary_search_text(&summary);
    append_limited(&mut search_text, &[&state.search_text], SEARCH_TEXT_LIMIT);
    (summary, search_text)
}

fn parse_transcript(
    path: &Path,
    source: &Source,
    conversation_id: &str,
    meta: &SummaryMeta,
    visitor: &mut dyn FnMut(&Value),
    detail: bool,
) -> Result<(Value, String, Value), String> {
    validate_within_root(&source.root, path)?;
    let session_dir = std::path::absolute(&source.root)
        .map_err(error_text)?
        .join("brain")
        .join(conversation_id);
    let mut state = ParseState::new(path);
    state.id = conversation_id.to_string();
    state.provider = "google".into();
    let mut pending_tools: VecDeque<String> = VecDeque::new();
    let mut messages = HeadTail::new(DETAIL_MESSAGE_LIMIT);
    let mut events = detail.then(|| HeadTail::new(DETAIL_EVENT_LIMIT));
    let mut hash = Sha256::new();
    hash.update(
        json!([
            SOURCE_STAMP_VERSION,
            conversation_id,
            meta.title,
            meta.cwd,
            meta.last_modified_time,
            meta.parent_session_id,
            meta.nesting_depth,
        ])
        .to_string()
        .as_bytes(),
    );

    let reader = BufReader::new(File::open(path).map_err(error_text)?);
    for (index, line) in reader.lines().enumerate() {
        if index % 64 == 0 {
            crate::request_control::check()?;
        }
        let line = match line {
            Ok(line) => line,
            Err(error) => {
                state.read_errors += 1;
                if let Some(events) = events.as_mut() {
                    events.push(json!({
                        "line_number": index + 1,
                        "timestamp": Value::Null,
                        "type": "read_error",
                        "payload": { "message": error_text(error) },
                    }));
                }
                break;
            }
        };
        if line.trim().is_empty() {
            continue;
        }
        hash.update(line.as_bytes());
        hash.update(b"\n");
        let record = match serde_json::from_str::<Value>(&line) {
            Ok(record) => record,
            Err(error) => {
                state.event_count += 1;
                state.parse_errors += 1;
                if let Some(events) = events.as_mut() {
                    events.push(json!({
                        "line_number": index + 1,
                        "timestamp": Value::Null,
                        "type": "parse_error",
                        "payload": { "message": error.to_string() },
                    }));
                }
                continue;
            }
        };
        state.event_count += 1;
        let time = record["created_at"]
            .as_str()
            .map(normalize_timestamp)
            .unwrap_or_default();
        update_time_bounds(&mut state.timestamp, &mut state.last_timestamp, &time);
        let step_type = record["type"].as_str().unwrap_or("unknown");
        if let Some(events) = events.as_mut() {
            events.push(json!({
                "line_number": index + 1,
                "timestamp": if time.is_empty() { Value::Null } else { json!(time) },
                "type": step_type,
                "payload": if line.chars().count() > RAW_PAYLOAD_LIMIT {
                    json!({ "truncated": true, "original_chars": line.chars().count() })
                } else {
                    record.clone()
                },
            }));
        }

        let mut outgoing = Vec::new();
        match step_type {
            "USER_INPUT" => {
                pending_tools.clear();
                let raw = record["content"].as_str().unwrap_or_default();
                let text = match extract_user_request(raw) {
                    Ok(text) => text,
                    Err(_) => {
                        outgoing.push(message_value(
                            "system",
                            raw.trim(),
                            &time,
                            "USER_INPUT",
                            "context",
                            true,
                        ));
                        String::new()
                    }
                };
                let mut image_media = record["media"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .enumerate()
                    .filter_map(|(index, media)| image_uri(media).map(|uri| (index, uri)))
                    .peekable();
                if !text.is_empty() || image_media.peek().is_some() {
                    let mut images = image_media
                        .filter_map(|(index, uri)| {
                            image_path(uri, &session_dir).ok().map(|_| index)
                        })
                        .take(super::attachment::MAX_IMAGE_ATTACHMENTS)
                        .peekable();
                    let has_preview = images.peek().is_some();
                    let text = if text.is_empty() && !has_preview {
                        "[image]"
                    } else {
                        &text
                    };
                    let mut message =
                        message_value("user", text, &time, "USER_INPUT", "user_request", false);
                    if detail && has_preview {
                        message["attachments"] = Value::Array(
                            images
                                .map(|index| json!({"kind": "image", "locator": {"media_index": index}}))
                                .collect(),
                        );
                        attach_attachment_locator(
                            &mut message,
                            index + 1,
                            &json_fingerprint(&record),
                        );
                    }
                    outgoing.push(message);
                }
            }
            "PLANNER_RESPONSE" => {
                if let Some(model) = record["model"]
                    .as_str()
                    .filter(|value| !value.trim().is_empty())
                {
                    state.current_model = model.trim().to_string();
                }
                let input = record["input_tokens"].as_u64().unwrap_or(0);
                let cache_read = record["cache_read_tokens"].as_u64().unwrap_or(0);
                let output = record["output_tokens"].as_u64().unwrap_or(0);
                if input + cache_read + output > 0 {
                    let model = state.current_model.clone();
                    state.record_usage(
                        &time,
                        super::usage::TokenUsage {
                            input,
                            output,
                            cache_read,
                            cache_write: 0,
                        },
                        &model,
                    );
                }
                if let Some(thinking) = record["thinking"]
                    .as_str()
                    .map(str::trim)
                    .filter(|value| !value.is_empty())
                {
                    outgoing.push(message_value(
                        "assistant",
                        thinking,
                        &time,
                        "PLANNER_RESPONSE",
                        "thinking",
                        true,
                    ));
                }
                if let Some(content) = record["content"]
                    .as_str()
                    .map(str::trim)
                    .filter(|value| !value.is_empty())
                {
                    outgoing.push(message_value(
                        "assistant",
                        content,
                        &time,
                        "PLANNER_RESPONSE",
                        "output_text",
                        false,
                    ));
                }
                if let Some(calls) = record["tool_calls"].as_array() {
                    for call in calls {
                        let name = call["name"].as_str().unwrap_or("unknown_tool");
                        pending_tools.push_back(name.to_string());
                        outgoing.push(tool_call_message(call, &time));
                    }
                }
            }
            "GENERIC" => {
                if let Some(content) = record["content"]
                    .as_str()
                    .map(str::trim)
                    .filter(|value| !value.is_empty())
                {
                    let tool_name = pending_tools
                        .pop_front()
                        .unwrap_or_else(|| "tool_result".to_string());
                    let mut value =
                        message_value("tool", content, &time, "GENERIC", "tool_result", false);
                    value["tool_name"] = Value::String(tool_name);
                    value["tool_kind"] = Value::String("tool_result".into());
                    outgoing.push(value);
                }
            }
            _ => {}
        }

        let step_index = record["step_index"].as_i64().unwrap_or(index as i64);
        for (part, message) in outgoing.into_iter().enumerate() {
            if let Some(mut message) = state.accept_message(message) {
                attach_message_key(&mut message, json!({ "step": step_index, "part": part }));
                visitor(&message);
                if detail {
                    truncate_message(&mut message);
                    messages.push(message);
                }
            }
        }
    }

    apply_summary_meta(&mut state, conversation_id, meta);
    let (mut summary, search_text) = finalize_summary(&state, path, source, meta, true);
    let fingerprint = hash
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();

    let detail_value = if detail {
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
        let (mut event_values, omitted_events, total_events) =
            events.expect("detail events").finish(json!({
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
        json!({
            "summary": summary,
            "usage_events": state.usage.events,
            "usage_event_count": state.usage.event_count,
            "conversation_messages": message_values,
            "raw_events": event_values,
            "truncation": {
                "truncated": omitted_messages + omitted_events > 0,
                "messages": { "total": total_messages, "omitted": omitted_messages },
                "raw_events": { "total": total_events, "omitted": omitted_events },
                "parse_errors": state.parse_errors,
                "read_errors": state.read_errors,
            }
        })
    } else {
        json!({ "summary": summary, "fingerprint": fingerprint })
    };

    Ok((detail_value, search_text, json!(fingerprint)))
}

fn parse_fts_fallback(
    database: &Path,
    source: &Source,
    conversation_id: &str,
    meta: &SummaryMeta,
    read_chunks: impl FnOnce(&mut dyn FnMut(&FtsChunk)) -> Result<(), String>,
    visitor: &mut dyn FnMut(&Value),
    detail: bool,
) -> Result<(Value, String), String> {
    let mut state = ParseState::new(database);
    state.id = conversation_id.to_string();
    state.provider = "google".into();
    let mut messages = HeadTail::new(DETAIL_MESSAGE_LIMIT);
    let mut events = detail.then(|| HeadTail::new(DETAIL_EVENT_LIMIT));

    if let Some(events) = events.as_mut() {
        events.push(json!({
            "line_number": 0,
            "timestamp": if meta.last_modified_time.is_empty() { Value::Null } else { json!(meta.last_modified_time) },
            "type": "conversation_summary",
            "payload": {
                "conversation_id": conversation_id,
                "title": meta.title,
                "cwd": meta.cwd,
                "step_count": meta.step_count,
                "source": meta.source,
                "fallback": "conversations_fts",
            },
        }));
    }

    read_chunks(&mut |chunk| {
        state.event_count += 1;
        if state.cwd.is_empty() && !chunk.workspace.trim().is_empty() {
            state.cwd = decode_file_uri(&chunk.workspace);
        }
        if state.ai_title.is_empty() && !chunk.title.trim().is_empty() {
            state.ai_title = chunk.title.trim().to_string();
        }
        let time = if !chunk.last_step_created_at.is_empty() {
            chunk.last_step_created_at.clone()
        } else if !chunk.last_modified_time.is_empty() {
            chunk.last_modified_time.clone()
        } else {
            meta.last_modified_time.clone()
        };
        update_time_bounds(&mut state.timestamp, &mut state.last_timestamp, &time);
        if let Some(events) = events.as_mut() {
            let user_len = chunk.user_body.chars().count();
            let agent_len = chunk.agent_body.chars().count();
            events.push(json!({
                "line_number": chunk.chunk_index + 1,
                "timestamp": if time.is_empty() { Value::Null } else { json!(time) },
                "type": "fts_chunk",
                "payload": if user_len + agent_len > RAW_PAYLOAD_LIMIT {
                    json!({ "chunk_index": chunk.chunk_index, "truncated": true, "original_chars": user_len + agent_len })
                } else {
                    json!({ "chunk_index": chunk.chunk_index, "user_body": chunk.user_body, "agent_body": chunk.agent_body })
                },
            }));
        }
        for (part, (role, body)) in [
            ("user", chunk.user_body.trim()),
            ("assistant", chunk.agent_body.trim()),
        ]
        .into_iter()
        .enumerate()
        {
            if body.is_empty() {
                continue;
            }
            let message = message_value(role, body, &time, "conversations_fts", "fts_chunk", false);
            if let Some(mut message) = state.accept_message(message) {
                attach_message_key(
                    &mut message,
                    json!({ "fts_chunk": chunk.chunk_index, "part": part }),
                );
                visitor(&message);
                if detail {
                    truncate_message(&mut message);
                    messages.push(message);
                }
            }
        }
    })?;

    // CLI 等环境可能没有 conversations_fts，仅有 conversation_summaries.preview。
    if state.message_count == 0 && !meta.preview.trim().is_empty() {
        let time = if !meta.last_user_input_time.is_empty() {
            meta.last_user_input_time.clone()
        } else {
            meta.last_modified_time.clone()
        };
        let message = message_value(
            "user",
            meta.preview.trim(),
            &time,
            "conversation_summaries",
            "summary_preview",
            false,
        );
        if let Some(mut message) = state.accept_message(message) {
            attach_message_key(&mut message, json!({ "summary": "preview" }));
            visitor(&message);
            if detail {
                truncate_message(&mut message);
                messages.push(message);
            }
        }
    }

    apply_summary_meta(&mut state, conversation_id, meta);
    let (mut summary, search_text) = finalize_summary(&state, database, source, meta, false);
    let detail_value = if detail {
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
        let (mut event_values, omitted_events, total_events) =
            events.expect("detail events").finish(json!({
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
        json!({
            "summary": summary,
            "usage_events": [],
            "usage_event_count": 0,
            "conversation_messages": message_values,
            "raw_events": event_values,
            "truncation": {
                "truncated": omitted_messages + omitted_events > 0,
                "messages": { "total": total_messages, "omitted": omitted_messages },
                "raw_events": { "total": total_events, "omitted": omitted_events },
                "parse_errors": 0,
                "read_errors": 0,
            }
        })
    } else {
        json!({ "summary": summary })
    };

    Ok((detail_value, search_text))
}

fn source_stamp(source: &Source, transcripts: &BTreeMap<String, PathBuf>) -> String {
    let mut stamp = format!("{SOURCE_STAMP_VERSION};");
    let mut push_file = |path: &Path| {
        if let Ok(metadata) = fs::metadata(path) {
            let modified = metadata
                .modified()
                .ok()
                .and_then(|value| value.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|value| value.as_nanos())
                .unwrap_or(0);
            stamp.push_str(&format!(
                "{}:{}:{};",
                path.display(),
                metadata.len(),
                modified
            ));
        }
    };
    let db = source.root.join(SUMMARIES_DB);
    push_file(&db);
    let mut wal = db.as_os_str().to_os_string();
    wal.push("-wal");
    push_file(&PathBuf::from(wal));
    for path in transcripts.values() {
        push_file(path);
    }
    stamp
}

pub(super) fn cache_key(source: &Source) -> PathBuf {
    source.root.clone()
}

fn load_cached_with_stamp(
    source: &Source,
    index_cache: &IndexCache,
    stamp: &str,
) -> Option<ParsedSource> {
    let payload = index_cache.get_source(source.kind, &cache_key(source), stamp)?;
    let cached = serde_json::from_value::<CachedSource>(payload).ok()?;
    Some(ParsedSource {
        sessions: cached.sessions,
        active_paths: cached.active_paths,
        errors: Vec::new(),
    })
}

pub(super) fn cached_source(source: &Source, index_cache: &IndexCache) -> Option<ParsedSource> {
    let transcripts = discover_transcripts(&source.root);
    let stamp = source_stamp(source, &transcripts);
    load_cached_with_stamp(source, index_cache, &stamp)
}

pub(super) fn parse_source(
    source: &Source,
    index_cache: &IndexCache,
) -> Result<ParsedSource, String> {
    let transcripts = discover_transcripts(&source.root);
    let stamp = source_stamp(source, &transcripts);
    if let Some(cached) = load_cached_with_stamp(source, index_cache, &stamp) {
        return Ok(cached);
    }

    let mut active_paths = BTreeSet::new();
    let mut errors = Vec::new();
    let db_path = source.root.join(SUMMARIES_DB);
    let mut connection = None;
    let mut summaries_meta = BTreeMap::new();
    if db_path.exists() {
        match validate_within_root(&source.root, &db_path).and_then(|_| open_database(&db_path)) {
            Ok(conn) => {
                active_paths.insert(db_path.to_string_lossy().into_owned());
                match load_summary_metadata(&conn) {
                    Ok(meta) => summaries_meta = meta,
                    Err(error) => errors.push((db_path.clone(), String::new(), error)),
                }
                connection = Some(conn);
            }
            Err(error) => errors.push((db_path.clone(), String::new(), error)),
        }
    }

    let mut all_ids = BTreeSet::new();
    let mut fallback_ids = BTreeSet::new();
    for id in summaries_meta.keys() {
        all_ids.insert(id.clone());
        if !transcripts.contains_key(id) {
            fallback_ids.insert(id.clone());
        }
    }
    for (id, path) in &transcripts {
        all_ids.insert(id.clone());
        active_paths.insert(path.to_string_lossy().into_owned());
    }

    let mut fts_by_id = BTreeMap::new();
    if let Some(conn) = connection.as_ref()
        && !fallback_ids.is_empty()
    {
        match load_all_fts_chunks(conn, &fallback_ids) {
            Ok(grouped) => fts_by_id = grouped,
            Err(error) => errors.push((db_path.clone(), String::new(), error)),
        }
    }

    let mut sessions = Vec::new();
    for id in all_ids {
        let meta = summaries_meta.get(&id).cloned().unwrap_or_default();
        if let Some(transcript_path) = transcripts.get(&id) {
            match parse_transcript(transcript_path, source, &id, &meta, &mut |_| {}, false) {
                Ok((parsed, search_text, fp)) => {
                    let summary = parsed["summary"].clone();
                    if summary["message_count"].as_u64().unwrap_or(0) == 0 {
                        continue;
                    }
                    sessions.push(ParsedSession {
                        summary,
                        search_text,
                        path: transcript_path.clone(),
                        detail_locator: DetailLocator {
                            root: source.root.clone(),
                            conversation_id: id,
                            transcript_path: Some(transcript_path.clone()),
                            database_path: connection.as_ref().map(|_| db_path.clone()),
                            metadata: meta,
                            content_fingerprint: fp.as_str().unwrap_or_default().to_string(),
                        },
                    });
                }
                Err(error) => errors.push((transcript_path.clone(), id, error)),
            }
            continue;
        }
        if connection.is_none() {
            continue;
        }
        let FtsSummary { chunks, hash } = fts_by_id.remove(&id).unwrap_or_default();
        let (parsed, search_text) = parse_fts_fallback(
            &db_path,
            source,
            &id,
            &meta,
            |visit| {
                chunks.iter().for_each(visit);
                Ok(())
            },
            &mut |_| {},
            false,
        )?;
        let summary = parsed["summary"].clone();
        if summary["message_count"].as_u64().unwrap_or(0) == 0 {
            continue;
        }
        let fingerprint =
            super::json_fingerprint(&json!(["antigravity-fts-v1", meta, &hash.finalize()[..]]));
        sessions.push(ParsedSession {
            summary,
            search_text,
            path: db_path.clone(),
            detail_locator: DetailLocator {
                root: source.root.clone(),
                conversation_id: id,
                transcript_path: None,
                database_path: Some(db_path.clone()),
                metadata: meta,
                content_fingerprint: fingerprint,
            },
        });
    }

    if errors.is_empty()
        && let Ok(payload) = serde_json::to_value(&CachedSourceRef {
            sessions: &sessions,
            active_paths: &active_paths,
        })
    {
        index_cache.put_source(source.kind, &cache_key(source), &stamp, &payload);
    }

    Ok(ParsedSource {
        sessions,
        active_paths,
        errors,
    })
}

pub(super) fn parse_detail(source: &Source, locator: &DetailLocator) -> Result<Value, String> {
    visit_detail(source, locator, &mut |_| {})
}

pub(super) fn read_attachment(locator: &DetailLocator, request: &Value) -> Result<Value, String> {
    let invalid = || "图片定位信息无效".to_string();
    let line_number = request["line_number"]
        .as_u64()
        .filter(|line| *line > 0)
        .ok_or_else(invalid)?;
    let media_index = request["media_index"]
        .as_u64()
        .and_then(|index| usize::try_from(index).ok())
        .ok_or_else(invalid)?;
    let fingerprint = request["record_fingerprint"].as_str().ok_or_else(invalid)?;
    let transcript = locator
        .transcript_path
        .as_deref()
        .ok_or("历史会话没有图片转录")?;
    validate_within_root(&locator.root, transcript)?;
    if !fs::symlink_metadata(transcript).is_ok_and(|metadata| metadata.is_file()) {
        return Err("图片所在转录不可读".into());
    }
    let line = super::attachment::read_line(transcript, line_number)?;
    let record: Value = serde_json::from_str(&line).map_err(error_text)?;
    if json_fingerprint(&record) != fingerprint {
        return Err("会话内容已变化，请刷新后重试".into());
    }
    if record["type"] != "USER_INPUT" {
        return Err(invalid());
    }
    let uri = record["media"]
        .get(media_index)
        .and_then(image_uri)
        .ok_or_else(invalid)?;
    let root = std::path::absolute(&locator.root).map_err(error_text)?;
    let session_dir = root.join("brain").join(&locator.conversation_id);
    let path = image_path(uri, &session_dir)?;
    validate_within_root(&root, &path)?;
    super::attachment::image_value_from_path(&path, super::attachment::MAX_IMAGE_BYTES, None)
}

pub(super) fn visit_detail(
    source: &Source,
    locator: &DetailLocator,
    visitor: &mut dyn FnMut(&Value),
) -> Result<Value, String> {
    if let Some(transcript_path) = &locator.transcript_path {
        let (detail, _, _) = parse_transcript(
            transcript_path,
            source,
            &locator.conversation_id,
            &locator.metadata,
            visitor,
            true,
        )?;
        return Ok(detail);
    }
    let Some(db_path) = &locator.database_path else {
        return Err("Antigravity 会话缺少可读数据源".into());
    };
    validate_within_root(&locator.root, db_path)?;
    let connection = open_database(db_path)?;
    let (detail, _) = parse_fts_fallback(
        db_path,
        source,
        &locator.conversation_id,
        &locator.metadata,
        |visit| visit_fts_chunks(&connection, &locator.conversation_id, visit),
        visitor,
        true,
    )?;
    Ok(detail)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sessions::{DETAIL_TEXT_LIMIT, SessionStore, SourceFormat};
    use tempfile::tempdir;

    fn antigravity_source(root: PathBuf) -> Source {
        Source {
            kind: "antigravity",
            display_name: "Antigravity",
            root,
            format: SourceFormat::Antigravity,
            archived: false,
        }
    }

    fn init_summaries_db(path: &Path, with_fts: bool) -> Connection {
        let conn = Connection::open(path).unwrap();
        conn.execute_batch(
            "CREATE TABLE conversation_summaries (
                conversation_id TEXT PRIMARY KEY,
                title TEXT NOT NULL DEFAULT '',
                preview TEXT NOT NULL DEFAULT '',
                step_count INTEGER NOT NULL DEFAULT 0,
                last_modified_time DATETIME NOT NULL,
                workspace_uris TEXT NOT NULL DEFAULT '[]',
                status TEXT NOT NULL DEFAULT '',
                source TEXT NOT NULL DEFAULT '',
                parent_conversation_id TEXT NOT NULL DEFAULT '',
                nesting_depth INTEGER NOT NULL DEFAULT 0,
                last_user_input_time DATETIME NOT NULL DEFAULT ''
            );",
        )
        .unwrap();
        if with_fts {
            conn.execute_batch(
                "CREATE VIRTUAL TABLE conversations_fts USING fts5(
                    conversation_id UNINDEXED,
                    chunk_index UNINDEXED,
                    last_modified_time UNINDEXED,
                    last_step_created_at UNINDEXED,
                    title,
                    workspace,
                    user_body,
                    agent_body
                );",
            )
            .unwrap();
        }
        conn
    }

    #[test]
    fn 解析新版转录并融合索引库元数据与用量() {
        let dir = tempdir().unwrap();
        let db_path = dir.path().join(SUMMARIES_DB);
        let conn = init_summaries_db(&db_path, true);
        conn.execute(
            "INSERT INTO conversation_summaries
             (conversation_id, title, preview, step_count, last_modified_time, workspace_uris, source, parent_conversation_id, nesting_depth, last_user_input_time)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            rusqlite::params![
                "conv-rich",
                "合成测试会话",
                "摘要预览",
                4,
                "2026-12-03 03:54:56.045+00:00",
                "[\"file:///Users/demo/my%20repo\"]",
                "",
                "",
                0,
                "2026-12-03 03:53:54+00:00",
            ],
        )
        .unwrap();
        drop(conn);

        let logs = dir
            .path()
            .join("brain")
            .join("conv-rich")
            .join(".system_generated")
            .join("logs");
        fs::create_dir_all(&logs).unwrap();
        let transcript = logs.join(TRANSCRIPT_FULL);
        let lines = [
            json!({
                "step_index": 0,
                "source": "USER_EXPLICIT",
                "type": "USER_INPUT",
                "created_at": "2026-12-03T03:53:54Z",
                "content": "<USER_REQUEST>\n帮我检查 README\n</USER_REQUEST>\n<ADDITIONAL_METADATA>\ntime\n</ADDITIONAL_METADATA>"
            })
            .to_string(),
            json!({
                "step_index": 1,
                "source": "MODEL",
                "type": "PLANNER_RESPONSE",
                "created_at": "2026-12-03T03:53:55Z",
                "model": "gemini-4-neon-medium",
                "input_tokens": 1200,
                "cache_read_tokens": 300,
                "output_tokens": 80,
                "thinking": "先读取 README 文件",
                "tool_calls": [{
                    "name": "read_file",
                    "args": { "Path": "\"/Users/demo/my repo/README.md\"" }
                }]
            })
            .to_string(),
            json!({
                "step_index": 2,
                "source": "MODEL",
                "type": "GENERIC",
                "created_at": "2026-12-03T03:53:56Z",
                "content": "README 内容"
            })
            .to_string(),
            "{corrupted json line".to_string(),
            json!({
                "step_index": 3,
                "source": "MODEL",
                "type": "PLANNER_RESPONSE",
                "created_at": "2026-12-03T03:53:58Z",
                "model": "gemini-4-neon-medium",
                "input_tokens": 500,
                "cache_read_tokens": 1200,
                "output_tokens": 120,
                "content": "已检查完成。"
            })
            .to_string(),
        ];
        fs::write(&transcript, lines.join("\n")).unwrap();

        let source = antigravity_source(dir.path().to_path_buf());
        let parsed = parse_source(&source, &IndexCache::disabled()).unwrap();
        assert_eq!(parsed.sessions.len(), 1);
        let session = &parsed.sessions[0];
        assert_eq!(session.summary["_key"], "antigravity:conv-rich");
        assert_eq!(session.summary["title"], "合成测试会话");
        assert_eq!(session.summary["cwd"], "/Users/demo/my repo");
        assert_eq!(session.summary["input_tokens"], 1700);
        assert_eq!(session.summary["cached_input_tokens"], 1500);
        assert_eq!(session.summary["output_tokens"], 200);
        assert_eq!(session.summary["tool_counts"]["read_file"], 1);

        let detail = parse_detail(&source, &session.detail_locator).unwrap();
        let messages = detail["conversation_messages"].as_array().unwrap();
        assert_eq!(messages[0]["role"], "user");
        assert_eq!(messages[0]["text"], "帮我检查 README");
        assert!(messages.iter().any(|m| m["source_subtype"] == "thinking"));
        assert!(messages.iter().any(|m| {
            m["tool_name"] == "read_file"
                && m["tool_kind"] == "tool_call"
                && m["text"]
                    .as_str()
                    .unwrap_or_default()
                    .contains("/Users/demo/my repo/README.md")
                && m["file_activity"].as_array().is_some_and(|items| {
                    items.iter().any(|item| {
                        item["path"] == "/Users/demo/my repo/README.md" && item["action"] == "read"
                    })
                })
        }));
        assert!(
            messages
                .iter()
                .any(|m| m["tool_name"] == "read_file" && m["tool_kind"] == "tool_result")
        );
        assert_eq!(detail["truncation"]["parse_errors"], 1);
    }

    #[test]
    fn 转录图片可按需读取且限制在所属会话内() {
        let dir = tempdir().unwrap();
        let root = std::path::absolute(dir.path()).unwrap();
        let session_dir = root.join("brain").join("images");
        let logs = session_dir.join(".system_generated").join("logs");
        fs::create_dir_all(&logs).unwrap();
        let transcript = logs.join(TRANSCRIPT_COMPACT);
        let image = session_dir.join("image.jpg");
        let gif = b"GIF89a\x01\x00\x01\x00\x80\x00\x00\x00\x00\x00\xff\xff\xff,\x00\x00\x00\x00\x01\x00\x01\x00\x00\x02\x02D\x01\x00;";
        fs::write(&image, gif).unwrap();
        let foreign = root.join("brain").join("other.gif");
        fs::write(&foreign, gif).unwrap();
        let image_uri = url::Url::from_file_path(&image).unwrap();

        let text_and_images = json!({
            "type": "USER_INPUT",
            "content": "<USER_REQUEST>合成图片</USER_REQUEST>",
            "media": [
                {"mime_type": "image/jpeg", "uri": image},
                {"mime_type": "audio/wav", "uri": image},
                {"mime_type": "image/gif", "uri": image_uri.as_str()},
            ],
        });
        let image_only = json!({
            "type": "USER_INPUT",
            "content": "<USER_REQUEST> </USER_REQUEST>",
            "media": [{"mime_type": "image/jpeg", "uri": image}],
        });
        let remote_only = json!({
            "type": "USER_INPUT",
            "media": [{"mime_type": "image/gif", "uri": "https://example.invalid/image.gif"}],
        });
        let crowded = json!({
            "type": "USER_INPUT",
            "content": "多张图片",
            "media": std::iter::once(json!({"mime_type": "image/gif", "uri": foreign}))
                .chain(std::iter::repeat_n(
                    json!({"mime_type": "image/gif", "uri": image}),
                    super::super::attachment::MAX_IMAGE_ATTACHMENTS + 1,
                )).collect::<Vec<_>>(),
        });
        fs::write(
            &transcript,
            format!("{text_and_images}\n{image_only}\n{remote_only}\n{crowded}\n"),
        )
        .unwrap();
        let source = antigravity_source(root);
        let parsed = parse_source(&source, &IndexCache::disabled()).unwrap();
        let session = parsed.sessions.into_iter().next().unwrap();
        assert_eq!(session.summary["message_count"], 4);
        let locator = session.detail_locator;
        let key = "antigravity:images";
        let mut store = SessionStore::with_index(&Default::default(), IndexCache::disabled());
        store.records.insert(
            key.into(),
            std::sync::Arc::new(crate::sessions::StoredSession {
                summary: session.summary,
                search_text: session.search_text,
                source,
                path: session.path,
                detail_locator: Some(crate::sessions::DetailLocator::Antigravity(locator.clone())),
            }),
        );
        let detail = store.detail(key).unwrap();
        let messages = detail["conversation_messages"].as_array().unwrap();
        assert_eq!(messages[0]["text"], "合成图片");
        assert_eq!(messages[0]["attachments"].as_array().unwrap().len(), 2);
        assert_eq!(messages[1]["role"], "user");
        assert_eq!(messages[1]["text"], "");
        assert_eq!(messages[1]["attachments"].as_array().unwrap().len(), 1);
        assert_eq!(messages[2]["text"], "[image]");
        assert!(messages[2]["attachments"].is_null());
        let crowded = messages[3]["attachments"].as_array().unwrap();
        assert_eq!(
            crowded.len(),
            super::super::attachment::MAX_IMAGE_ATTACHMENTS
        );
        assert_eq!(crowded[0]["locator"]["media_index"], 1);
        for attachment in messages
            .iter()
            .flat_map(|message| message["attachments"].as_array().into_iter().flatten())
        {
            let result = store.read_attachment(key, &attachment["locator"]).unwrap();
            assert_eq!(result["media_type"], "image/gif");
            assert_eq!(result["bytes"], gif.len());
            assert!(
                result["data_url"]
                    .as_str()
                    .unwrap()
                    .starts_with("data:image/gif;base64,")
            );
        }
        let request = &messages[0]["attachments"][0]["locator"];
        assert_eq!(request["line_number"], 1);
        assert_eq!(request["media_index"], 0);
        assert!(request["uri"].is_null());
        assert_eq!(messages[0]["attachments"][1]["locator"]["media_index"], 2);

        let check_uri = |uri: &Path, error: &str| {
            let mut record = text_and_images.clone();
            record["media"][0]["uri"] = json!(uri);
            fs::write(&transcript, record.to_string()).unwrap();
            assert!(
                read_attachment(&locator, request)
                    .unwrap_err()
                    .contains("会话内容已变化")
            );
            let mut fresh = request.clone();
            fresh["record_fingerprint"] = json!(json_fingerprint(&record));
            assert!(
                read_attachment(&locator, &fresh)
                    .unwrap_err()
                    .contains(error)
            );
        };
        check_uri(&foreign, "图片路径超出会话目录");
        check_uri(&session_dir.join("../other.gif"), "会话路径无效");
        check_uri(
            Path::new("https://example.invalid/image.gif"),
            "仅支持本地图片文件",
        );
        #[cfg(unix)]
        {
            let link = session_dir.join("link.gif");
            std::os::unix::fs::symlink(&foreign, &link).unwrap();
            check_uri(&link, "不能包含符号链接");
        }
    }

    #[test]
    fn 历史会话按fts与preview回退并跳过空占位() {
        let dir = tempdir().unwrap();
        let db_path = dir.path().join(SUMMARIES_DB);
        let conn = init_summaries_db(&db_path, true);
        conn.execute(
            "INSERT INTO conversation_summaries
             (conversation_id, title, preview, step_count, last_modified_time, workspace_uris, source, last_user_input_time)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            rusqlite::params![
                "conv-fts",
                "历史 FTS 会话",
                "",
                6,
                "2026-11-20 10:00:00+00:00",
                "[\"file:///Users/demo/legacy\"]",
                "",
                "2026-11-20 09:50:00+00:00",
            ],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO conversations_fts
             (conversation_id, chunk_index, last_modified_time, last_step_created_at, title, workspace, user_body, agent_body)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            rusqlite::params![
                "conv-fts",
                0,
                "2026-11-20 10:00:00+00:00",
                "2026-11-20 09:55:00+00:00",
                "历史 FTS 会话",
                "/Users/demo/legacy",
                "旧版提问正文",
                "旧版回答正文",
            ],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO conversation_summaries
             (conversation_id, title, preview, step_count, last_modified_time, workspace_uris, source, last_user_input_time)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            rusqlite::params![
                "conv-cli-preview",
                "CLI 摘要会话",
                "仅保留 preview 的 CLI 提问",
                2,
                "2026-11-21 10:00:00+00:00",
                "[]",
                "CORTEX_TRAJECTORY_SOURCE_CLI",
                "2026-11-21 09:59:00+00:00",
            ],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO conversation_summaries
             (conversation_id, title, preview, step_count, last_modified_time, workspace_uris, source, last_user_input_time)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            rusqlite::params![
                "conv-empty",
                "",
                "",
                0,
                "2026-11-22 10:00:00+00:00",
                "[]",
                "",
                "",
            ],
        )
        .unwrap();
        drop(conn);

        let source = antigravity_source(dir.path().to_path_buf());
        let parsed = parse_source(&source, &IndexCache::disabled()).unwrap();
        assert_eq!(parsed.sessions.len(), 2);

        let fts = parsed
            .sessions
            .iter()
            .find(|s| s.summary["id"] == "conv-fts")
            .unwrap();
        assert!(fts.search_text.contains("旧版提问正文"));
        let detail = parse_detail(&source, &fts.detail_locator).unwrap();
        assert_eq!(detail["conversation_messages"].as_array().unwrap().len(), 2);

        let cli = parsed
            .sessions
            .iter()
            .find(|s| s.summary["id"] == "conv-cli-preview")
            .unwrap();
        assert_eq!(cli.summary["originator"], "antigravity_cli");
    }

    #[test]
    fn fts大会话完整导出与索引中段且详情准确计数() {
        let dir = tempdir().unwrap();
        let db_path = dir.path().join(SUMMARIES_DB);
        let conn = init_summaries_db(&db_path, true);
        conn.execute(
            "INSERT INTO conversation_summaries
             (conversation_id, title, preview, step_count, last_modified_time, workspace_uris, source, last_user_input_time)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            rusqlite::params![
                "conv-huge",
                "超大历史会话",
                "",
                3000,
                "2026-11-20 10:00:00+00:00",
                "[]",
                "",
                "2026-11-20 09:50:00+00:00",
            ],
        )
        .unwrap();
        let total = DETAIL_EVENT_LIMIT + 100;
        let middle = total / 2;
        for index in (0..total).rev() {
            conn.execute(
                "INSERT INTO conversations_fts
                 (conversation_id, chunk_index, last_modified_time, last_step_created_at, title, workspace, user_body, agent_body)
                 VALUES (?1, ?2, '', '', '', '', ?3, ?4)",
                rusqlite::params![
                    "conv-huge",
                    index as i64,
                    if index == middle {
                        "middleprobe".to_owned()
                    } else {
                        format!("提问{index}")
                    },
                    format!("回答{index}"),
                ],
            )
            .unwrap();
        }
        conn.execute_batch(
            "INSERT INTO conversation_summaries (conversation_id, title, last_modified_time)
             VALUES ('conv-unchanged', '另一条会话', '2026-11-20 10:00:00+00:00');
             INSERT INTO conversations_fts (conversation_id, chunk_index, user_body)
             VALUES ('conv-unchanged', 0, 'unchangedprobe');",
        )
        .unwrap();

        let source = antigravity_source(dir.path().to_path_buf());
        let index_cache = IndexCache::disabled();
        let load_records = || {
            parse_source(&source, &index_cache)
                .unwrap()
                .sessions
                .into_iter()
                .map(|session| {
                    (
                        session.summary["_key"].as_str().unwrap().to_owned(),
                        std::sync::Arc::new(crate::sessions::StoredSession {
                            summary: session.summary,
                            search_text: session.search_text,
                            source: source.clone(),
                            path: session.path,
                            detail_locator: Some(crate::sessions::DetailLocator::Antigravity(
                                session.detail_locator,
                            )),
                        }),
                    )
                })
                .collect::<std::collections::HashMap<_, _>>()
        };
        let key = "antigravity:conv-huge";
        let unchanged_key = "antigravity:conv-unchanged";
        let records = load_records();
        let session = &records[key];
        let Some(crate::sessions::DetailLocator::Antigravity(locator)) = &session.detail_locator
        else {
            panic!("缺少 Antigravity 会话定位");
        };
        let detail = parse_detail(&source, locator).unwrap();
        let messages = detail["conversation_messages"].as_array().unwrap();
        assert_eq!(messages.len(), DETAIL_MESSAGE_LIMIT + 1);
        // 首端仍是首块内容，尾端仍是末块内容，截断标记如实呈现。
        assert_eq!(messages.first().unwrap()["text"], "提问0");
        assert_eq!(
            messages.last().unwrap()["text"],
            format!("回答{}", total - 1)
        );
        let omitted_messages = total * 2 - DETAIL_MESSAGE_LIMIT;
        let omitted_events = total + 1 - DETAIL_EVENT_LIMIT;
        assert_eq!(
            detail["truncation"]["messages"],
            json!({"total": total * 2, "omitted": omitted_messages})
        );
        assert_eq!(
            detail["truncation"]["raw_events"],
            json!({"total": total + 1, "omitted": omitted_events})
        );
        assert_eq!(
            messages[DETAIL_MESSAGE_LIMIT.div_ceil(2)]["omitted_count"],
            omitted_messages
        );
        let events = detail["raw_events"].as_array().unwrap();
        assert_eq!(events.len(), DETAIL_EVENT_LIMIT + 1);
        assert_eq!(
            events[DETAIL_EVENT_LIMIT.div_ceil(2)]["payload"]["omitted_events"],
            omitted_events
        );
        assert_eq!(detail["summary"]["detail_truncated"], true);
        assert_eq!(detail["truncation"]["truncated"], true);

        let unchanged = &records[unchanged_key];
        let Some(crate::sessions::DetailLocator::Antigravity(unchanged_locator)) =
            &unchanged.detail_locator
        else {
            panic!("缺少 Antigravity 会话定位");
        };
        let unchanged_fingerprint = crate::sessions::search_fingerprint(
            &unchanged.summary,
            &unchanged.search_text,
            &[],
            Some(&unchanged_locator.content_fingerprint),
        );
        let mut store = SessionStore {
            summaries: records
                .values()
                .map(|record| std::sync::Arc::new(record.summary.clone()))
                .collect(),
            records,
            sources: Vec::new(),
            sources_config: crate::config::SourceRoots::default(),
            index_cache: IndexCache::disabled(),
            detail_cache: crate::sessions::DetailCache::new(crate::sessions::DETAIL_CACHE_BYTES),
            scan_diagnostics: Default::default(),
        };
        let workspace = crate::workspace::WorkspaceSnapshot::default();
        let export = store.prepare_export(key).unwrap().read(&workspace).unwrap();
        assert_eq!(
            export["conversation_messages"].as_array().unwrap().len(),
            total * 2
        );
        assert_eq!(
            export["conversation_messages"][middle * 2]["text"],
            "middleprobe"
        );
        assert_eq!(export["export_info"]["total_messages"], total * 2);
        assert_eq!(export["export_info"]["omitted_messages"], 0);
        assert_eq!(export["export_info"]["partial"], false);

        let query = std::collections::HashMap::from([("q".into(), "middleprobe".into())]);
        let unchanged_query =
            std::collections::HashMap::from([("q".into(), "unchangedprobe".into())]);
        // 用空索引记录观察未修改会话是否被重新读取。
        store
            .index_cache
            .search
            .refresh(unchanged_key, &unchanged_fingerprint, |_| Ok(()))
            .unwrap();
        store.rebuild_search_index().unwrap();
        assert_eq!(store.search(&query, &workspace).unwrap()["total"], 1);

        conn.execute(
            "UPDATE conversations_fts SET user_body = 'revisedprobe'
             WHERE conversation_id = 'conv-huge' AND chunk_index = ?1",
            [middle as i64],
        )
        .unwrap();
        let refreshed = load_records();
        assert_eq!(refreshed[key].search_text, store.records[key].search_text);
        store.records = refreshed;
        assert!(
            store
                .rebuild_search_index_with_progress(|_, _| Ok(()))
                .unwrap()
        );
        assert_eq!(store.search(&query, &workspace).unwrap()["total"], 0);
        let revised_query = std::collections::HashMap::from([("q".into(), "revisedprobe".into())]);
        assert_eq!(
            store.search(&revised_query, &workspace).unwrap()["total"],
            1
        );
        assert_eq!(
            store.search(&unchanged_query, &workspace).unwrap()["total"],
            0
        );
    }

    #[test]
    fn 监听路径规则排除shm且超长正文截断() {
        let dir = tempdir().unwrap();
        assert!(matches_path(dir.path(), &dir.path().join(SUMMARIES_DB)));
        assert!(matches_path(
            dir.path(),
            &dir.path().join(format!("{SUMMARIES_DB}-wal"))
        ));
        assert!(!matches_path(
            dir.path(),
            &dir.path().join(format!("{SUMMARIES_DB}-shm"))
        ));
        assert!(matches_path(
            dir.path(),
            &dir.path()
                .join("brain")
                .join("abc")
                .join(".system_generated")
                .join("logs")
                .join(TRANSCRIPT_FULL)
        ));

        let logs = dir
            .path()
            .join("brain")
            .join("conv-long")
            .join(".system_generated")
            .join("logs");
        fs::create_dir_all(&logs).unwrap();
        let huge = "a".repeat(DETAIL_TEXT_LIMIT + 500);
        let line = json!({
            "step_index": 0,
            "source": "USER_EXPLICIT",
            "type": "USER_INPUT",
            "created_at": "2026-12-03T04:00:00Z",
            "content": format!("<USER_REQUEST>\n{huge}\n</USER_REQUEST>")
        })
        .to_string();
        fs::write(logs.join(TRANSCRIPT_FULL), line).unwrap();

        let source = antigravity_source(dir.path().to_path_buf());
        let parsed = parse_source(&source, &IndexCache::disabled()).unwrap();
        let detail = parse_detail(&source, &parsed.sessions[0].detail_locator).unwrap();
        let msg = &detail["conversation_messages"][0];
        assert_eq!(msg["text_truncated"], true);
        assert_eq!(
            msg["text"].as_str().unwrap().chars().count(),
            DETAIL_TEXT_LIMIT
        );
    }

    #[test]
    fn 多根去重优先完整转录且来源保持只读() {
        let cli_dir = tempdir().unwrap();
        let app_dir = tempdir().unwrap();
        let cli_db = cli_dir.path().join(SUMMARIES_DB);
        let conn = init_summaries_db(&cli_db, false);
        conn.execute(
            "INSERT INTO conversation_summaries
             (conversation_id, title, preview, step_count, last_modified_time, workspace_uris, source, last_user_input_time)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            rusqlite::params![
                "shared-id",
                "CLI 摘要版",
                "只有预览",
                1,
                "2026-12-03 04:00:00+00:00",
                "[]",
                "CORTEX_TRAJECTORY_SOURCE_CLI",
                "2026-12-03 04:00:00+00:00",
            ],
        )
        .unwrap();
        drop(conn);

        let logs = app_dir
            .path()
            .join("brain")
            .join("shared-id")
            .join(".system_generated")
            .join("logs");
        fs::create_dir_all(&logs).unwrap();
        fs::write(
            logs.join(TRANSCRIPT_FULL),
            json!({
                "step_index": 0,
                "source": "USER_EXPLICIT",
                "type": "USER_INPUT",
                "created_at": "2026-12-03T04:01:00Z",
                "content": "<USER_REQUEST>\n完整转录版提问\n</USER_REQUEST>"
            })
            .to_string(),
        )
        .unwrap();

        let mut store = SessionStore {
            summaries: Vec::new(),
            records: Default::default(),
            sources: Vec::new(),
            sources_config: crate::config::SourceRoots {
                codex: Some(Vec::new()),
                codex_archived: Some(Vec::new()),
                claude: Some(Vec::new()),
                claude_cowork: Some(Vec::new()),
                gemini: Some(Vec::new()),
                grok: Some(Vec::new()),
                pi: Some(Vec::new()),
                omp: Some(Vec::new()),
                kimi: Some(Vec::new()),
                opencode: Some(Vec::new()),
                kilo: Some(Vec::new()),
                zcode: Some(Vec::new()),
                cursor: Some(Vec::new()),
                devin: Some(Vec::new()),
                copilot: Some(Vec::new()),
                hermes: Some(Vec::new()),
                minimax_code: Some(Vec::new()),
                factory_droid: Some(Vec::new()),
                vscode_copilot: Some(Vec::new()),
                deepseek: Some(Vec::new()),
                jetbrains_air: Some(Vec::new()),
                workbuddy: Some(Vec::new()),
                codebuddy: Some(Vec::new()),
                qoder: Some(Vec::new()),
                qoder_cn: Some(Vec::new()),
                qoder_ide: Some(Vec::new()),
                qoder_desktop: Some(Vec::new()),
                antigravity: Some(vec![
                    cli_dir.path().to_string_lossy().into_owned(),
                    app_dir.path().to_string_lossy().into_owned(),
                ]),
            },
            index_cache: IndexCache::disabled(),
            detail_cache: crate::sessions::DetailCache::new(crate::sessions::DETAIL_CACHE_BYTES),
            scan_diagnostics: Default::default(),
        };
        store.refresh().unwrap();
        let detail = store.detail("antigravity:shared-id").unwrap();
        assert_eq!(detail["conversation_messages"][0]["text"], "完整转录版提问");
        assert!(store.delete_session("antigravity:shared-id", None).is_err());
    }

    #[test]
    fn gemini删除同id会话不会误删antigravity转录且监听排除shm() {
        let gemini_root = tempdir().unwrap();
        let ag_root = gemini_root.path().join("antigravity");
        let tmp_dir = gemini_root.path().join("tmp").join("proj-a");
        fs::create_dir_all(&tmp_dir).unwrap();
        fs::write(
            tmp_dir.join("logs.json"),
            json!([
                {
                    "sessionId": "shared-uuid",
                    "messageId": 1,
                    "type": "user",
                    "message": "Gemini 侧提问",
                    "timestamp": "2026-12-03T03:00:00Z"
                }
            ])
            .to_string(),
        )
        .unwrap();

        let brain_dir = ag_root.join("brain").join("shared-uuid");
        let logs_dir = brain_dir.join(".system_generated").join("logs");
        fs::create_dir_all(&logs_dir).unwrap();
        // 带伴随文件的 artifact 组归属明确，删除会话时一并清理；
        // 无伴随证据的裸文件归属无法确认，必须保留。
        let artifact = brain_dir.join("task.md");
        fs::write(&artifact, "旧版 Gemini artifact").unwrap();
        fs::write(
            brain_dir.join("task.md.metadata.json"),
            json!({ "updatedAt": "2026-12-03T03:00:00Z" }).to_string(),
        )
        .unwrap();
        fs::write(brain_dir.join("task.md.resolved"), "已解决的产物").unwrap();
        let stray = brain_dir.join("stray-notes.md");
        fs::write(&stray, "归属不明的裸文件").unwrap();
        let transcript = logs_dir.join(TRANSCRIPT_FULL);
        fs::write(
            &transcript,
            json!({
                "step_index": 0,
                "source": "USER_EXPLICIT",
                "type": "USER_INPUT",
                "created_at": "2026-12-03T04:00:00Z",
                "content": "<USER_REQUEST>\nAntigravity 原始转录\n</USER_REQUEST>"
            })
            .to_string(),
        )
        .unwrap();

        // Gemini 监听规则不匹配 Antigravity 的 -shm / db / .system_generated 转录。
        assert!(!crate::sessions::gemini::matches_path(
            gemini_root.path(),
            &ag_root.join(format!("{SUMMARIES_DB}-shm"))
        ));
        assert!(!crate::sessions::gemini::matches_path(
            gemini_root.path(),
            &transcript
        ));
        assert!(crate::sessions::gemini::matches_path(
            gemini_root.path(),
            &artifact
        ));
        assert!(crate::sessions::gemini::matches_path(
            gemini_root.path(),
            &brain_dir.join("task.md.metadata.json")
        ));
        assert!(crate::sessions::gemini::matches_path(
            gemini_root.path(),
            &brain_dir.join("task.md.resolved")
        ));

        let mut store = SessionStore {
            summaries: Vec::new(),
            records: Default::default(),
            sources: Vec::new(),
            sources_config: crate::config::SourceRoots {
                codex: Some(Vec::new()),
                codex_archived: Some(Vec::new()),
                claude: Some(Vec::new()),
                claude_cowork: Some(Vec::new()),
                gemini: Some(vec![gemini_root.path().to_string_lossy().into_owned()]),
                grok: Some(Vec::new()),
                pi: Some(Vec::new()),
                omp: Some(Vec::new()),
                kimi: Some(Vec::new()),
                opencode: Some(Vec::new()),
                kilo: Some(Vec::new()),
                zcode: Some(Vec::new()),
                cursor: Some(Vec::new()),
                devin: Some(Vec::new()),
                copilot: Some(Vec::new()),
                hermes: Some(Vec::new()),
                minimax_code: Some(Vec::new()),
                factory_droid: Some(Vec::new()),
                vscode_copilot: Some(Vec::new()),
                deepseek: Some(Vec::new()),
                jetbrains_air: Some(Vec::new()),
                workbuddy: Some(Vec::new()),
                codebuddy: Some(Vec::new()),
                qoder: Some(Vec::new()),
                qoder_cn: Some(Vec::new()),
                qoder_ide: Some(Vec::new()),
                qoder_desktop: Some(Vec::new()),
                antigravity: Some(vec![ag_root.to_string_lossy().into_owned()]),
            },
            index_cache: IndexCache::disabled(),
            detail_cache: crate::sessions::DetailCache::new(crate::sessions::DETAIL_CACHE_BYTES),
            scan_diagnostics: Default::default(),
        };
        store.refresh().unwrap();
        assert!(store.detail("gemini:shared-uuid").is_ok());
        assert!(store.detail("antigravity:shared-uuid").is_ok());

        let error = store
            .delete_session_with_backup("gemini:shared-uuid", |_, _, paths| {
                Ok(json!({ "copied_files": paths.len() - 1 }))
            })
            .unwrap_err();
        assert_eq!(error.code, crate::error::ApiError::FILE_CHANGED);
        assert!(artifact.is_file());

        let stray_companion = brain_dir.join("stray-notes.md.metadata.json");
        let error = store
            .delete_session_with_backup("gemini:shared-uuid", |_, _, paths| {
                assert!(!paths.contains(&stray));
                fs::write(&stray_companion, "{}").unwrap();
                Ok(json!({ "copied_files": paths.len() }))
            })
            .unwrap_err();
        assert_eq!(error.code, crate::error::ApiError::FILE_CHANGED);
        assert!(stray.is_file());
        assert!(stray_companion.is_file());
        assert!(artifact.is_file());
        fs::remove_file(stray_companion).unwrap();

        // 从 Gemini 侧永久删除会话，只清理 Gemini 日志和归属确认的顶层 artifact 组，
        // 绝不删除 Antigravity 转录与归属无法确认的裸文件。
        store
            .delete_session_with_backup("gemini:shared-uuid", |_, _, paths| {
                Ok(json!({ "copied_files": paths.len(), "path": "" }))
            })
            .unwrap();
        assert!(!artifact.exists());
        assert!(!brain_dir.join("task.md.metadata.json").exists());
        assert!(!brain_dir.join("task.md.resolved").exists());
        assert!(stray.is_file());
        assert!(transcript.is_file());
        let ag_detail = store.detail("antigravity:shared-uuid").unwrap();
        assert_eq!(
            ag_detail["conversation_messages"][0]["text"],
            "Antigravity 原始转录"
        );
    }

    #[test]
    fn 整源缓存不被同轮回收且热启动保持完整转录优先() {
        let cache_dir = tempdir().unwrap();
        let cache_path = cache_dir.path().join("index.sqlite");
        let cli_dir = tempdir().unwrap();
        let app_dir = tempdir().unwrap();

        let conn = init_summaries_db(&cli_dir.path().join(SUMMARIES_DB), false);
        conn.execute(
            "INSERT INTO conversation_summaries
             (conversation_id, title, preview, step_count, last_modified_time, workspace_uris, source, last_user_input_time)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            rusqlite::params![
                "warm-id",
                "CLI 回退",
                "回退预览",
                1,
                "2026-12-03 04:00:00+00:00",
                "[]",
                "CORTEX_TRAJECTORY_SOURCE_CLI",
                "2026-12-03 04:00:00+00:00",
            ],
        )
        .unwrap();
        drop(conn);

        let logs = app_dir
            .path()
            .join("brain")
            .join("warm-id")
            .join(".system_generated")
            .join("logs");
        fs::create_dir_all(&logs).unwrap();
        fs::write(
            logs.join(TRANSCRIPT_FULL),
            json!({
                "step_index": 0,
                "source": "USER_EXPLICIT",
                "type": "USER_INPUT",
                "created_at": "2026-12-03T04:05:00Z",
                "content": "<USER_REQUEST>\n热启动完整转录\n</USER_REQUEST>"
            })
            .to_string(),
        )
        .unwrap();

        let make_config = || crate::config::SourceRoots {
            codex: Some(Vec::new()),
            codex_archived: Some(Vec::new()),
            claude: Some(Vec::new()),
            claude_cowork: Some(Vec::new()),
            gemini: Some(Vec::new()),
            grok: Some(Vec::new()),
            pi: Some(Vec::new()),
            omp: Some(Vec::new()),
            kimi: Some(Vec::new()),
            opencode: Some(Vec::new()),
            kilo: Some(Vec::new()),
            zcode: Some(Vec::new()),
            cursor: Some(Vec::new()),
            devin: Some(Vec::new()),
            copilot: Some(Vec::new()),
            hermes: Some(Vec::new()),
            minimax_code: Some(Vec::new()),
            factory_droid: Some(Vec::new()),
            vscode_copilot: Some(Vec::new()),
            deepseek: Some(Vec::new()),
            jetbrains_air: Some(Vec::new()),
            workbuddy: Some(Vec::new()),
            codebuddy: Some(Vec::new()),
            qoder: Some(Vec::new()),
            qoder_cn: Some(Vec::new()),
            qoder_ide: Some(Vec::new()),
            qoder_desktop: Some(Vec::new()),
            antigravity: Some(vec![
                cli_dir.path().to_string_lossy().into_owned(),
                app_dir.path().to_string_lossy().into_owned(),
            ]),
        };

        let mut first = SessionStore {
            summaries: Vec::new(),
            records: Default::default(),
            sources: Vec::new(),
            sources_config: make_config(),
            index_cache: IndexCache::open_at(&cache_path),
            detail_cache: crate::sessions::DetailCache::new(crate::sessions::DETAIL_CACHE_BYTES),
            scan_diagnostics: Default::default(),
        };
        first.refresh().unwrap();

        // 冷启动仅调用 warm_from_cache：验证缓存未被同轮 prune_sources 删掉，
        // 且多根去重与全量刷新一致（优先保留带 transcript 的记录）。
        let mut second = SessionStore {
            summaries: Vec::new(),
            records: Default::default(),
            sources: Vec::new(),
            sources_config: make_config(),
            index_cache: IndexCache::open_at(&cache_path),
            detail_cache: crate::sessions::DetailCache::new(crate::sessions::DETAIL_CACHE_BYTES),
            scan_diagnostics: Default::default(),
        };
        second.warm_from_cache();
        let detail = second.detail("antigravity:warm-id").unwrap();
        assert_eq!(detail["conversation_messages"][0]["text"], "热启动完整转录");
    }

    #[test]
    fn 时间戳按真实时间序比较且乱序不倒退() {
        let dir = tempdir().unwrap();
        let db_path = dir.path().join(SUMMARIES_DB);
        let conn = init_summaries_db(&db_path, false);
        conn.execute(
            "INSERT INTO conversation_summaries
             (conversation_id, title, preview, step_count, last_modified_time, workspace_uris, source, last_user_input_time)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            rusqlite::params![
                "time-order",
                "时间序测试",
                "",
                3,
                "2026-12-03 04:00:00.045+00:00",
                "[]",
                "",
                "2026-12-03 04:00:00+00:00",
            ],
        )
        .unwrap();
        drop(conn);

        let logs = dir
            .path()
            .join("brain")
            .join("time-order")
            .join(".system_generated")
            .join("logs");
        fs::create_dir_all(&logs).unwrap();
        let lines = [
            // 较晚的记录带 +08:00 时区偏移（等价 UTC 04:00:00.500Z）
            json!({
                "step_index": 0,
                "source": "USER_EXPLICIT",
                "type": "USER_INPUT",
                "created_at": "2026-12-03T12:00:00.500+08:00",
                "content": "<USER_REQUEST>\n首条乱序\n</USER_REQUEST>"
            })
            .to_string(),
            // 较早的记录（UTC 04:00:00Z）
            json!({
                "step_index": 1,
                "source": "MODEL",
                "type": "PLANNER_RESPONSE",
                "created_at": "2026-12-03T04:00:00Z",
                "content": "较早时间回复"
            })
            .to_string(),
        ];
        fs::write(logs.join(TRANSCRIPT_FULL), lines.join("\n")).unwrap();

        let source = antigravity_source(dir.path().to_path_buf());
        let parsed = parse_source(&source, &IndexCache::disabled()).unwrap();
        let summary = &parsed.sessions[0].summary;
        assert_eq!(summary["timestamp"], "2026-12-03T04:00:00Z");
        assert_eq!(summary["last_timestamp"], "2026-12-03T12:00:00.500+08:00");

        // 通用解析入口应显式拒绝 Antigravity，走聚合来源定位器。
        assert!(crate::sessions::parse_summary(&logs.join(TRANSCRIPT_FULL), &source).is_err());
        assert!(crate::sessions::parse_detail(&logs.join(TRANSCRIPT_FULL), &source).is_err());
    }

    #[test]
    fn 区分_cli_与桌面导入来源并写入恢复门控字段() {
        let dir = tempdir().unwrap();
        let db_path = dir.path().join("conversation_summaries.db");
        let conn = Connection::open(&db_path).unwrap();
        conn.execute(
            "create table conversation_summaries (
                conversation_id text primary key,
                title text,
                preview text,
                workspace_uris text,
                last_modified_time text,
                last_user_input_time text,
                parent_conversation_id text,
                nesting_depth integer,
                source text,
                step_count integer
            )",
            [],
        )
        .unwrap();
        conn.execute(
            "insert into conversation_summaries values
                ('conv-cli', 'CLI 会话', 'cli preview', '[]', '2026-12-03T04:00:00Z', '2026-12-03T04:00:00Z', null, 0, 'ANTIGRAVITY_CLI', 2),
                ('conv-ide', '桌面会话', 'ide preview', '[]', '2026-12-03T04:00:00Z', '2026-12-03T04:00:00Z', null, 0, 'DESKTOP_IMPORT', 2)",
            [],
        )
        .unwrap();
        drop(conn);

        for id in ["conv-cli", "conv-ide"] {
            let logs = dir
                .path()
                .join("brain")
                .join(id)
                .join(".system_generated")
                .join("logs");
            fs::create_dir_all(&logs).unwrap();
            let line = json!({
                "step_index": 0,
                "source": "USER_EXPLICIT",
                "type": "USER_INPUT",
                "created_at": "2026-12-03T04:00:00Z",
                "content": "<USER_REQUEST>\n测试消息\n</USER_REQUEST>"
            })
            .to_string();
            fs::write(logs.join(TRANSCRIPT_FULL), line).unwrap();
        }

        let source = antigravity_source(dir.path().to_path_buf());
        let parsed = parse_source(&source, &IndexCache::disabled()).unwrap();
        let cli = parsed
            .sessions
            .iter()
            .find(|item| item.summary["id"] == "conv-cli")
            .unwrap();
        let ide = parsed
            .sessions
            .iter()
            .find(|item| item.summary["id"] == "conv-ide")
            .unwrap();

        assert_eq!(cli.summary["originator"], "antigravity_cli");
        assert_eq!(cli.summary["antigravity_import"], false);
        assert_eq!(cli.summary["resume_supported"], true);
        assert!(crate::resume::session_resume_supported(&cli.summary));

        assert_eq!(ide.summary["antigravity_import"], true);
        assert_eq!(ide.summary["resume_supported"], false);
        assert!(!crate::resume::session_resume_supported(&ide.summary));
    }

    #[test]
    #[ignore = "本机 Antigravity 只读验证，只输出数量"]
    fn 本机只读验证() {
        let home = dirs::home_dir().expect("home dir");
        let roots = default_roots(&home);
        let mut total_sessions = 0_usize;
        let mut transcript_sessions = 0_usize;
        let mut fts_sessions = 0_usize;
        let mut total_errors = 0_usize;
        for root in roots {
            if !root.exists() {
                continue;
            }
            let source = antigravity_source(root.clone());
            let parsed = parse_source(&source, &IndexCache::disabled()).unwrap();
            total_errors += parsed.errors.len();
            for session in &parsed.sessions {
                total_sessions += 1;
                if session.detail_locator.transcript_path.is_some() {
                    transcript_sessions += 1;
                } else {
                    fts_sessions += 1;
                }
                let detail = parse_detail(&source, &session.detail_locator).unwrap();
                assert!(detail["conversation_messages"].is_array());
            }
            eprintln!(
                "antigravity root={:?}: sessions={}, errors={}",
                root,
                parsed.sessions.len(),
                parsed.errors.len()
            );
        }
        eprintln!(
            "antigravity total: sessions={total_sessions}, transcript={transcript_sessions}, fallback={fts_sessions}, errors={total_errors}"
        );
        assert_eq!(total_errors, 0);
    }
}
