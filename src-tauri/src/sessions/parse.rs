//! 通用会话解析:摘要/详情分发、ParseState 归约、消息构造与长会话截断。
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::fs::File;
use std::io::{self, BufRead, BufReader, Read};
use std::path::Path;

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::activity::ActivityLedger;
use super::usage::{TokenUsage, UsageLedger};

use super::claude_legacy::{parse_legacy_claude_summary, visit_legacy_claude_detail};
use super::codex_history::{self, History};
use super::helpers::{
    compact, compact_title, error_text, is_synthetic_context, nullable_string, string_at,
};
use super::roots::is_compressed_codex_rollout;
use super::{
    DETAIL_EVENT_LIMIT, DETAIL_MESSAGE_LIMIT, DETAIL_TEXT_LIMIT, SEARCH_TEXT_LIMIT, Source,
    SourceFormat, claude_cowork, copilot, deepseek, grok, jetbrains_air, kimi, pi, vscode_copilot,
    workbuddy,
};

mod append;
pub(crate) use append::AppendCache;

pub(crate) struct ParseState {
    pub(crate) id: String,
    pub(crate) timestamp: String,
    pub(crate) last_timestamp: String,
    pub(crate) cwd: String,
    pub(crate) provider: String,
    pub(crate) originator: String,
    pub(crate) hidden: bool,
    pub(crate) hidden_reason: String,
    pub(crate) force_sidechain: bool,
    pub(crate) saw_sidechain: bool,
    pub(crate) saw_primary: bool,
    pub(crate) fallback_id: String,
    pub(crate) parent_session_id: String,
    pub(crate) agent_id: String,
    pub(crate) event_count: usize,
    /// 完整遍历中累计的解析失败数；raw_events 有界窗口不能反推它。
    pub(crate) parse_errors: usize,
    /// 已解码前缀之后的读取中断数（撕裂尾帧、非 UTF-8 行等），
    /// 与 parse_errors 分别统计，同样不能从有界窗口反推。
    pub(crate) read_errors: usize,
    pub(crate) message_count: u64,
    pub(crate) context_count: u64,
    pub(crate) input_tokens: u64,
    pub(crate) output_tokens: u64,
    pub(crate) cached_input_tokens: u64,
    pub(super) usage: UsageLedger,
    pub(super) activity: ActivityLedger,
    pub(crate) roles: BTreeMap<String, u64>,
    /// 按工具名（小写归并）统计调用次数；仅计调用，不计结果。
    pub(crate) tool_counts: BTreeMap<String, u64>,
    /// shell 类调用提取的命令首词计数（如 adb/python），非全部工具。
    pub(crate) command_counts: BTreeMap<String, u64>,
    pub(crate) tool_last_used: BTreeMap<String, String>,
    pub(crate) command_last_used: BTreeMap<String, String>,
    /// Claude Code 的显式标题事件：用户重命名优先于 AI 生成标题。
    pub(crate) custom_title: String,
    pub(crate) ai_title: String,
    pub(crate) first_user: String,
    pub(crate) first_assistant: String,
    pub(crate) first_message: String,
    pub(crate) search_text: String,
    pub(crate) tool_names: HashMap<String, String>,
    pub(crate) previous_message: Option<(String, String, String)>,
    /// Claude 流式会把同一次 API 响应写多行（usage 完全相同），
    /// 按 message.id 去重避免重复计数。
    pub(crate) counted_response_ids: BTreeSet<String>,
    /// 最近一次 turn_context/session_meta 记录的模型名；Codex 的
    /// token_count 事件本身不带模型，按它归属用量用于成本估算。
    pub(crate) current_model: String,
}

/// 解压后单行最多 32 MiB，为内嵌图片的 Base64 编码预留空间。
pub(super) const MAX_COMPRESSED_LINE_BYTES: u64 = 32 * 1024 * 1024;

pub(super) fn rollout_reader(path: &Path) -> Result<Box<dyn BufRead>, String> {
    rollout_reader_for(path, File::open(path).map_err(error_text)?)
}

/// 已打开的转录文件按扩展名选择解压方式；调用方可在交给读取器之前
/// 从同一句柄取文件指纹。
pub(super) fn rollout_reader_for(path: &Path, file: File) -> Result<Box<dyn BufRead>, String> {
    let reader = BufReader::new(file);
    if !is_compressed_codex_rollout(path) {
        return Ok(Box::new(reader));
    }
    let decoder = zstd::stream::Decoder::with_buffer(reader).map_err(error_text)?;
    Ok(Box::new(BufReader::new(decoder)))
}

pub(crate) fn jsonl_lines(
    path: &Path,
) -> Result<Box<dyn Iterator<Item = io::Result<String>>>, String> {
    let mut reader = rollout_reader(path)?;
    if !is_compressed_codex_rollout(path) {
        return Ok(Box::new(reader.lines()));
    }
    let mut finished = false;
    Ok(Box::new(std::iter::from_fn(move || {
        if finished {
            return None;
        }
        let mut line = Vec::new();
        let result = (&mut reader)
            .take(MAX_COMPRESSED_LINE_BYTES + 1)
            .read_until(b'\n', &mut line);
        let line = match result {
            Ok(0) => {
                finished = true;
                return None;
            }
            Ok(bytes) if bytes as u64 <= MAX_COMPRESSED_LINE_BYTES => {
                if line.last() == Some(&b'\n') {
                    line.pop();
                    if line.last() == Some(&b'\r') {
                        line.pop();
                    }
                }
                String::from_utf8(line)
                    .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
            }
            Ok(_) => Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "压缩会话解压后的单行超过 32 MiB",
            )),
            Err(error) => Err(error),
        };
        finished = line.is_err();
        Some(line)
    })))
}

pub(crate) fn codex_rollout_session_id(path: &Path) -> Result<String, String> {
    let mut session_id = None;
    for line in jsonl_lines(path)? {
        if let Ok(record) = serde_json::from_str::<Value>(&line.map_err(error_text)?)
            && record["type"] == "session_meta"
            && let Some(id) = string_at(&record, &["payload", "id"])
        {
            if id.is_empty() || session_id.as_ref().is_some_and(|previous| previous != &id) {
                return Err(format!("会话副本的 ID 缺失或冲突（{}）", path.display()));
            }
            session_id = Some(id);
        }
    }
    session_id.ok_or_else(|| format!("无法确认会话副本的 ID（{}）", path.display()))
}

#[derive(Default)]
struct CodexRollback {
    discarded: BTreeMap<usize, usize>,
    line_count: usize,
    present: bool,
}

impl CodexRollback {
    fn read(lines: impl Iterator<Item = io::Result<String>>) -> Result<Self, String> {
        let mut replay = Self::default();
        let mut turns = Vec::new();
        let mut pending_user = None;
        let mut pending_context = None;
        for (index, line) in lines.enumerate() {
            crate::request_control::check()?;
            replay.line_count = index + 1;
            let Ok(line) = line else { break };
            if !line.contains("response_item")
                && !line.contains("event_msg")
                && !line.contains("turn_context")
            {
                continue;
            }
            if ![
                "thread_rolled_back",
                "user_message",
                "\"user\"",
                "\"developer\"",
                "UserMessage",
                "agent_message",
                "trigger_turn",
                "turn_context",
                "turn_started",
                "task_started",
                "turn_complete",
                "task_complete",
                "turn_aborted",
            ]
            .iter()
            .any(|kind| line.contains(kind))
            {
                // 工具和模型输出会断开前置上下文与下一次输入的关联。
                if line.contains("response_item") {
                    pending_context = None;
                    pending_user = None;
                }
                continue;
            }
            let Ok(record) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            let payload = &record["payload"];
            let kind = (
                record["type"].as_str().unwrap_or_default(),
                payload["type"].as_str().unwrap_or_default(),
            );
            if kind == ("event_msg", "thread_rolled_back") {
                let Some(count) = payload["num_turns"].as_u64().filter(|count| *count > 0) else {
                    continue;
                };
                replay.present = true;
                let keep = turns
                    .len()
                    .saturating_sub(usize::try_from(count).unwrap_or(usize::MAX));
                if let Some(start) = turns.get(keep).copied() {
                    replay.discarded.split_off(&start);
                    replay.discarded.insert(start, index);
                    turns.truncate(keep);
                }
                pending_user = None;
                pending_context = None;
                continue;
            }
            if matches!(kind, ("event_msg", "turn_started" | "task_started")) {
                pending_context.get_or_insert(index);
                pending_user = None;
                continue;
            }
            if kind.0 == "turn_context" {
                pending_context.get_or_insert(index);
                continue;
            }
            let completed =
                kind == ("event_msg", "item_completed") && payload["item"]["type"] == "UserMessage";
            let event = kind == ("event_msg", "user_message") || completed;
            let response = kind == ("response_item", "message") && payload["role"] == "user";
            if kind.0 == "response_item"
                && payload["metadata"]["realtime_session_end_input"] == true
            {
                continue;
            }
            let communication = kind == ("response_item", "agent_message")
                || kind == ("response_item", "message")
                    && payload["role"] == "assistant"
                    && is_codex_agent_communication(&payload["content"]);
            let developer = kind == ("response_item", "message") && payload["role"] == "developer";
            if developer {
                pending_context.get_or_insert(index);
                pending_user = None;
                continue;
            }
            if !event && !response && !communication {
                pending_user = None;
                if kind.0 == "response_item"
                    || matches!(
                        kind.1,
                        "agent_message" | "turn_complete" | "task_complete" | "turn_aborted"
                    )
                {
                    pending_context = None;
                }
                continue;
            }
            let text = if completed {
                extract_text(&payload["item"]["content"]).unwrap_or_default()
            } else if event {
                payload["message"].as_str().unwrap_or_default().to_owned()
            } else {
                extract_text(&payload["content"]).unwrap_or_default()
            };
            if response
                && (is_synthetic_context(&text)
                    || [
                        "<skill>",
                        "<user_shell_command>",
                        "<turn_aborted>",
                        "<subagent_notification>",
                        "<goal_context>",
                        "<external_",
                        "<codex_internal_context",
                        "<hook_prompt",
                    ]
                    .iter()
                    .any(|prefix| text.trim_start().starts_with(prefix)))
            {
                pending_context.get_or_insert(index);
                pending_user = None;
                continue;
            }
            // 同一轮输入可能保存多种表示。日志噪声不影响配对，输出和轮次边界结束配对。
            let fingerprint = Sha256::digest(text.trim().as_bytes());
            let shape = if response {
                1
            } else if completed {
                2
            } else {
                4
            };
            if !communication
                && let Some((previous, shapes)) = &mut pending_user
                && *previous == fingerprint
                && *shapes & shape == 0
            {
                *shapes |= shape;
            } else {
                turns.push(pending_context.take().unwrap_or(index));
                pending_user = (!communication).then_some((fingerprint, shape));
            }
        }
        Ok(replay)
    }

    fn discards(&self, index: usize) -> bool {
        self.discarded
            .range(..=index)
            .next_back()
            .is_some_and(|(_, end)| index < *end)
    }

    fn apply_summary(&self, summary: &mut Value, path: &Path) {
        if self.present || is_compressed_codex_rollout(path) {
            summary["message_permanent_delete_supported"] = Value::Bool(false);
        }
    }
}

fn is_codex_agent_communication(content: &Value) -> bool {
    let Some([item]) = content.as_array().map(Vec::as_slice) else {
        return false;
    };
    matches!(item["type"].as_str(), Some("input_text" | "output_text"))
        && item["text"]
            .as_str()
            .and_then(|text| serde_json::from_str::<Value>(text).ok())
            .is_some_and(|value| {
                value["author"].is_string()
                    && value["recipient"].is_string()
                    && value["content"].is_string()
                    && value["trigger_turn"].is_boolean()
            })
}

pub(super) fn codex_allows_message_deletion(path: &Path) -> Result<bool, String> {
    if is_compressed_codex_rollout(path) {
        return Ok(false);
    }
    let header = codex_history::session_header(path)?;
    Ok(header["history_mode"] != "paginated"
        && header["history_base"].is_null()
        && !CodexRollback::read(jsonl_lines(path)?)?.present)
}

fn session_lines(
    path: &Path,
    history: Option<&History>,
) -> Result<Box<dyn Iterator<Item = io::Result<String>>>, String> {
    match history {
        Some(history) => history.lines(),
        None => jsonl_lines(path),
    }
}

pub(super) fn codex_line_is_active(
    path: &Path,
    history: Option<&History>,
    index: usize,
) -> Result<bool, String> {
    let replay = CodexRollback::read(session_lines(path, history)?)?;
    Ok(index < replay.line_count && !replay.discards(index))
}

impl ParseState {
    pub(crate) fn new(path: &Path) -> Self {
        let fallback_id = path
            .file_stem()
            .and_then(|value| value.to_str())
            .unwrap_or("unknown");
        let fallback_id = fallback_id
            .strip_suffix(".jsonl")
            .unwrap_or(fallback_id)
            .to_string();
        let force_sidechain = path
            .components()
            .any(|component| component.as_os_str() == "subagents");
        Self {
            id: fallback_id.clone(),
            timestamp: String::new(),
            last_timestamp: String::new(),
            cwd: String::new(),
            provider: "unknown".into(),
            originator: String::new(),
            hidden: false,
            hidden_reason: String::new(),
            force_sidechain,
            saw_sidechain: force_sidechain,
            saw_primary: false,
            fallback_id,
            parent_session_id: String::new(),
            agent_id: String::new(),
            event_count: 0,
            parse_errors: 0,
            read_errors: 0,
            message_count: 0,
            context_count: 0,
            input_tokens: 0,
            output_tokens: 0,
            cached_input_tokens: 0,
            usage: UsageLedger::default(),
            activity: ActivityLedger::default(),
            roles: BTreeMap::new(),
            tool_counts: BTreeMap::new(),
            command_counts: BTreeMap::new(),
            tool_last_used: BTreeMap::new(),
            command_last_used: BTreeMap::new(),
            custom_title: String::new(),
            ai_title: String::new(),
            first_user: String::new(),
            first_assistant: String::new(),
            first_message: String::new(),
            search_text: String::new(),
            tool_names: HashMap::new(),
            previous_message: None,
            counted_response_ids: BTreeSet::new(),
            current_model: String::new(),
        }
    }
    pub(crate) fn accept(&mut self, record: &Value) -> Vec<Value> {
        self.event_count += 1;
        let stamp = string_at(record, &["timestamp"]).unwrap_or_default();
        if self.timestamp.is_empty() && !stamp.is_empty() {
            self.timestamp = stamp.clone();
        }
        if !stamp.is_empty() {
            self.last_timestamp = stamp.clone();
        }
        match record.get("type").and_then(Value::as_str) {
            Some("custom-title") => {
                if let Some(value) =
                    string_at(record, &["customTitle"]).filter(|value| !value.trim().is_empty())
                {
                    self.custom_title = value.trim().to_string();
                }
            }
            Some("ai-title") => {
                if let Some(value) =
                    string_at(record, &["aiTitle"]).filter(|value| !value.trim().is_empty())
                {
                    self.ai_title = value.trim().to_string();
                }
            }
            _ => {}
        }
        if record.get("type").and_then(Value::as_str) == Some("session_meta") {
            let payload = &record["payload"];
            if let Some(value) = string_at(payload, &["id"]) {
                self.id = value;
            }
            if let Some(value) = string_at(payload, &["cwd"]) {
                self.cwd = value;
            }
            if let Some(value) = string_at(payload, &["model_provider"]) {
                self.provider = value;
            }
            if let Some(value) = string_at(payload, &["originator"]) {
                self.originator = value;
            }
            if let Some(value) = string_at(payload, &["model"]) {
                self.current_model = value;
            }
            if payload
                .get("source")
                .and_then(|value| value.get("subagent"))
                .is_some()
            {
                self.hidden = true;
                self.hidden_reason = "subagent".into();
            }
        }
        if record.get("type").and_then(Value::as_str) == Some("turn_context")
            && let Some(value) = string_at(&record["payload"], &["model"])
        {
            self.current_model = value;
        }
        if let Some(value) = string_at(record, &["cwd"]) {
            self.cwd = value;
        }
        for key in [
            "workingDirectory",
            "working_directory",
            "workspace",
            "workspaceDir",
            "projectRoot",
            "project_root",
        ] {
            if self.cwd.is_empty()
                && let Some(value) = string_at(record, &[key])
            {
                self.cwd = value;
            }
        }
        if let Some(value) = string_at(record, &["sessionId"]) {
            if self.force_sidechain {
                self.parent_session_id = value;
            } else {
                self.id = value;
            }
        }
        if let Some(value) =
            string_at(record, &["agentId"]).or_else(|| string_at(record, &["agent_id"]))
        {
            self.agent_id = value;
        }
        if self.force_sidechain {
            self.id = format!(
                "{}:subagent:{}",
                if self.parent_session_id.is_empty() {
                    "unknown"
                } else {
                    &self.parent_session_id
                },
                if self.agent_id.is_empty() {
                    &self.fallback_id
                } else {
                    &self.agent_id
                }
            );
        }
        if let Some(value) = string_at(record, &["modelProvider"])
            .or_else(|| string_at(record, &["model_provider"]))
            .or_else(|| string_at(record, &["provider"]))
            .or_else(|| string_at(record, &["message", "provider"]))
        {
            self.provider = value;
        }
        if record.get("isSidechain").and_then(Value::as_bool) == Some(true) {
            self.saw_sidechain = true;
        } else if matches!(
            record.get("type").and_then(Value::as_str),
            Some("user" | "assistant")
        ) {
            self.saw_primary = true;
        }
        self.accept_usage(record);
        let mut accepted = Vec::new();
        for message in conversation_messages(record, &stamp, &mut self.tool_names) {
            if let Some(message) = self.accept_message(message) {
                accepted.push(message);
            }
        }
        accepted
    }
    /// 从通用 JSONL 记录里累计 token 用量。两个已知来源:
    /// - Codex:`event_msg`/`token_count` 的 `total_token_usage` 是会话累计值
    ///   （input 已包含 cached），直接覆盖;
    /// - Claude Code:每条 assistant 行带本次响应的 usage（增量），按
    ///   message.id 去重累加（流式重复行的 usage 完全相同）。
    ///
    /// 其他来源该函数不匹配任何分支，token 保持 0。
    fn accept_usage(&mut self, record: &Value) {
        let record_type = record.get("type").and_then(Value::as_str);
        let payload = &record["payload"];
        let usage = match record_type {
            Some("event_msg") if payload["type"] == "token_count" => Some((
                &payload["info"]["total_token_usage"],
                &payload["info"]["model"],
            )),
            Some("token_usage_record") => Some((&payload["thread_token_usage"], &payload["model"])),
            _ => None,
        };
        if let Some((total, model)) = usage {
            if !total.is_object() {
                return;
            }
            let input = total["input_tokens"].as_u64().unwrap_or(0);
            let cached = total["cached_input_tokens"].as_u64().unwrap_or(0);
            let uncached = input.saturating_sub(cached);
            let output = total["output_tokens"].as_u64().unwrap_or(0);
            let reset = uncached < self.input_tokens
                || cached < self.cached_input_tokens
                || output < self.output_tokens;
            if reset {
                // 累计值回退后无法可靠还原历史日期，按最新总量重新建立未分配账本。
                self.usage = UsageLedger::default();
                self.input_tokens = 0;
                self.cached_input_tokens = 0;
                self.output_tokens = 0;
            }
            let model = model
                .as_str()
                .map(str::to_owned)
                .unwrap_or_else(|| self.current_model.clone());
            self.record_usage(
                if reset {
                    ""
                } else {
                    record["timestamp"].as_str().unwrap_or_default()
                },
                TokenUsage {
                    input: uncached.saturating_sub(self.input_tokens),
                    output: output.saturating_sub(self.output_tokens),
                    cache_read: cached.saturating_sub(self.cached_input_tokens),
                    cache_write: 0,
                },
                &model,
            );
            self.input_tokens = uncached;
            self.cached_input_tokens = cached;
            self.output_tokens = output;
            return;
        }
        if record_type == Some("assistant") {
            let message = &record["message"];
            let usage = &message["usage"];
            if !usage.is_object() {
                return;
            }
            let response_id = string_at(message, &["id"]).unwrap_or_default();
            if !response_id.is_empty() && !self.counted_response_ids.insert(response_id) {
                return;
            }
            let model = string_at(message, &["model"]).unwrap_or_default();
            self.record_usage(
                record["timestamp"].as_str().unwrap_or_default(),
                TokenUsage {
                    input: usage["input_tokens"].as_u64().unwrap_or(0),
                    output: usage["output_tokens"].as_u64().unwrap_or(0),
                    cache_read: usage["cache_read_input_tokens"].as_u64().unwrap_or(0),
                    cache_write: usage["cache_creation_input_tokens"].as_u64().unwrap_or(0),
                },
                &model,
            );
        }
    }
    /// `model` 为该次用量归属的模型名（用于成本估算），未知传空串。
    pub(super) fn record_usage(&mut self, timestamp: &str, usage: TokenUsage, model: &str) {
        self.input_tokens += usage.input;
        self.output_tokens += usage.output;
        self.cached_input_tokens += usage.cache_read + usage.cache_write;
        self.usage.record(timestamp, usage, model);
    }
    pub(crate) fn accept_message(&mut self, mut message: Value) -> Option<Value> {
        annotate_activity(&mut message);
        let role = message["role"].as_str().unwrap_or("unknown");
        let text = message["text"].as_str().unwrap_or_default();
        let source_type = message["source_type"].as_str().unwrap_or_default();
        if let Some((previous_role, previous_text, previous_type)) = &self.previous_message
            && previous_role == role
            && previous_text == text
            && ((previous_type == "event_msg" && source_type == "response_item")
                || (previous_type == "response_item" && source_type == "event_msg"))
        {
            return None;
        }
        self.previous_message = Some((role.into(), text.into(), source_type.into()));
        if message["synthetic_context"].as_bool() == Some(true) {
            self.context_count += 1;
            return Some(message);
        }
        self.message_count += 1;
        self.activity.record(&message);
        *self.roles.entry(role.into()).or_default() += 1;
        if is_tool_call(&message)
            && let Some(name) = message["tool_name"]
                .as_str()
                .filter(|value| !value.is_empty())
        {
            *self.tool_counts.entry(name.to_lowercase()).or_default() += 1;
            let timestamp = message["timestamp"].as_str().unwrap_or_default();
            let latest = self.tool_last_used.entry(name.to_lowercase()).or_default();
            if timestamp > latest.as_str() {
                *latest = timestamp.to_string();
            }
            if let Some(command) = tool_call_command(&message) {
                *self.command_counts.entry(command.clone()).or_default() += 1;
                let latest = self.command_last_used.entry(command).or_default();
                if timestamp > latest.as_str() {
                    *latest = timestamp.to_string();
                }
            }
        }
        if self.first_message.is_empty() {
            self.first_message = compact(text, 160);
        }
        if role == "user" && self.first_user.is_empty() {
            self.first_user = compact_title(text, 90);
        }
        if role == "assistant" && self.first_assistant.is_empty() {
            self.first_assistant = compact(text, 160);
        }
        append_limited(&mut self.search_text, &[role, text], SEARCH_TEXT_LIMIT);
        Some(message)
    }
    pub(crate) fn summary(&self, path: &Path, source: &Source) -> Value {
        let hidden =
            self.hidden || self.force_sidechain || (self.saw_sidechain && !self.saw_primary);
        let hidden_reason = if hidden && self.hidden_reason.is_empty() {
            "subagent"
        } else {
            &self.hidden_reason
        };
        let title = if !self.custom_title.is_empty() {
            compact_title(&self.custom_title, 90)
        } else if !self.ai_title.is_empty() {
            compact_title(&self.ai_title, 90)
        } else if !self.first_user.is_empty() {
            self.first_user.clone()
        } else {
            Path::new(&self.cwd)
                .file_name()
                .and_then(|value| value.to_str())
                .unwrap_or(&self.id)
                .into()
        };
        let preview = if !self.first_assistant.is_empty() {
            self.first_assistant.clone()
        } else {
            self.first_message.clone()
        };
        let provider = if self.provider == "unknown" {
            match source.format {
                SourceFormat::Claude | SourceFormat::ClaudeCowork => "anthropic",
                SourceFormat::Gemini => "google",
                SourceFormat::Grok => "unknown",
                SourceFormat::Codex => "unknown",
                SourceFormat::Pi => "unknown",
                SourceFormat::Omp => "unknown",
                // Kimi Code CLI 可配置不同模型 Provider；wire.jsonl 未记录时不做推断。
                SourceFormat::Kimi => "unknown",
                SourceFormat::OpenCode => "unknown",
                SourceFormat::Kilo => "unknown",
                SourceFormat::ZCode | SourceFormat::QoderDb => "unknown",
                SourceFormat::Cursor => "unknown",
                // Devin 的模型（如 swe-2-high、claude-opus-5-*）记录在消息库
                // configOptions 里，未记录时不做推断。
                SourceFormat::Devin => "unknown",
                // GitHub Copilot 由 GitHub 代理模型，事件里只有模型名没有 provider。
                SourceFormat::Copilot => "github",
                // Hermes 的模型引用形如 anthropic/claude-*，adapter 已拆出 provider；
                // 未记录时不做推断。
                SourceFormat::Hermes => "unknown",
                SourceFormat::MiniMaxCode => "unknown",
                SourceFormat::FactoryDroid => "unknown",
                // VS Code Copilot Chat 同样由 GitHub 代理模型。
                SourceFormat::VsCodeCopilot => "github",
                // dsh 消息 source.provider 形如 deepseek-account；未记录时回退 deepseek。
                SourceFormat::DeepSeek => "deepseek",
                // Air 线程可运行不同 ACP agent；模型名记录在 ConfigOptionUpdated，
                // 未记录时不推断 provider。
                SourceFormat::JetBrainsAir => "unknown",
                // WorkBuddy 可切换多家模型；模型名记录在 providerData，
                // 未记录时不做推断。
                SourceFormat::WorkBuddy | SourceFormat::CodeBuddy | SourceFormat::Qoder => {
                    "unknown"
                }
                // Antigravity 默认调用 Google Gemini 系列模型。
                SourceFormat::Antigravity => "google",
            }
        } else {
            &self.provider
        };
        let originator = if self.originator.is_empty() {
            match source.format {
                SourceFormat::Claude => "claude_code",
                SourceFormat::ClaudeCowork => "claude_cowork",
                SourceFormat::Gemini => "google_gemini",
                SourceFormat::Grok => "grok_build",
                SourceFormat::Codex => "",
                SourceFormat::Pi => "pi",
                SourceFormat::Omp => "omp",
                SourceFormat::Kimi => "kimi_code_cli",
                SourceFormat::OpenCode => "opencode",
                SourceFormat::Kilo => "kilo",
                SourceFormat::ZCode => "zcode",
                SourceFormat::QoderDb => source.kind,
                SourceFormat::Cursor => "cursor",
                SourceFormat::Devin => "devin",
                SourceFormat::Copilot => "copilot_cli",
                SourceFormat::Hermes => "hermes_agent",
                SourceFormat::MiniMaxCode => "minimax_code",
                SourceFormat::FactoryDroid => "factory_droid",
                SourceFormat::VsCodeCopilot => "vscode_copilot_chat",
                SourceFormat::DeepSeek => "deepseek_harness",
                SourceFormat::JetBrainsAir => "jetbrains_air",
                SourceFormat::WorkBuddy | SourceFormat::CodeBuddy | SourceFormat::Qoder => {
                    source.kind
                }
                SourceFormat::Antigravity => "antigravity",
            }
        } else {
            &self.originator
        };
        json!({ "id": self.id, "_key": format!("{}:{}", source.kind, self.id), "source_kind": source.kind, "display_source": source.display_name, "timestamp": nullable_string(&self.timestamp), "last_timestamp": nullable_string(&self.last_timestamp), "model_provider": provider, "cwd": self.cwd, "source": if hidden { "subagent" } else { "cli" }, "originator": originator, "file_path": path.to_string_lossy(), "event_count": self.event_count, "message_count": self.message_count, "context_count": self.context_count, "input_tokens": self.input_tokens, "output_tokens": self.output_tokens, "cached_input_tokens": self.cached_input_tokens, "usage": self.usage, "activity": self.activity, "role_counts": self.roles, "tool_count": self.roles.get("tool").copied().unwrap_or_default(), "tool_counts": self.tool_counts, "command_counts": self.command_counts, "tool_last_used": self.tool_last_used, "command_last_used": self.command_last_used, "title": title, "preview_text": preview, "archived": source.archived, "archive_source": if source.archived { "codex" } else { "" }, "hidden": hidden, "hidden_reason": hidden_reason, "parent_session_id": if self.parent_session_id.is_empty() { Value::Null } else { Value::String(self.parent_session_id.clone()) } })
    }
}
pub(crate) fn parse_summary(path: &Path, source: &Source) -> Result<(Value, String), String> {
    parse_summary_with_history(path, source, None)
}

pub(super) fn parse_summary_with_history(
    path: &Path,
    source: &Source,
    history: Option<&History>,
) -> Result<(Value, String), String> {
    match source.format {
        SourceFormat::Pi | SourceFormat::Omp => return pi::parse_summary(path, source),
        SourceFormat::Grok => return grok::parse_summary(path, source),
        SourceFormat::ClaudeCowork => return claude_cowork::parse_summary(path, source),
        SourceFormat::Kimi => return kimi::parse_summary(path, source),
        SourceFormat::Copilot => return copilot::parse_summary(path, source),
        SourceFormat::VsCodeCopilot => return vscode_copilot::parse_summary(path, source),
        SourceFormat::DeepSeek => return deepseek::parse_summary(path, source),
        SourceFormat::JetBrainsAir => return jetbrains_air::parse_summary(path, source),
        SourceFormat::Qoder => workbuddy::validate_path(path, source)?,
        SourceFormat::WorkBuddy | SourceFormat::CodeBuddy => {
            return workbuddy::parse_summary(path, source);
        }
        SourceFormat::OpenCode | SourceFormat::Kilo => {
            return Err("SQLite 数据库必须通过聚合来源解析".into());
        }
        SourceFormat::ZCode | SourceFormat::QoderDb => {
            return Err("会话数据库必须通过聚合来源解析".into());
        }
        SourceFormat::Devin => return Err("Devin 消息库必须通过聚合来源解析".into()),
        SourceFormat::Hermes => return Err("Hermes 状态库必须通过聚合来源解析".into()),
        SourceFormat::MiniMaxCode => return Err("MiniMax Code 状态库必须通过聚合来源解析".into()),
        SourceFormat::FactoryDroid => return Err("Factory Droid 会话必须通过聚合来源解析".into()),
        SourceFormat::Antigravity => return Err("Antigravity 来源必须通过聚合来源解析".into()),
        _ => {}
    }
    if path.extension().and_then(|value| value.to_str()) == Some("json") {
        return parse_legacy_claude_summary(path, source);
    }
    let replay = (source.format == SourceFormat::Codex)
        .then(|| CodexRollback::read(session_lines(path, history)?))
        .transpose()?;
    let line_count = replay
        .as_ref()
        .map_or(usize::MAX, |replay| replay.line_count);
    let mut state = ParseState::new(path);
    let mut paginated = false;
    for (index, line) in session_lines(path, history)?.take(line_count).enumerate() {
        let line = line.map_err(error_text)?;
        if line.trim().is_empty() {
            continue;
        }
        if let Ok(record) = serde_json::from_str::<Value>(&line) {
            paginated |= record["type"] == "session_meta"
                && record["payload"]["history_mode"] == "paginated";
            if replay.as_ref().is_some_and(|replay| replay.discards(index)) {
                state.event_count += 1;
                state.accept_usage(&record);
            } else {
                state.accept(&record);
            }
        }
    }
    let mut summary = state.summary(path, source);
    if source.format == SourceFormat::Qoder {
        summary["source_read_only"] = Value::Bool(true);
    }
    if let Some(replay) = replay {
        replay.apply_summary(&mut summary, path);
    }
    if let Some(history) = history {
        history.annotate(&mut summary);
    } else if paginated {
        summary["message_permanent_delete_supported"] = Value::Bool(false);
    }
    let mut search = summary_search_text(&summary);
    append_limited(&mut search, &[&state.search_text], SEARCH_TEXT_LIMIT);
    Ok((summary, search))
}

fn locate_message(message: &mut Value, index: usize, message_index: usize, fingerprint: &str) {
    attach_message_delete_ref(
        message,
        json!({
            "kind": "jsonl_record",
            "line_number": index + 1,
            "message_index": message_index,
            "record_fingerprint": fingerprint,
        }),
    );
    attach_attachment_locator(message, index + 1, fingerprint);
}

pub(crate) fn parse_detail(path: &Path, source: &Source) -> Result<Value, String> {
    match source.format {
        SourceFormat::Pi | SourceFormat::Omp => return pi::parse_detail(path, source),
        SourceFormat::Grok => return grok::parse_detail(path, source),
        SourceFormat::ClaudeCowork => {
            return claude_cowork::visit_detail(path, source, &mut |_| {});
        }
        SourceFormat::Kimi => return kimi::parse_detail(path, source),
        SourceFormat::Copilot => return copilot::parse_detail(path, source),
        SourceFormat::VsCodeCopilot => return vscode_copilot::parse_detail(path, source),
        SourceFormat::DeepSeek => return deepseek::parse_detail(path, source),
        SourceFormat::JetBrainsAir => return jetbrains_air::parse_detail(path, source),
        SourceFormat::WorkBuddy | SourceFormat::CodeBuddy => {
            return workbuddy::parse_detail(path, source);
        }
        _ => {}
    }
    visit_detail(path, source, &mut |_| {})
}

pub(crate) fn visit_detail(
    path: &Path,
    source: &Source,
    visitor: &mut dyn FnMut(&Value),
) -> Result<Value, String> {
    visit_detail_with_history(path, source, None, visitor)
}

pub(super) fn visit_detail_with_history(
    path: &Path,
    source: &Source,
    history: Option<&History>,
    visitor: &mut dyn FnMut(&Value),
) -> Result<Value, String> {
    match source.format {
        SourceFormat::Pi | SourceFormat::Omp => return pi::visit_detail(path, source, visitor),
        SourceFormat::Grok => return grok::visit_detail(path, source, visitor),
        SourceFormat::ClaudeCowork => return claude_cowork::visit_detail(path, source, visitor),
        SourceFormat::Kimi => return kimi::visit_detail(path, source, visitor),
        SourceFormat::Copilot => return copilot::visit_detail(path, source, visitor),
        SourceFormat::VsCodeCopilot => return vscode_copilot::visit_detail(path, source, visitor),
        SourceFormat::DeepSeek => return deepseek::visit_detail(path, source, visitor),
        SourceFormat::JetBrainsAir => {
            return jetbrains_air::visit_detail(path, source, visitor);
        }
        SourceFormat::Qoder => workbuddy::validate_path(path, source)?,
        SourceFormat::WorkBuddy | SourceFormat::CodeBuddy => {
            return workbuddy::visit_detail(path, source, visitor);
        }
        SourceFormat::OpenCode | SourceFormat::Kilo => {
            return Err("SQLite 数据库必须通过详情定位器解析".into());
        }
        SourceFormat::ZCode | SourceFormat::QoderDb => {
            return Err("会话数据库必须通过详情定位器解析".into());
        }
        SourceFormat::Devin => return Err("Devin 消息库必须通过详情定位器解析".into()),
        SourceFormat::Hermes => return Err("Hermes 状态库必须通过详情定位器解析".into()),
        SourceFormat::MiniMaxCode => return Err("MiniMax Code 状态库必须通过详情定位器解析".into()),
        SourceFormat::FactoryDroid => return Err("Factory Droid 会话必须通过详情定位器解析".into()),
        SourceFormat::Antigravity => return Err("Antigravity 来源必须通过详情定位器解析".into()),
        _ => {}
    }
    if path.extension().and_then(|value| value.to_str()) == Some("json") {
        let value: Value =
            serde_json::from_reader(File::open(path).map_err(error_text)?).map_err(error_text)?;
        // 详情骨架按展示限制返回；visitor 在解析器内部接收截断前的原始消息，
        // 展示占位（is_truncation_marker 等）不会进入 visitor。
        return visit_legacy_claude_detail(path, source, value, visitor)
            .ok_or_else(|| "旧版 Claude 会话缺少 ID".to_string());
    }
    let replay = (source.format == SourceFormat::Codex)
        .then(|| CodexRollback::read(session_lines(path, history)?))
        .transpose()?;
    let line_count = replay
        .as_ref()
        .map_or(usize::MAX, |replay| replay.line_count);
    let mut state = ParseState::new(path);
    let mut messages = HeadTail::new(DETAIL_MESSAGE_LIMIT);
    let mut events = HeadTail::new(DETAIL_EVENT_LIMIT);
    let mut paginated = false;
    for (index, line) in session_lines(path, history)?.take(line_count).enumerate() {
        // 详情请求在 IPC 读线程运行（ReadGuard 已注册）：
        // 大文件逐行解析期间及时响应取消，避免被废弃的请求占满解析时间。
        crate::request_control::check()?;
        let line = line.map_err(error_text)?;
        if line.trim().is_empty() {
            continue;
        }
        match serde_json::from_str::<Value>(&line) {
            Ok(record) => {
                paginated |= record["type"] == "session_meta"
                    && record["payload"]["history_mode"] == "paginated";
                let fingerprint = json_fingerprint(&record);
                let visible = if replay.as_ref().is_some_and(|replay| replay.discards(index)) {
                    state.event_count += 1;
                    state.accept_usage(&record);
                    Vec::new()
                } else {
                    state.accept(&record)
                };
                for (message_index, mut message) in visible.into_iter().enumerate() {
                    locate_message(&mut message, index, message_index, &fingerprint);
                    visitor(&message);
                    truncate_message(&mut message);
                    messages.push(message);
                }
                let payload = if line.chars().count() > 10_000 {
                    json!({ "truncated": true, "original_chars": line.chars().count() })
                } else {
                    record
                        .get("payload")
                        .cloned()
                        .unwrap_or_else(|| record.clone())
                };
                events.push(json!({ "line_number": index + 1, "timestamp": record.get("timestamp").cloned().unwrap_or(Value::Null), "type": record.get("type").and_then(Value::as_str).unwrap_or("unknown"), "payload": payload }));
            }
            Err(error) => {
                state.event_count += 1;
                state.parse_errors += 1;
                events.push(json!({ "line_number": index + 1, "timestamp": Value::Null, "type": "parse_error", "payload": { "message": error.to_string() } }));
            }
        }
    }
    let (mut message_values, omitted_messages, total_messages) = messages.finish(json!({ "role": "system", "text": "", "timestamp": Value::Null, "source_type": "viewer", "source_subtype": "truncation", "is_truncation_marker": true }));
    if omitted_messages > 0
        && let Some(marker) = message_values
            .iter_mut()
            .find(|value| value["is_truncation_marker"] == true)
    {
        marker["omitted_count"] = json!(omitted_messages);
    }
    let (event_values, omitted_events, total_events) = events.finish(json!({ "line_number": Value::Null, "timestamp": Value::Null, "type": "viewer_truncation", "payload": { "omitted_events": 0 } }));
    let mut summary = state.summary(path, source);
    if source.format == SourceFormat::Qoder {
        summary["source_read_only"] = Value::Bool(true);
    }
    if let Some(replay) = replay {
        replay.apply_summary(&mut summary, path);
    }
    if let Some(history) = history {
        history.annotate(&mut summary);
    } else if paginated {
        summary["message_permanent_delete_supported"] = Value::Bool(false);
    }
    if omitted_messages + omitted_events > 0 {
        summary["detail_truncated"] = Value::Bool(true);
    }
    Ok(
        json!({ "summary": summary, "usage_events": state.usage.events, "usage_event_count": state.usage.event_count, "conversation_messages": message_values, "raw_events": event_values, "truncation": { "truncated": omitted_messages + omitted_events > 0, "messages": { "total": total_messages, "omitted": omitted_messages }, "raw_events": { "total": total_events, "omitted": omitted_events }, "parse_errors": state.parse_errors } }),
    )
}

pub(crate) struct HeadTail<T> {
    limit: usize,
    values: VecDeque<T>,
    total: usize,
}
impl<T> HeadTail<T> {
    pub(crate) fn new(limit: usize) -> Self {
        Self {
            limit,
            values: VecDeque::new(),
            total: 0,
        }
    }
    pub(crate) fn push(&mut self, value: T) {
        self.total += 1;
        if self.values.len() < self.limit {
            self.values.push_back(value);
        } else {
            let head = self.limit.div_ceil(2);
            self.values.remove(head);
            self.values.push_back(value);
        }
    }
    pub(crate) fn finish(self, marker: T) -> (Vec<T>, usize, usize) {
        let omitted = self.total.saturating_sub(self.values.len());
        let mut values = self.values.into_iter().collect::<Vec<_>>();
        if omitted > 0 {
            values.insert(self.limit.div_ceil(2), marker);
        }
        (values, omitted, self.total)
    }
}

pub(crate) struct DetailCache {
    pub(crate) generation: u64,
    max_bytes: usize,
    bytes: usize,
    order: VecDeque<String>,
    values: HashMap<String, (Value, usize)>,
}
impl DetailCache {
    pub(crate) fn new(max_bytes: usize) -> Self {
        Self {
            max_bytes,
            generation: 0,
            bytes: 0,
            order: VecDeque::new(),
            values: HashMap::new(),
        }
    }
    pub(crate) fn get(&mut self, key: &str) -> Option<Value> {
        let value = self.values.get(key)?.0.clone();
        self.order.retain(|item| item != key);
        self.order.push_back(key.into());
        Some(value)
    }
    pub(crate) fn insert(&mut self, key: String, value: Value, size: usize) {
        if size > self.max_bytes {
            return;
        }
        if let Some((_, old)) = self.values.remove(&key) {
            self.bytes -= old;
        }
        self.order.retain(|item| item != &key);
        self.bytes += size;
        self.order.push_back(key.clone());
        self.values.insert(key, (value, size));
        while self.bytes > self.max_bytes {
            if let Some(old) = self.order.pop_front()
                && let Some((_, size)) = self.values.remove(&old)
            {
                self.bytes -= size;
            }
        }
    }
    pub(crate) fn invalidate(&mut self, keys: &BTreeSet<String>) {
        self.generation = self.generation.wrapping_add(1);
        self.order.retain(|key| !keys.contains(key));
        for key in keys {
            if let Some((_, size)) = self.values.remove(key) {
                self.bytes -= size;
            }
        }
    }

    pub(crate) fn clear(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.bytes = 0;
        self.order.clear();
        self.values.clear();
    }
}
pub(crate) fn conversation_messages(
    record: &Value,
    timestamp: &str,
    tool_names: &mut HashMap<String, String>,
) -> Vec<Value> {
    let record_type = record
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or("unknown");
    if record_type == "event_msg" && record["payload"]["type"] == "item_completed" {
        let item = &record["payload"]["item"];
        let kind = item["type"].as_str().unwrap_or_default();
        let (role, subtype, content) = match kind {
            "UserMessage" => ("user", "user_message", &item["content"]),
            "AgentMessage" => ("assistant", "agent_message", &item["content"]),
            "Plan" => ("assistant", "plan", &item["text"]),
            "Reasoning" => ("assistant", "thinking", &item["summary_text"]),
            _ => return Vec::new(),
        };
        if let Some(text) = extract_text(content).filter(|text| !text.trim().is_empty()) {
            let mut value = message_value(
                role,
                &text,
                timestamp,
                record_type,
                subtype,
                kind == "Reasoning",
            );
            if kind == "UserMessage" {
                let mut paths = Vec::new();
                collect_image_paths(
                    content,
                    &mut vec![json!("payload"), json!("item"), json!("content")],
                    &mut paths,
                );
                if !paths.is_empty() {
                    value["attachments"] = attachments_from_paths(paths);
                }
            }
            return vec![value];
        }
        return Vec::new();
    }
    let message = record.get("message");
    if matches!(record_type, "user" | "assistant") && message.is_some_and(Value::is_object) {
        let message = message.unwrap_or(&Value::Null);
        let role = message
            .get("role")
            .and_then(Value::as_str)
            .unwrap_or(record_type);
        let synthetic = record.get("isMeta").and_then(Value::as_bool) == Some(true)
            || record.get("isSidechain").and_then(Value::as_bool) == Some(true);
        let (blocks, content_path) = match message.get("content").and_then(Value::as_array) {
            Some(blocks) => (
                blocks.clone(),
                vec![
                    Value::String("message".into()),
                    Value::String("content".into()),
                ],
            ),
            None => (
                vec![message.get("content").cloned().unwrap_or(Value::Null)],
                Vec::new(),
            ),
        };
        let mut messages = Vec::new();
        for (block_index, block) in blocks.into_iter().enumerate() {
            if let Some(text) = block.as_str().filter(|text| !text.trim().is_empty()) {
                messages.push(message_value(
                    role,
                    text,
                    timestamp,
                    record_type,
                    "text",
                    synthetic,
                ));
                continue;
            }
            let Some(kind) = block.get("type").and_then(Value::as_str) else {
                continue;
            };
            match kind {
                "tool_use" => {
                    let name = block
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or("unknown_tool");
                    let id = block.get("id").and_then(Value::as_str).unwrap_or_default();
                    if !id.is_empty() {
                        tool_names.insert(id.into(), name.into());
                    }
                    let input = serde_json::to_string(block.get("input").unwrap_or(&Value::Null))
                        .unwrap_or_default();
                    let mut value = message_value(
                        "tool",
                        &format!("[{name}] {input}"),
                        timestamp,
                        record_type,
                        kind,
                        synthetic,
                    );
                    value["tool_name"] = Value::String(name.into());
                    value["tool_kind"] = Value::String("tool_call".into());
                    if !id.is_empty() {
                        value["tool_call_id"] = Value::String(id.into());
                    }
                    messages.push(value);
                }
                "tool_result" => {
                    let id = block
                        .get("tool_use_id")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    let name = tool_names
                        .get(id)
                        .map(String::as_str)
                        .unwrap_or(if id.is_empty() { "tool_result" } else { id });
                    let text = extract_text(block.get("content").unwrap_or(&Value::Null))
                        .unwrap_or_else(|| {
                            serde_json::to_string(block.get("content").unwrap_or(&Value::Null))
                                .unwrap_or_default()
                        });
                    let mut value =
                        message_value("tool", &text, timestamp, record_type, kind, synthetic);
                    value["tool_name"] = Value::String(name.into());
                    value["tool_kind"] = Value::String("tool_result".into());
                    if !id.is_empty() {
                        value["tool_call_id"] = Value::String(id.into());
                    }
                    if block.get("is_error").and_then(Value::as_bool) == Some(true) {
                        value["is_error"] = Value::Bool(true);
                    }
                    messages.push(with_block_attachments(
                        value,
                        &block,
                        &content_path,
                        block_index,
                    ));
                }
                "thinking" => {
                    if let Some(text) = extract_text(&block).filter(|text| !text.trim().is_empty())
                    {
                        messages.push(message_value(
                            "assistant",
                            &text,
                            timestamp,
                            record_type,
                            kind,
                            true,
                        ));
                    }
                }
                _ => {
                    if let Some(text) = extract_text(&block).filter(|text| !text.trim().is_empty())
                    {
                        messages.push(with_block_attachments(
                            message_value(role, &text, timestamp, record_type, kind, synthetic),
                            &block,
                            &content_path,
                            block_index,
                        ));
                    }
                }
            }
        }
        return messages;
    }
    generic_conversation_message(record, timestamp, tool_names)
        .into_iter()
        .collect()
}

/// 命令排行只统计 shell 类工具的调用；名称为小写。
const COMMAND_TOOL_NAMES: [&str; 12] = [
    "bash",
    "shell",
    "sh",
    "zsh",
    "exec",
    "cmd",
    "powershell",
    "terminal",
    "run_command",
    "execute_command",
    "exec_command",
    "functions.exec_command",
];

/// Codex 的 `custom_tool_call` 以 JavaScript 代码传参，例如
/// `tools.exec_command({cmd:"git status"})`；按常见字段提取引号内的命令。
fn command_from_codex_input(text: &str) -> Option<String> {
    for key in ["cmd:", "command:"] {
        let Some(start) = text.find(key) else {
            continue;
        };
        let rest = text[start + key.len()..].trim_start();
        let Some(quote) = rest.chars().next().filter(|ch| matches!(ch, '"' | '\'')) else {
            continue;
        };
        let mut value = String::new();
        let mut escaped = false;
        for ch in rest[1..].chars() {
            if escaped {
                value.push(ch);
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == quote {
                return Some(value);
            } else {
                value.push(ch);
            }
        }
    }
    None
}

/// 从 shell 类工具调用的展示文本提取命令首词（如 `adb`、`python`）。
/// 文本多为 `[bash] {"command": "..."}` 或纯 JSON 参数字符串；
/// 提取不到时返回 None，该调用不进入命令排行。
fn command_from_tool_call(name: &str, text: &str) -> Option<String> {
    if !COMMAND_TOOL_NAMES.contains(&name.to_lowercase().as_str()) {
        return None;
    }
    let command = text
        .find('{')
        .and_then(|start| serde_json::from_str::<Value>(&text[start..]).ok())
        .and_then(|args| {
            ["command", "CommandLine", "cmd", "input", "script", "code"]
                .iter()
                .find_map(|key| {
                    args[*key]
                        .as_str()
                        .or_else(|| args[*key].as_array()?.first()?.as_str())
                        .map(str::to_string)
                })
        })
        .or_else(|| command_from_codex_input(text))?;
    let command = command.trim_start();
    let first = if let Some(quote) = command.chars().next().filter(|ch| matches!(ch, '"' | '\'')) {
        command.get(1..)?.split(quote).next()?
    } else {
        command.split_whitespace().next()?
    };
    if first.contains('=') {
        return None;
    }
    let program = first.rsplit(['/', '\\']).next()?;
    (!program.is_empty()).then(|| program.to_lowercase())
}

pub(crate) fn tool_call_command(message: &Value) -> Option<String> {
    if !is_tool_call(message) {
        return None;
    }
    if let Some(command) = message["command_name"].as_str() {
        return Some(command.to_string());
    }
    command_from_tool_call(message["tool_name"].as_str()?, message["text"].as_str()?)
}

pub(super) fn annotate_combined_tool(message: &mut Value, input: &Value) {
    // 数据库来源以单条 part 保存输入与最终结果，派生字段只保留有界定位信息。
    let mut call = json!({ "role": "tool", "tool_kind": "tool_call", "tool_name": message["tool_name"], "text": input.to_string() });
    annotate_activity(&mut call);
    message["includes_tool_call"] = json!(true);
    for field in ["command_name", "file_activity"] {
        if let Some(value) = call.get(field) {
            message[field] = value.clone();
        }
    }
}

pub(crate) fn annotate_activity(message: &mut Value) {
    if let Some(command) = tool_call_command(message) {
        message["command_name"] = json!(command);
    }
    if !is_tool_call(message) {
        return;
    }
    let name = message["tool_name"]
        .as_str()
        .unwrap_or_default()
        .to_lowercase();
    let action = match name.as_str() {
        "read" | "read_file" | "readfile" => "read",
        "write" | "write_file" | "writefile" => "write",
        "edit" | "edit_file" | "editfile" | "multiedit" => "edit",
        "grep" | "glob" | "search_files" => "search",
        _ => return,
    };
    let text = message["text"].as_str().unwrap_or_default();
    let Some(args) = text
        .find('{')
        .and_then(|start| serde_json::from_str::<Value>(&text[start..]).ok())
    else {
        return;
    };
    let mut paths = ["file_path", "filePath", "path", "Path"]
        .iter()
        .filter_map(|field| args[*field].as_str())
        .collect::<Vec<_>>();
    if let Some(values) = args["paths"].as_array() {
        paths.extend(values.iter().take(32).filter_map(Value::as_str));
    }
    let paths = paths
        .into_iter()
        .filter(|path| !path.is_empty() && path.len() <= 2048)
        .take(32)
        .collect::<BTreeSet<_>>();
    if !paths.is_empty() {
        message["file_activity"] = json!(
            paths
                .into_iter()
                .map(|path| json!({ "path": path, "action": action }))
                .collect::<Vec<_>>()
        );
    }
    if matches!(action, "edit" | "write")
        && let Some(edit) = file_edit(&args, action)
    {
        message["file_edit"] = edit;
    }
}

/// diff 渲染的结构化编辑内容：单个字符串最多 16 KiB，编辑段最多 16 段，
/// 超长截断并打 truncated 标记；Write 没有旧文本，只有 create 段。
const EDIT_TEXT_LIMIT: usize = 16 * 1024;
const EDIT_HUNK_LIMIT: usize = 16;

fn bounded_edit_text(value: &Value) -> Option<(String, bool)> {
    let text = value.as_str()?;
    if text.chars().count() <= EDIT_TEXT_LIMIT {
        return Some((text.to_string(), false));
    }
    Some((text.chars().take(EDIT_TEXT_LIMIT).collect(), true))
}

fn file_edit(args: &Value, action: &str) -> Option<Value> {
    let path = ["file_path", "filePath", "path", "Path"]
        .iter()
        .find_map(|field| args[*field].as_str())
        .unwrap_or_default();
    if path.is_empty() || path.len() > 2048 {
        return None;
    }
    let mut edits = Vec::new();
    let mut truncated = false;
    if action == "write" {
        // Write 只带新文本：整个文件作为新增段渲染。
        let content = ["content", "Content", "new_string", "newString", "text"]
            .iter()
            .find_map(|field| args.get(*field));
        if let Some((text, cut)) = content.and_then(bounded_edit_text) {
            truncated |= cut;
            edits.push(json!({ "old": "", "new": text, "truncated": cut }));
        }
    } else {
        // Edit 单段与 MultiEdit 段列表统一归一成 old/new 对。
        if let Some(list) = args["edits"].as_array() {
            for item in list {
                push_edit(&mut edits, &mut truncated, item);
            }
        }
        if edits.is_empty() {
            push_edit(&mut edits, &mut truncated, args);
        }
    }
    if edits.is_empty() {
        return None;
    }
    Some(json!({
        "path": path,
        "create": action == "write",
        "truncated": truncated,
        "edits": edits,
    }))
}

fn push_edit(edits: &mut Vec<Value>, truncated: &mut bool, value: &Value) {
    if edits.len() >= EDIT_HUNK_LIMIT {
        *truncated = true;
        return;
    }
    let pick = |keys: &[&str]| keys.iter().find_map(|field| value.get(*field));
    let old = pick(&["old_string", "oldString", "old", "Target"]).and_then(bounded_edit_text);
    let new = pick(&[
        "new_string",
        "newString",
        "new",
        "content",
        "Content",
        "Replacement",
    ])
    .and_then(bounded_edit_text);
    if old.is_none() && new.is_none() {
        return;
    }
    let cut = old.as_ref().is_some_and(|(_, c)| *c) || new.as_ref().is_some_and(|(_, c)| *c);
    *truncated |= cut;
    edits.push(json!({
        "old": old.map(|(text, _)| text).unwrap_or_default(),
        "new": new.map(|(text, _)| text).unwrap_or_default(),
        "truncated": cut,
    }));
}

pub(crate) fn is_tool_call(message: &Value) -> bool {
    message["role"] == "tool"
        && (message["includes_tool_call"] == true
            || matches!(
                message["tool_kind"].as_str(),
                Some("tool_call" | "tool_use" | "function_call")
            ))
}

/// 系统/开发者角色属于指令上下文，统一按 synthetic_context 处理。
pub(crate) fn is_context_role(role: &str) -> bool {
    matches!(role, "system" | "developer")
}

pub(crate) fn message_value(
    role: &str,
    text: &str,
    timestamp: &str,
    source_type: &str,
    subtype: &str,
    synthetic: bool,
) -> Value {
    json!({ "role": role, "text": text.trim(), "timestamp": nullable_string(timestamp), "source_type": source_type, "source_subtype": subtype, "synthetic_context": synthetic || is_context_role(role) || (role == "user" && is_synthetic_context(text)) })
}

pub(crate) fn attach_message_key(message: &mut Value, mut identity_ref: Value) {
    if let Some(tool_call_id) = message["tool_call_id"].as_str() {
        identity_ref["tool_call_id"] = Value::String(tool_call_id.to_string());
    }
    if let Some(object) = identity_ref.as_object_mut() {
        for field in ["line_number", "record_index", "entry_index"] {
            object.remove(field);
        }
    }
    let mut hasher = Sha256::new();
    hasher.update(serde_json::to_vec(&identity_ref).unwrap_or_default());
    for field in ["role", "text", "timestamp", "source_type", "source_subtype"] {
        hasher.update([0]);
        hasher.update(message[field].to_string().as_bytes());
    }
    let key = hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    message["_message_key"] = Value::String(key);
}

pub(crate) fn attach_message_delete_ref(message: &mut Value, mut delete_ref: Value) {
    if let Some(tool_call_id) = message["tool_call_id"].as_str() {
        delete_ref["tool_call_id"] = Value::String(tool_call_id.to_string());
    }
    attach_message_key(message, delete_ref.clone());
    message["_delete_ref"] = delete_ref;
}
pub(crate) fn json_fingerprint(value: &Value) -> String {
    let mut hasher = Sha256::new();
    hasher.update(serde_json::to_vec(value).unwrap_or_default());
    hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}
pub(crate) fn generic_conversation_message(
    record: &Value,
    timestamp: &str,
    tool_names: &mut HashMap<String, String>,
) -> Option<Value> {
    let record_type = record
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or("unknown");
    let payload = record.get("payload").unwrap_or(record);
    let message = record
        .get("message")
        .unwrap_or(payload.get("message").unwrap_or(payload));
    let subtype = if matches!(record_type, "result" | "system") {
        record
            .get("subtype")
            .and_then(Value::as_str)
            .unwrap_or(record_type)
    } else {
        payload
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or(record_type)
    };
    let role = message
        .get("role")
        .and_then(Value::as_str)
        .or_else(|| record.get("role").and_then(Value::as_str))
        .unwrap_or(if matches!(record_type, "result" | "system") {
            "system"
        } else {
            match subtype {
                "user" | "user_message" => "user",
                "assistant" | "agent_message" | "model" => "assistant",
                "tool_use"
                | "tool_result"
                | "tool_call"
                | "function_call"
                | "function_call_output"
                | "custom_tool_call"
                | "custom_tool_call_output" => "tool",
                "error" | "result" => "system",
                _ => "unknown",
            }
        });
    let call_id = string_at(payload, &["call_id"])
        .or_else(|| string_at(payload, &["tool_use_id"]))
        .or_else(|| string_at(payload, &["id"]));
    let tool_name = string_at(payload, &["name"])
        .or_else(|| string_at(payload, &["tool_name"]))
        .or_else(|| call_id.as_ref().and_then(|id| tool_names.get(id).cloned()));
    if matches!(
        subtype,
        "function_call" | "tool_call" | "tool_use" | "custom_tool_call"
    ) && let (Some(id), Some(name)) = (&call_id, &tool_name)
    {
        tool_names.insert(id.clone(), name.clone());
    }
    let text = extract_text(message.get("content").unwrap_or(message))
        .or_else(|| extract_text(payload.get("content").unwrap_or(payload)))
        .or_else(|| string_at(payload, &["message"]))
        .or_else(|| string_at(payload, &["output"]))
        .or_else(|| string_at(payload, &["arguments"]))
        .or_else(|| string_at(payload, &["input"]))
        .or_else(|| string_at(record, &["input"]))
        .or_else(|| extract_text(record.get("result").unwrap_or(&Value::Null)))
        .or_else(|| extract_text(record.get("error").unwrap_or(&Value::Null)))?;
    if text.trim().is_empty() {
        return None;
    }
    let synthetic = is_context_role(role) || (role == "user" && is_synthetic_context(&text));
    let mut value = json!({ "role": role, "text": text.trim(), "timestamp": nullable_string(timestamp), "source_type": record_type, "source_subtype": subtype, "synthetic_context": synthetic });
    if let Some(name) = tool_name {
        value["tool_name"] = Value::String(name);
    }
    if let Some(id) = call_id {
        value["tool_call_id"] = Value::String(id);
    }
    if role == "tool" {
        value["tool_kind"] = Value::String(
            match subtype {
                "custom_tool_call" => "tool_call",
                "custom_tool_call_output" => "tool_result",
                other => other,
            }
            .into(),
        );
    }
    if subtype == "error"
        || record.get("is_error").and_then(Value::as_bool) == Some(true)
        || record_type == "result" && subtype.starts_with("error")
        || record_type == "system" && subtype.contains("error")
    {
        value["is_error"] = Value::Bool(true);
    }
    if let Some((content, mut base)) = content_with_path(record) {
        let mut paths = Vec::new();
        collect_image_paths(content, &mut base, &mut paths);
        if !paths.is_empty() {
            value["attachments"] = attachments_from_paths(paths);
        }
    }
    Some(value)
}

/// 定位记录里的内容数组；返回值同时给出该数组在记录中的路径，
/// 供前端按需回读图片时原样定位。
fn content_with_path(record: &Value) -> Option<(&Value, Vec<Value>)> {
    if let Some(content) = record
        .get("message")
        .and_then(|message| message.get("content"))
    {
        return Some((content, vec![json!("message"), json!("content")]));
    }
    if let Some(content) = record
        .get("payload")
        .and_then(|payload| payload.get("message"))
        .and_then(|message| message.get("content"))
    {
        return Some((
            content,
            vec![json!("payload"), json!("message"), json!("content")],
        ));
    }
    if let Some(content) = record
        .get("payload")
        .and_then(|payload| payload.get("content"))
    {
        return Some((content, vec![json!("payload"), json!("content")]));
    }
    record
        .get("content")
        .map(|content| (content, vec![json!("content")]))
}
pub(crate) fn extract_text(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => Some(text.clone()),
        Value::Array(items) => {
            let text = items
                .iter()
                .filter_map(extract_text)
                .collect::<Vec<_>>()
                .join("\n\n");
            (!text.is_empty()).then_some(text)
        }
        Value::Object(object) => object
            .get("text")
            .and_then(extract_text)
            .or_else(|| object.get("thinking").and_then(extract_text))
            .or_else(|| object.get("content").and_then(extract_text))
            .or_else(|| object.get("summary").and_then(extract_text))
            // 图片/音视频/附件只给占位，避免把 base64 写进正文与搜索索引。
            .or_else(|| content_block_placeholder(value)),
        _ => None,
    }
}

/// 非文本内容块的占位文本；未知类型返回 None。
pub(crate) fn content_block_placeholder(block: &Value) -> Option<String> {
    let kind = block["type"].as_str().unwrap_or_default();
    match kind {
        "image" | "input_image" | "image_url" | "local_image" => Some("[image]".into()),
        "audio" | "input_audio" | "audio_url" => Some("[audio]".into()),
        "video" | "video_url" => Some("[video]".into()),
        "file" | "input_file" | "document" | "resource_link" => Some(file_placeholder(block)),
        _ => {
            if block.get("inlineData").is_some() || block.get("inline_data").is_some() {
                return Some("[image]".into());
            }
            let file = block.get("fileData").or_else(|| block.get("file_data"))?;
            let uri = file["fileUri"]
                .as_str()
                .or_else(|| file["file_uri"].as_str())
                .unwrap_or_default()
                .trim();
            Some(if uri.is_empty() {
                "[file]".into()
            } else {
                format!("[file] {uri}")
            })
        }
    }
}

/// 单条消息最多保留的图片附件数；只存定位信息，不复制图片数据。
use super::attachment::MAX_IMAGE_ATTACHMENTS;

fn is_image_block(block: &Value) -> bool {
    matches!(
        block["type"].as_str(),
        Some("image" | "input_image" | "image_url")
    ) || block.get("inlineData").is_some()
        || block.get("inline_data").is_some()
}

fn collect_image_paths(value: &Value, path: &mut Vec<Value>, out: &mut Vec<Vec<Value>>) {
    if out.len() >= MAX_IMAGE_ATTACHMENTS {
        return;
    }
    match value {
        Value::Array(items) => {
            for (index, item) in items.iter().enumerate() {
                path.push(json!(index));
                collect_image_paths(item, path, out);
                path.pop();
            }
        }
        Value::Object(_) => {
            let codex_local = value["type"] == "local_image"
                && value["path"].is_string()
                && path.len() == 4
                && path[0] == "payload"
                && path[1] == "item"
                && path[2] == "content"
                && path[3].is_u64();
            if is_image_block(value) || codex_local {
                out.push(path.clone());
            } else if let Some(content) = value.get("content").filter(|value| value.is_array()) {
                path.push(json!("content"));
                collect_image_paths(content, path, out);
                path.pop();
            }
        }
        _ => {}
    }
}

fn attachments_from_paths(paths: Vec<Vec<Value>>) -> Value {
    Value::Array(
        paths
            .into_iter()
            .map(|path| json!({ "kind": "image", "locator": { "path": path } }))
            .collect(),
    )
}

fn with_block_attachments(
    mut message: Value,
    block: &Value,
    base: &[Value],
    index: usize,
) -> Value {
    if base.is_empty() {
        return message;
    }
    let mut path = base.to_vec();
    path.push(json!(index));
    let mut paths = Vec::new();
    collect_image_paths(block, &mut path, &mut paths);
    if !paths.is_empty() {
        message["attachments"] = attachments_from_paths(paths);
    }
    message
}

/// 从内容块或数组里收集图片附件；base 是它在记录中的起始路径。
pub(crate) fn image_attachments(value: &Value, base: &[Value]) -> Option<Value> {
    let mut paths = Vec::new();
    let mut path = base.to_vec();
    collect_image_paths(value, &mut path, &mut paths);
    (!paths.is_empty()).then(|| attachments_from_paths(paths))
}

/// 详情输出只带行号与指纹，真正读取图片由按需接口完成。
pub(crate) fn attach_attachment_locator(
    message: &mut Value,
    line_number: usize,
    fingerprint: &str,
) {
    let Some(attachments) = message.get_mut("attachments").and_then(Value::as_array_mut) else {
        return;
    };
    for attachment in attachments {
        if let Some(locator) = attachment.get_mut("locator") {
            locator["line_number"] = json!(line_number);
            locator["record_fingerprint"] = Value::String(fingerprint.to_string());
        }
    }
}

fn file_placeholder(block: &Value) -> String {
    let name = block["filename"]
        .as_str()
        .or_else(|| block["name"].as_str())
        .or_else(|| block["title"].as_str())
        .or_else(|| block["uri"].as_str())
        .or_else(|| block["source"]["uri"].as_str())
        .unwrap_or_default()
        .trim();
    if name.is_empty() {
        "[file]".into()
    } else {
        format!("[file] {name}")
    }
}
pub(crate) fn truncate_message(message: &mut Value) {
    let Some(text) = message["text"].as_str() else {
        return;
    };
    if text.chars().count() <= DETAIL_TEXT_LIMIT {
        return;
    }
    let original = text.chars().count();
    message["text"] = Value::String(text.chars().take(DETAIL_TEXT_LIMIT).collect());
    message["text_truncated"] = Value::Bool(true);
    message["original_text_chars"] = json!(original);
}
pub(crate) fn append_limited(target: &mut String, values: &[&str], limit: usize) {
    for value in values {
        if target.len() >= limit {
            return;
        }
        let remaining = limit - target.len();
        let chunk = if value.len() <= remaining {
            *value
        } else {
            let mut end = remaining;
            while end > 0 && !value.is_char_boundary(end) {
                end -= 1;
            }
            &value[..end]
        };
        target.push_str(chunk);
        target.push('\n');
    }
}
pub(crate) fn summary_search_text(summary: &Value) -> String {
    [
        "id",
        "_key",
        "title",
        "preview_text",
        "cwd",
        "file_path",
        "source_kind",
        "display_source",
        "model_provider",
        "source",
        "originator",
    ]
    .iter()
    .filter_map(|key| summary[*key].as_str())
    .collect::<Vec<_>>()
    .join("\n")
}
pub(crate) fn search_text_from_detail(detail: &Value) -> String {
    let mut text = summary_search_text(&detail["summary"]);
    for message in detail["conversation_messages"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|message| message["synthetic_context"] != true)
    {
        append_limited(
            &mut text,
            &[
                message["role"].as_str().unwrap_or_default(),
                message["text"].as_str().unwrap_or_default(),
            ],
            SEARCH_TEXT_LIMIT,
        );
    }
    text
}
