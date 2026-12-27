//! Factory Droid CLI 本地会话适配器。
//!
//! 仅限本机只读访问 `~/.factory/sessions/<project>/<session-id>.jsonl`：
//! - 严格白名单字段提取（`sessionId`/`id`、`cwd`、`title`、`model`、消息与工具）
//! - 绝不解析或泄漏全局/会话认证 `settings.json` 中的 token、API key 或凭据
//! - 保持 local-first / no-network，不启动 droid agent 或下载云端记录
//! - 仅对明确存在本地转录且非远端占位的会话开放 `droid --resume <id>`

use std::{
    fs,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::{
    DETAIL_EVENT_LIMIT, DETAIL_MESSAGE_LIMIT, HeadTail, ParseState, SEARCH_TEXT_LIMIT, Source,
    append_limited, attach_message_key, error_text, message_value, summary_search_text,
    timestamp_from_millis, truncate_message,
};
use crate::cache::IndexCache;

const MAX_JSONL_BYTES: u64 = 32 * 1024 * 1024;
const REMOTE_UNSUPPORTED_REASON: &str =
    "该 Factory Droid 会话为远端/云端记录或缺少本地转录，不支持本地终端恢复";

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct DetailLocator {
    session_id: String,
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

struct ParsedDroidFile {
    id: String,
    path: PathBuf,
    title: String,
    cwd: String,
    model: String,
    created_at: String,
    updated_at: String,
    is_remote_only: bool,
    has_local_transcript: bool,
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
        return Err("Factory Droid 数据根目录不能是符号链接".to_string());
    }
    let canonical_root = fs::canonicalize(root).map_err(error_text)?;
    let relative = target
        .strip_prefix(root)
        .or_else(|_| target.strip_prefix(&canonical_root))
        .map_err(|_| "Factory Droid 会话路径超出授权根目录范围".to_string())?;
    let mut current = root.to_path_buf();
    for component in relative.components() {
        match component {
            std::path::Component::Normal(part) => {
                current.push(part);
                if is_symlink(&current) {
                    return Err("Factory Droid 会话路径不能包含符号链接".to_string());
                }
            }
            std::path::Component::CurDir => {}
            _ => return Err("Factory Droid 会话路径包含非法组件".to_string()),
        }
    }
    let canonical_target = fs::canonicalize(&current).map_err(error_text)?;
    if !canonical_target.starts_with(&canonical_root) {
        return Err("Factory Droid 会话路径解析后超出授权根目录范围".to_string());
    }
    Ok(current)
}

fn safe_file(path: &Path) -> bool {
    !is_symlink(path) && path.is_file()
}

fn safe_dir(path: &Path) -> bool {
    !is_symlink(path) && path.is_dir()
}

pub(super) fn sessions_root(root: &Path) -> PathBuf {
    let nested = root.join("sessions");
    if safe_dir(&nested) {
        nested
    } else {
        root.to_path_buf()
    }
}

pub(super) fn matches_path(root: &Path, path: &Path) -> bool {
    if !path.starts_with(root) {
        return false;
    }
    path.extension().and_then(|ext| ext.to_str()) == Some("jsonl")
}

fn discover_jsonl_files(root: &Path) -> Vec<PathBuf> {
    if !safe_dir(root) {
        return Vec::new();
    }
    let mut files = Vec::new();
    let Ok(projects) = fs::read_dir(root) else {
        return files;
    };
    for entry in projects.filter_map(Result::ok) {
        let path = entry.path();
        if safe_file(&path) && path.extension().and_then(|e| e.to_str()) == Some("jsonl") {
            files.push(path);
            continue;
        }
        if !safe_dir(&path) {
            continue;
        }
        let Ok(children) = fs::read_dir(&path) else {
            continue;
        };
        for child in children.filter_map(Result::ok) {
            let child_path = child.path();
            if safe_file(&child_path)
                && child_path.extension().and_then(|e| e.to_str()) == Some("jsonl")
            {
                files.push(child_path);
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
    let files = discover_jsonl_files(root);
    if files.is_empty() {
        return Some("empty".to_string());
    }
    let mut hasher = Sha256::new();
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
        }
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
    let mut sessions = Vec::new();
    for file in discover_jsonl_files(&source.root) {
        match parse_droid_file(&file) {
            Ok(Some(parsed)) => sessions.push(build_parsed_session(parsed, source)),
            Ok(None) => {}
            Err(error) => errors.push((file.to_string_lossy().into_owned(), error)),
        }
    }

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
    let parsed = parse_droid_file(&verified_path)?
        .ok_or_else(|| format!("Factory Droid 会话 {} 为空", locator.session_id))?;

    let mut state = build_parse_state(&parsed);
    let mut messages = HeadTail::new(DETAIL_MESSAGE_LIMIT);
    let mut events = HeadTail::new(DETAIL_EVENT_LIMIT);
    for (index, mut message) in parsed.messages.iter().cloned().enumerate() {
        crate::request_control::check()?;
        state.accept_message(message.clone());
        attach_message_key(
            &mut message,
            json!({
                "source_kind": source.kind,
                "session_id": parsed.id,
                "index": index,
            }),
        );
        visitor(&message);
        truncate_message(&mut message);
        messages.push(message);
    }
    for (index, event) in parsed.raw_events.iter().enumerate() {
        events.push(json!({
            "line_number": index + 1,
            "timestamp": event["timestamp"],
            "type": event["type"].as_str().unwrap_or("event"),
            "payload": event,
        }));
    }

    let mut summary = finalize_summary(&state, &parsed, source);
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

fn build_parse_state(parsed: &ParsedDroidFile) -> ParseState {
    let mut state = ParseState::new(&parsed.path);
    state.id = parsed.id.clone();
    state.cwd = parsed.cwd.clone();
    state.custom_title = parsed.title.clone();
    state.timestamp = parsed.created_at.clone();
    state.last_timestamp = if parsed.updated_at.is_empty() {
        parsed.created_at.clone()
    } else {
        parsed.updated_at.clone()
    };
    if !parsed.model.is_empty() {
        state.provider = parsed
            .model
            .split_once('/')
            .map(|(p, _)| p.to_string())
            .unwrap_or_else(|| "factory".to_string());
    }
    state
}

fn finalize_summary(state: &ParseState, parsed: &ParsedDroidFile, source: &Source) -> Value {
    let mut summary = state.summary(&parsed.path, source);
    if !parsed.title.trim().is_empty() {
        summary["title"] = Value::String(parsed.title.clone());
    }
    if !parsed.model.is_empty() {
        summary["model"] = Value::String(parsed.model.clone());
    }
    summary["source_read_only"] = Value::Bool(true);
    let local_resumable = parsed.has_local_transcript && !parsed.is_remote_only;
    if local_resumable
        && let Some(command) = crate::resume::factory_droid_resume_command(&parsed.path, &parsed.id)
    {
        summary["resume_supported"] = Value::Bool(true);
        summary["resume_command"] = Value::String(command);
    } else {
        summary["resume_supported"] = Value::Bool(false);
        summary["resume_unsupported_reason"] = Value::String(REMOTE_UNSUPPORTED_REASON.to_string());
    }
    summary
}

fn build_parsed_session(parsed: ParsedDroidFile, source: &Source) -> ParsedSession {
    let mut state = build_parse_state(&parsed);
    let mut hasher = Sha256::new();
    hasher.update(parsed.id.as_bytes());
    hasher.update(parsed.title.as_bytes());
    hasher.update(parsed.cwd.as_bytes());
    for message in &parsed.messages {
        state.accept_message(message.clone());
        hasher.update(message.to_string().as_bytes());
    }
    let summary = finalize_summary(&state, &parsed, source);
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
        path: parsed.path.clone(),
        locator: DetailLocator {
            session_id: parsed.id,
            path: parsed.path,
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

/// 仅从会话伴随 `.settings.json` 提取白名单元信息，绝不读取认证/密钥字段。
fn read_sidecar_whitelist_meta(
    jsonl_path: &Path,
) -> (Option<String>, Option<String>, Option<String>) {
    let Some(stem) = jsonl_path.file_stem().and_then(|s| s.to_str()) else {
        return (None, None, None);
    };
    let sidecar = jsonl_path.with_file_name(format!("{stem}.settings.json"));
    if !safe_file(&sidecar) {
        return (None, None, None);
    }
    let Ok(text) = fs::read_to_string(&sidecar) else {
        return (None, None, None);
    };
    let Ok(val) = serde_json::from_str::<Value>(&text) else {
        return (None, None, None);
    };
    (
        val["cwd"].as_str().map(str::to_string),
        val["title"].as_str().map(str::to_string),
        val["model"].as_str().map(str::to_string),
    )
}

/// 构造脱敏后的白名单原始事件（剔除任何未知/认证相关字段）。
fn sanitized_event(record: &Value, ts: &str) -> Value {
    let mut obj = serde_json::Map::new();
    for key in ["type", "role", "sessionId", "id", "cwd", "title", "model"] {
        if let Some(v) = record.get(key) {
            obj.insert(key.to_string(), v.clone());
        }
    }
    if !ts.is_empty() {
        obj.insert("timestamp".to_string(), json!(ts));
    }
    Value::Object(obj)
}

fn parse_droid_file(path: &Path) -> Result<Option<ParsedDroidFile>, String> {
    let meta = fs::metadata(path).map_err(error_text)?;
    if meta.len() > MAX_JSONL_BYTES {
        return Err(format!(
            "Factory Droid 会话超过大小上限：{}",
            path.display()
        ));
    }
    let text = fs::read_to_string(path).map_err(error_text)?;
    if text.trim().is_empty() {
        return Ok(None);
    }

    let fallback_id = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("droid-session")
        .to_string();
    let (sidecar_cwd, sidecar_title, sidecar_model) = read_sidecar_whitelist_meta(path);

    let mut id = fallback_id;
    let mut cwd = sidecar_cwd.unwrap_or_default();
    let mut title = sidecar_title.unwrap_or_default();
    let mut model = sidecar_model.unwrap_or_default();
    let mut created_at = String::new();
    let mut updated_at = String::new();
    let mut is_remote_only = false;
    let mut messages = Vec::new();
    let mut raw_events = Vec::new();

    for line in text.lines() {
        if line.trim().is_empty() {
            continue;
        }
        let Ok(record) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let ts = normalize_timestamp(
            record
                .get("timestamp")
                .or_else(|| record.get("createdAt"))
                .unwrap_or(&Value::Null),
        );
        if created_at.is_empty() && !ts.is_empty() {
            created_at = ts.clone();
        }
        if !ts.is_empty() {
            updated_at = ts.clone();
        }

        if let Some(v) = record["sessionId"]
            .as_str()
            .or_else(|| record["session_id"].as_str())
            && !v.trim().is_empty()
        {
            id = v.to_string();
        }
        if cwd.is_empty()
            && let Some(v) = record["cwd"].as_str()
        {
            cwd = v.to_string();
        }
        if title.is_empty()
            && let Some(v) = record["title"]
                .as_str()
                .or_else(|| record["sessionTitle"].as_str())
        {
            title = v.to_string();
        }
        if model.is_empty()
            && let Some(v) = record["model"].as_str()
        {
            model = v.to_string();
        }
        if record["remote"].as_bool() == Some(true)
            || record["cloudOnly"].as_bool() == Some(true)
            || record["storage"].as_str() == Some("remote")
        {
            is_remote_only = true;
        }

        raw_events.push(sanitized_event(&record, &ts));

        // 提取消息与工具调用（支持顶层 message 字段或直接 role/content）
        let msg_obj = record.get("message").unwrap_or(&record);
        let role = msg_obj["role"].as_str().or_else(|| {
            match record["type"].as_str().unwrap_or_default() {
                "user" | "user_message" => Some("user"),
                "assistant" | "assistant_message" => Some("assistant"),
                "tool_call" | "tool_result" => Some("tool"),
                _ => None,
            }
        });
        let Some(role) = role else {
            continue;
        };

        let content = msg_obj.get("content").unwrap_or(&Value::Null);
        if let Some(s) = content.as_str() {
            if !s.trim().is_empty() {
                messages.push(message_value(
                    role,
                    s,
                    &ts,
                    "factory_droid",
                    "text",
                    role == "system",
                ));
            }
            continue;
        }
        if let Some(blocks) = content.as_array() {
            for block in blocks {
                match block["type"].as_str().unwrap_or("text") {
                    "text" => {
                        let text = block["text"].as_str().unwrap_or_default();
                        if !text.trim().is_empty() {
                            messages.push(message_value(
                                role,
                                text,
                                &ts,
                                "factory_droid",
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
                            messages.push(message_value(
                                "assistant",
                                text,
                                &ts,
                                "factory_droid",
                                "thinking",
                                true,
                            ));
                        }
                    }
                    "tool_use" | "tool_call" => {
                        let name = block["name"].as_str().unwrap_or("tool");
                        let input = block
                            .get("input")
                            .or_else(|| block.get("arguments"))
                            .map(|v| {
                                v.as_str().map(str::to_string).unwrap_or_else(|| {
                                    serde_json::to_string_pretty(v).unwrap_or_default()
                                })
                            })
                            .unwrap_or_default();
                        let mut msg = message_value(
                            "tool",
                            format!("{name}\n{input}").trim(),
                            &ts,
                            "factory_droid",
                            "tool_call",
                            false,
                        );
                        msg["tool_name"] = json!(name);
                        if let Some(call_id) = block["id"].as_str() {
                            msg["tool_call_id"] = json!(call_id);
                        }
                        messages.push(msg);
                    }
                    "tool_result" => {
                        let out_text = block["content"]
                            .as_str()
                            .or_else(|| block["output"].as_str())
                            .unwrap_or_default();
                        let mut msg = message_value(
                            "tool",
                            out_text,
                            &ts,
                            "factory_droid",
                            "tool_result",
                            false,
                        );
                        if let Some(call_id) = block["tool_use_id"]
                            .as_str()
                            .or_else(|| block["callId"].as_str())
                        {
                            msg["tool_call_id"] = json!(call_id);
                        }
                        messages.push(msg);
                    }
                    _ => {}
                }
            }
        }
    }

    let has_local_transcript = !messages.is_empty();
    if !has_local_transcript && !is_remote_only {
        return Ok(None);
    }

    Ok(Some(ParsedDroidFile {
        id,
        path: path.to_path_buf(),
        title,
        cwd,
        model,
        created_at,
        updated_at,
        is_remote_only,
        has_local_transcript,
        messages,
        raw_events,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sessions::SourceFormat;
    use tempfile::tempdir;

    #[test]
    fn 解析本地_droid_jsonl_白名单隔离认证配置并区分远端会话() {
        let dir = tempdir().unwrap();
        let factory = dir.path().join(".factory");
        let proj = factory.join("sessions/my-project");
        fs::create_dir_all(&proj).unwrap();

        // 全局认证 settings.json 与会话伴随 settings.json 含敏感凭据，绝不能泄漏。
        fs::write(
            factory.join("settings.json"),
            r#"{"authToken":"factory-global-secret"}"#,
        )
        .unwrap();
        fs::write(
            proj.join("ses-local-1.settings.json"),
            json!({
                "cwd": "/work/factory-repo",
                "title": "本地 Droid 调试",
                "model": "anthropic/claude-opus-4",
                "apiKey": "sk-factory-sidecar-secret"
            })
            .to_string(),
        )
        .unwrap();

        // 1. 明确本地有 transcript 的会话
        let local_lines = [
            json!({"type":"session_start","sessionId":"ses-local-1","timestamp":1787184000000_i64}).to_string(),
            json!({"type":"message","timestamp":1787184001000_i64,"message":{"role":"user","content":"检查 Droid 本地会话"}}).to_string(),
            json!({"type":"message","timestamp":1787184002000_i64,"message":{"role":"assistant","content":[
                {"type":"tool_use","id":"c1","name":"Read","input":{"file":"main.rs"}},
                {"type":"text","text":"已完成分析"}
            ]}}).to_string(),
            json!({"type":"message","timestamp":1787184003000_i64,"message":{"role":"user","content":[
                {"type":"tool_result","tool_use_id":"c1","content":"fn main() {}"}
            ]}}).to_string(),
        ]
        .join("\n");
        fs::write(proj.join("ses-local-1.jsonl"), local_lines).unwrap();

        // 2. 远端无本地 transcript 的会话占位
        let remote_line = json!({
            "type": "session_start",
            "sessionId": "ses-remote-1",
            "title": "远端云会话",
            "remote": true,
            "timestamp": 1787185000000_i64
        })
        .to_string();
        fs::write(proj.join("ses-remote-1.jsonl"), remote_line).unwrap();

        let source = Source {
            kind: "factory_droid",
            display_name: "Factory Droid",
            root: sessions_root(&factory),
            format: SourceFormat::FactoryDroid,
            archived: false,
        };
        let cache = IndexCache::open_at(&dir.path().join("cache.sqlite"));
        let parsed = parse_source(&source, &cache).unwrap();
        assert!(parsed.errors.is_empty());
        assert_eq!(parsed.sessions.len(), 2);

        for session in &parsed.sessions {
            assert!(!session.search_text.contains("factory-global-secret"));
            assert!(!session.search_text.contains("sk-factory-sidecar-secret"));
        }

        let local = parsed
            .sessions
            .iter()
            .find(|s| s.summary["id"] == "ses-local-1")
            .unwrap();
        assert_eq!(local.summary["title"], "本地 Droid 调试");
        assert_eq!(local.summary["cwd"], "/work/factory-repo");
        assert_eq!(local.summary["resume_supported"], true);
        assert_eq!(
            local.summary["resume_command"],
            "droid --resume ses-local-1"
        );
        assert!(local.search_text.contains("检查 Droid 本地会话"));

        let remote = parsed
            .sessions
            .iter()
            .find(|s| s.summary["id"] == "ses-remote-1")
            .unwrap();
        assert_eq!(remote.summary["resume_supported"], false);
        assert!(
            remote.summary["resume_unsupported_reason"]
                .as_str()
                .unwrap()
                .contains("远端")
        );

        // 详情与导出一致且不泄漏凭据
        let mut exported = Vec::new();
        let detail =
            visit_detail(&source, &local.locator, &mut |m| exported.push(m.clone())).unwrap();
        assert_eq!(
            detail["conversation_messages"].as_array().unwrap().len(),
            exported.len()
        );
        assert_eq!(exported.len(), 4);
        assert!(!detail.to_string().contains("sk-factory-sidecar-secret"));

        // 刷新缓存失效验证
        assert!(cached_source(&source, &cache).is_some());
        fs::write(
            proj.join("ses-local-2.jsonl"),
            json!({"type":"message","sessionId":"ses-local-2","message":{"role":"user","content":"新增"}}).to_string(),
        )
        .unwrap();
        assert!(cached_source(&source, &cache).is_none());
    }
}
