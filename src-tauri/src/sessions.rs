//! 会话存储契约与核心类型:来源(Source)、统一摘要/记录结构与 Store 生命周期。
//! 各来源格式适配器与解析、扫描、查询、删除等实现按子模块组织。
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::cache::IndexCache;

mod activity;
mod antigravity;
mod attachment;
mod claude_cowork;
mod claude_legacy;
mod codex_history;
mod copilot;
mod cursor;
mod deepseek;
mod devin;
mod factory_droid;
mod gemini;
mod grok;
mod helpers;
mod hermes;
mod jetbrains_air;
mod kimi;
mod minimax_code;
mod mutation;
mod opencode;
mod parse;
pub(crate) use parse::AppendCache;
mod pi;
mod pricing;
pub(crate) use pricing::ModelPrices;
mod query;
pub(crate) use query::DetailRead;
mod qoder_db;
mod roots;
mod scan;
mod session_db;
mod stats;
mod usage;
mod vscode_copilot;
mod workbuddy;
mod zcode;

#[cfg(test)]
mod bench;
#[cfg(test)]
mod tests;
#[cfg(all(test, feature = "mcp-prototype"))]
pub(crate) use tests::codex_roots_config;

// 子模块条目经此再导出,保持适配器、后端与测试中 `super::条目` / `crate::sessions::条目`
// 的既有引用路径不变;兄弟子模块之间直接从定义模块导入,不经此枢纽。
pub(crate) use activity::{
    has_range as has_activity_range, in_range as in_activity_range,
    validate_range as validate_activity_range,
};
pub(crate) use claude_legacy::{legacy_timestamp, timestamp_from_millis};
pub(crate) use helpers::{
    compact, compact_title, diagnostic_entries, diagnostic_source_kind, error_text, local_date_key,
    mixed_stamp, nullable_string, scan_timestamp,
};
#[cfg(test)]
pub(crate) use helpers::{
    is_synthetic_context, matches_filters, search_fingerprint, search_query_matches, timestamp_of,
};
pub(crate) use mutation::replace_file_contents;
#[cfg(test)]
pub(crate) use mutation::{delete_jsonl_message, delete_legacy_session};
pub(crate) use parse::{
    DetailCache, HeadTail, ParseState, annotate_activity, append_limited,
    attach_attachment_locator, attach_message_delete_ref, attach_message_key,
    content_block_placeholder, extract_text, image_attachments, is_context_role, is_tool_call,
    json_fingerprint, message_value, search_text_from_detail, summary_search_text,
    tool_call_command, truncate_message,
};
#[cfg(test)]
pub(crate) use parse::{generic_conversation_message, parse_detail, parse_summary};
#[cfg(test)]
pub(crate) use roots::{
    configured_sources, describe_protected_source_roots, existing_watch_root,
    existing_watch_root_within, resolve_kind, sources_from_paths, split_path_list,
};
pub(crate) use roots::{
    describe_inherited_sources, describe_protected_sources, describe_sources, expand_tilde,
    hermes_default_root, opencode_event_matches, path_identity, root_lists, watch_roots_for,
};
#[cfg(feature = "mcp-prototype")]
pub(crate) use roots::{minimax_data_home, qoder_data_home};

const PAGE_LIMIT: usize = 50;
pub(crate) type WatchRoots = BTreeMap<PathBuf, notify::RecursiveMode>;
const SEARCH_TEXT_LIMIT: usize = 64_000;
const DETAIL_MESSAGE_LIMIT: usize = 800;
const DETAIL_EVENT_LIMIT: usize = 1_200;
const DETAIL_TEXT_LIMIT: usize = 20_000;
const DETAIL_CACHE_BYTES: usize = 64 * 1024 * 1024;
// 全量导出的硬上限：导出重新遍历来源、不受展示截断约束，
// 但不能因此放弃内存边界；命中上限的导出在 export_info 里标记。
const EXPORT_MESSAGE_LIMIT: usize = 50_000;
const EXPORT_TOTAL_LIMIT: usize = 64 * 1024 * 1024;
const EXPORT_MESSAGE_OVERHEAD: usize = 512;

#[derive(Clone, PartialEq)]
pub(crate) struct Source {
    kind: &'static str,
    display_name: &'static str,
    root: PathBuf,
    format: SourceFormat,
    archived: bool,
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum SourceFormat {
    Codex,
    Claude,
    ClaudeCowork,
    Gemini,
    Grok,
    Pi,
    /// Oh My Pi（Pi fork）；复用 Pi JSONL 解析器，仅来源标签与根目录不同。
    Omp,
    Kimi,
    OpenCode,
    Kilo,
    ZCode,
    QoderDb,
    Cursor,
    Devin,
    Copilot,
    Hermes,
    MiniMaxCode,
    FactoryDroid,
    VsCodeCopilot,
    DeepSeek,
    /// JetBrains Air（IDE 内 ACP 线程）；事件日志回放，只读。
    JetBrainsAir,
    /// WorkBuddy 桌面版会话日志；事件日志回放，只读。
    WorkBuddy,
    CodeBuddy,
    Qoder,
    /// Antigravity 桌面版/IDE 与 CLI 会话；转录 JSONL 优先，回退索引库 FTS，只读。
    Antigravity,
}

#[derive(Clone)]
pub(crate) enum DetailLocator {
    Codex(codex_history::History),
    Gemini(gemini::DetailLocator),
    OpenCode(opencode::DetailLocator),
    SessionDb(session_db::DetailLocator),
    Cursor(cursor::DetailLocator),
    Devin(devin::DetailLocator),
    Hermes(hermes::DetailLocator),
    MiniMaxCode(minimax_code::DetailLocator),
    FactoryDroid(factory_droid::DetailLocator),
    Antigravity(antigravity::DetailLocator),
}

#[derive(Clone)]
pub(crate) struct StoredSession {
    summary: Value,
    search_text: String,
    source: Source,
    path: PathBuf,
    detail_locator: Option<DetailLocator>,
}

/// 增量刷新后需要重新核对索引的会话范围。
pub(crate) enum IndexScope {
    /// 全部会话（全量刷新，或刷新结果无法按来源收窄）。
    All,
    /// 仅列出的会话；其余会话的来源文件没有变化，指纹必然未变。
    Keys(BTreeSet<String>),
}

impl StoredSession {
    fn annotate_write_times(&self, summary: &mut Value) {
        let Some(ms) = std::fs::metadata(&self.path)
            .ok()
            .filter(std::fs::Metadata::is_file)
            .and_then(|metadata| metadata.modified().ok())
            .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
            .and_then(|duration| i64::try_from(duration.as_millis()).ok())
        else {
            return;
        };
        summary["file_mtime_ms"] = json!(ms);
        // 通过定位器读取的会话可能来自共享库或聚合日志。
        if ms > 0 && self.detail_locator.is_none() {
            summary["session_write_ms"] = json!(ms);
        }
    }
}

#[derive(Clone, Default)]
pub(crate) struct SourceScanDiagnostic {
    discovered_paths: BTreeSet<PathBuf>,
    errors: BTreeMap<(PathBuf, String), String>,
    /// 格式暂不支持等预期内的良性情况（如 Cursor 新版正文格式），
    /// 与真实读取异常分开展示，不计入「扫描错误」。
    unsupported: BTreeMap<(PathBuf, String), String>,
    last_error: Option<String>,
}

#[derive(Clone, Default)]
pub(crate) struct ScanDiagnostics {
    last_scan_at: String,
    sources: BTreeMap<String, SourceScanDiagnostic>,
}

impl ScanDiagnostics {
    fn started() -> Self {
        Self {
            last_scan_at: scan_timestamp(),
            sources: BTreeMap::new(),
        }
    }

    fn touch(&mut self) {
        self.last_scan_at = scan_timestamp();
    }

    fn discover(&mut self, kind: &str, path: &Path) {
        self.sources
            .entry(kind.to_string())
            .or_default()
            .discovered_paths
            .insert(path.to_path_buf());
    }

    fn record_error(&mut self, kind: &str, path: &Path, error: &str) {
        self.record_session_error(kind, path, "", error);
    }

    fn record_session_error(&mut self, kind: &str, path: &Path, id: &str, error: &str) {
        let diagnostic = self.sources.entry(kind.to_string()).or_default();
        diagnostic
            .errors
            .insert((path.to_path_buf(), id.to_string()), error.to_string());
        diagnostic.last_error = Some(error.to_string());
    }

    fn record_unsupported(&mut self, kind: &str, path: &Path, id: &str, reason: &str) {
        self.sources
            .entry(kind.to_string())
            .or_default()
            .unsupported
            .insert((path.to_path_buf(), id.to_string()), reason.to_string());
    }

    fn clear_error(&mut self, kind: &str, path: &Path) {
        let Some(diagnostic) = self.sources.get_mut(kind) else {
            return;
        };
        diagnostic
            .unsupported
            .retain(|(candidate, _), _| candidate != path);
        diagnostic
            .errors
            .retain(|(candidate, _), _| candidate != path);
        diagnostic.last_error = diagnostic.errors.values().next_back().cloned();
    }

    fn remove_path(&mut self, kind: &str, path: &Path, include_descendants: bool) {
        let Some(diagnostic) = self.sources.get_mut(kind) else {
            return;
        };
        let matches = |candidate: &PathBuf| {
            candidate == path || (include_descendants && candidate.starts_with(path))
        };
        diagnostic
            .discovered_paths
            .retain(|candidate| !matches(candidate));
        diagnostic
            .unsupported
            .retain(|(candidate, _), _| !matches(candidate));
        let removed_error = diagnostic
            .errors
            .keys()
            .any(|(candidate, _)| matches(candidate));
        diagnostic
            .errors
            .retain(|(candidate, _), _| !matches(candidate));
        if removed_error {
            diagnostic.last_error = diagnostic.errors.values().next_back().cloned();
        }
    }
}

pub struct SessionStore {
    summaries: Vec<std::sync::Arc<Value>>,
    records: HashMap<String, std::sync::Arc<StoredSession>>,
    sources: Vec<Source>,
    sources_config: crate::config::SourceRoots,
    index_cache: IndexCache,
    detail_cache: DetailCache,
    scan_diagnostics: ScanDiagnostics,
}

impl SessionStore {
    /// 打开索引缓存但不扫描会话；首次扫描由调用方在后台线程执行，
    /// 避免阻塞窗口创建。
    pub fn open(config: &crate::config::AppConfig) -> Result<Self, String> {
        Ok(Self::with_index(config, IndexCache::open()?))
    }

    /// 是否已有会话记录；空缓存（首次运行或刚清空）热启动后仍为空。
    pub fn is_empty(&self) -> bool {
        self.records.is_empty()
    }

    pub(crate) fn with_index(config: &crate::config::AppConfig, index_cache: IndexCache) -> Self {
        Self {
            summaries: Vec::new(),
            records: HashMap::new(),
            sources: Vec::new(),
            sources_config: config.sources.clone(),
            index_cache,
            detail_cache: DetailCache::new(DETAIL_CACHE_BYTES),
            scan_diagnostics: ScanDiagnostics::default(),
        }
    }
    pub fn clear_index_cache(&mut self) {
        self.index_cache.clear();
    }
    pub fn cache_storage(&self) -> Value {
        self.index_cache.storage_info()
    }
    #[cfg(feature = "mcp-prototype")]
    pub(crate) fn available_mcp_sources(&self) -> BTreeSet<String> {
        let mut detected: BTreeSet<String> = self.diagnostics()["sources"]
            .as_object()
            .into_iter()
            .flatten()
            .filter(|(_, entry)| entry["available_roots"].as_u64().unwrap_or_default() > 0)
            .map(|(kind, _)| kind.clone())
            .collect();
        // 设置页合并了两个版本的根，MCP 的配置文件需要分别检测。
        if detected.remove("workbuddy") {
            for root in root_lists(&self.sources_config)
                .0
                .workbuddy
                .into_iter()
                .filter(|path| path.is_dir())
            {
                detected.insert(workbuddy::source_kind(&root).into());
            }
        }
        detected
    }

    pub fn diagnostics(&self) -> Value {
        let mut sources = BTreeMap::<String, Value>::new();
        for kind in [
            "codex",
            "codex_archived",
            "claude",
            "claude_cowork",
            "gemini",
            "grok",
            "pi",
            "omp",
            "kimi",
            "opencode",
            "kilo",
            "zcode",
            "cursor",
            "devin",
            "copilot",
            "hermes",
            "minimax_code",
            "factory_droid",
            "vscode_copilot",
            "deepseek",
            "jetbrains_air",
            "workbuddy",
            "codebuddy",
            "qoder",
            "qoder_cn",
            "qoder_ide",
            "qoder_desktop",
            "antigravity",
        ] {
            let enabled = self
                .sources_config
                .get(kind)
                .is_none_or(|roots| !roots.is_empty());
            sources.insert(
                kind.to_string(),
                json!({
                    "enabled": enabled,
                    "declared_roots": 0,
                    "available_roots": 0,
                    "discovered_files": 0,
                    "indexed_sessions": 0,
                    "error_count": 0,
                    "unsupported_count": 0,
                    "error_entries": [],
                    "unsupported_entries": [],
                    "last_error": Value::Null,
                }),
            );
        }
        let lists = root_lists(&self.sources_config).0;
        for (kind, roots) in [
            ("codex", lists.codex.as_slice()),
            ("codex_archived", lists.codex_archived.as_slice()),
            ("claude", lists.claude.as_slice()),
            ("claude_cowork", lists.claude_cowork.as_slice()),
            ("gemini", lists.gemini.as_slice()),
            ("grok", lists.grok.as_slice()),
            ("pi", lists.pi.as_slice()),
            ("omp", lists.omp.as_slice()),
            ("kimi", lists.kimi.as_slice()),
            ("opencode", lists.opencode.as_slice()),
            ("kilo", lists.kilo.as_slice()),
            ("zcode", lists.zcode.as_slice()),
            ("cursor", lists.cursor.as_slice()),
            ("devin", lists.devin.as_slice()),
            ("copilot", lists.copilot.as_slice()),
            ("hermes", lists.hermes.as_slice()),
            ("minimax_code", lists.minimax_code.as_slice()),
            ("factory_droid", lists.factory_droid.as_slice()),
            ("vscode_copilot", lists.vscode_copilot.as_slice()),
            ("deepseek", lists.deepseek.as_slice()),
            ("jetbrains_air", lists.jetbrains_air.as_slice()),
            ("workbuddy", lists.workbuddy.as_slice()),
            ("codebuddy", lists.codebuddy.as_slice()),
            ("qoder", lists.qoder.as_slice()),
            ("qoder_cn", lists.qoder_cn.as_slice()),
            ("qoder_ide", lists.qoder_ide.as_slice()),
            ("qoder_desktop", lists.qoder_desktop.as_slice()),
            ("antigravity", lists.antigravity.as_slice()),
        ] {
            let entry = sources.entry(kind.to_string()).or_insert_with(|| json!({}));
            entry["declared_roots"] = json!(roots.len());
            entry["available_roots"] = json!(
                roots
                    .iter()
                    .filter(|root| match kind {
                        "opencode" | "kilo" | "zcode" | "qoder_ide" | "qoder_desktop" =>
                            root.is_file(),
                        "cursor" => root.is_file() || root.is_dir(),
                        _ => root.is_dir(),
                    })
                    .count()
            );
        }
        for record in self.records.values() {
            let kind = diagnostic_source_kind(record.source.kind);
            if let Some(entry) = sources.get_mut(kind) {
                entry["indexed_sessions"] =
                    json!(entry["indexed_sessions"].as_u64().unwrap_or(0) + 1);
            }
        }
        for (kind, diagnostic) in &self.scan_diagnostics.sources {
            if let Some(entry) = sources.get_mut(kind) {
                entry["discovered_files"] = json!(diagnostic.discovered_paths.len());
                entry["error_count"] = json!(diagnostic.errors.len());
                entry["unsupported_count"] = json!(diagnostic.unsupported.len());
                // 逐条原因只用于设置页展示，数量封顶避免诊断体积失控。
                entry["error_entries"] = diagnostic_entries(&diagnostic.errors);
                entry["unsupported_entries"] = diagnostic_entries(&diagnostic.unsupported);
                entry["last_error"] = diagnostic
                    .last_error
                    .as_ref()
                    .map_or(Value::Null, |value| Value::String(value.clone()));
            }
        }
        json!({
            "last_scan_at": if self.scan_diagnostics.last_scan_at.is_empty() {
                Value::Null
            } else {
                Value::String(self.scan_diagnostics.last_scan_at.clone())
            },
            "sources": sources,
        })
    }

    pub fn watch_roots(&self) -> WatchRoots {
        watch_roots_for(&self.sources_config)
    }

    /// 扫描收尾时截断缓存库 WAL，避免下次启动背着膨胀的 WAL 打开。
    pub fn checkpoint_cache(&self) {
        self.index_cache.checkpoint();
    }

    /// 首次全量扫描尚未完成时为 true，前端据此区分“扫描中”和“确无会话”。
    pub fn scanning(&self) -> bool {
        self.scan_diagnostics.last_scan_at.is_empty()
    }

    pub fn capabilities(&self, maintenance_enabled: bool) -> Value {
        json!({ "service": { "name": "AllSessions", "protocol_version": 2 }, "codex_maintenance": { "enabled": maintenance_enabled } })
    }
}
