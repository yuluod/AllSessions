use std::{
    collections::{BTreeSet, HashMap},
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use percent_encoding::percent_decode_str;
use serde::Deserialize;
use serde_json::{Value, json};
use tauri::{AppHandle, Emitter, Manager, State};
use tauri_plugin_opener::OpenerExt;
use url::Url;

use crate::{
    config::{self, AppConfig},
    error::ApiError,
    maintenance,
    refresh_status::RefreshStatus,
    sessions::{IndexScope, SessionStore},
    updater,
    workspace::{WorkspaceSnapshot, WorkspaceStore},
};

mod workspace_import;
use workspace_import::ImportAction;

/// 托盘菜单条目数；取数口径与前端默认列表一致（不含归档/移除/隐藏）。
/// 收藏段与最近段分开取数，最近段排除已进收藏段的会话避免重复。
const TRAY_FAVORITE_SESSION_LIMIT: usize = 5;
const TRAY_RECENT_SESSION_LIMIT: usize = 8;
/// 监听触发的局部刷新短于此值时不公布「扫描中 / 索引中」：会话列表照常可用，
/// 只有持续较久的大范围刷新才需要让用户知道后台在忙。
const SLOW_REFRESH: Duration = Duration::from_secs(3);

#[derive(Clone)]
pub struct BackendState {
    store: Arc<Mutex<SessionStore>>,
    workspace: Arc<Mutex<WorkspaceStore>>,
    config: Arc<Mutex<AppConfig>>,
    config_path: Option<PathBuf>,
    startup_error: Arc<Mutex<Option<String>>>,
    tray_language: Arc<Mutex<crate::TrayLanguage>>,
    maintenance_enabled: Arc<AtomicBool>,
    maintenance_lock: Arc<Mutex<()>>,
    scan_lock: Arc<Mutex<()>>,
    search_index_error: Arc<Mutex<Option<String>>>,
    /// 刷新是否在进行、进行到哪一步，见 [`RefreshStatus`]。
    refresh: RefreshStatus,
    read_requests: Arc<Mutex<crate::request_control::ReadRequests>>,
}

impl BackendState {
    pub fn load() -> Result<Self, String> {
        let config_path = config::config_path();
        let (config, startup_error) = match &config_path {
            Some(path) => match config::load(path) {
                Ok(config) => (config, None),
                Err(error) => {
                    eprintln!("读取配置失败，已使用安全默认值启动：{error}");
                    (AppConfig::default(), Some(error))
                }
            },
            None => (AppConfig::default(), None),
        };
        let store = SessionStore::open(&config)?;
        // 热启动装载放到后台（见 warm_then_scan）：窗口先出现，上次扫描留下的
        // 列表随后到位，主线程不再等它读完缓存。
        Ok(Self {
            store: Arc::new(Mutex::new(store)),
            workspace: Arc::new(Mutex::new(WorkspaceStore::open()?)),
            config: Arc::new(Mutex::new(config)),
            config_path,
            startup_error: Arc::new(Mutex::new(startup_error)),
            tray_language: Arc::new(Mutex::new(crate::TrayLanguage::Chinese)),
            maintenance_enabled: Arc::new(AtomicBool::new(false)),
            maintenance_lock: Arc::new(Mutex::new(())),
            scan_lock: Arc::new(Mutex::new(())),
            search_index_error: Arc::new(Mutex::new(None)),
            // 首次扫描在后台进行，启动即处于「扫描中」。
            refresh: RefreshStatus::scanning(),
            read_requests: Arc::default(),
        })
    }

    fn settings_payload(&self, app: &AppHandle) -> Result<Value, String> {
        let config = self.config.lock().map_err(lock_error)?.clone();
        let recovery_error = self.startup_error.lock().map_err(lock_error)?.clone();
        let workspace = self.workspace_snapshot()?;
        let deletion_backup = crate::deletion_backup::storage_info();
        let store = self.store.lock().map_err(lock_error)?;
        let watcher = app
            .try_state::<crate::watcher::WatcherState>()
            .map(|state| state.status())
            .unwrap_or_else(
                || json!({ "active": false, "root_count": 0, "last_error": "监听器尚未初始化" }),
            );
        Ok(json!({
            "version": env!("CARGO_PKG_VERSION"),
            "config_path": self.config_path.as_ref().map(|path| path.to_string_lossy()),
            "sources": serde_json::to_value(&config.sources).map_err(|error| error.to_string())?,
            "preferences": serde_json::to_value(&config.preferences).map_err(|error| error.to_string())?,
            // 程序坞开关只在 macOS 有实际行为，其他平台据此隐藏该行。
            "hide_dock_supported": cfg!(target_os = "macos"),
            "resolved": crate::sessions::describe_sources(&config.sources),
            "inherited": crate::sessions::describe_inherited_sources(),
            "protected": crate::sessions::describe_protected_sources(&config.sources),
            "cache": store.cache_storage(),
            "diagnostics": store.diagnostics(),
            "watcher": watcher,
            "recovery": {
                "required": recovery_error.is_some(),
                "message": recovery_error,
            },
            "deletion_backup": deletion_backup,
            "encrypt_deletion_backups": config.encrypt_deletion_backups,
            "workspace_storage": workspace.value()["storage"].clone(),
            "terminal_options": crate::resume::terminal_options(),
        }))
    }

    fn workspace_snapshot(&self) -> Result<WorkspaceSnapshot, String> {
        self.workspace.lock().map_err(lock_error)?.snapshot()
    }

    #[cfg(feature = "mcp-prototype")]
    pub(crate) fn mcp_tools(
        &self,
        range: crate::mcp_prototype::ActivityRange,
    ) -> crate::mcp_prototype::SessionTools {
        crate::mcp_prototype::SessionTools::desktop(
            self.store.clone(),
            range,
            self.config.clone(),
            self.refresh.progress_handle(),
        )
    }

    fn backup_encryption(&self) -> Result<bool, String> {
        Ok(self
            .config
            .lock()
            .map_err(lock_error)?
            .encrypt_deletion_backups)
    }

    fn clear_startup_error(&self) -> Result<(), String> {
        *self.startup_error.lock().map_err(lock_error)? = None;
        Ok(())
    }

    pub fn app_icon(&self) -> String {
        self.config
            .lock()
            .map(|config| config.preferences.app_icon.clone())
            .unwrap_or_else(|_| crate::app_icon::ICON_DEFAULT.to_string())
    }

    pub fn keep_running_in_tray(&self) -> Result<bool, String> {
        Ok(self
            .config
            .lock()
            .map_err(lock_error)?
            .preferences
            .keep_running_in_tray)
    }

    /// 关闭窗口后是否让应用退出程序坞 / 任务栏。
    pub fn hide_dock_icon_when_closed(&self) -> Result<bool, String> {
        Ok(self
            .config
            .lock()
            .map_err(lock_error)?
            .preferences
            .hide_dock_icon_when_closed)
    }

    /// 本机探测到会话数据的来源 kind（available_roots > 0），供 MCP 页
    /// 判断 Agent 是否在使用。锁中毒时仍读取守卫内的数据（fail-open）：
    /// 探测只是辅助信号，误报「全部未检测到」会让整页 Agent 不可选。
    #[cfg(feature = "mcp-prototype")]
    pub fn available_sources(&self) -> BTreeSet<String> {
        let guard = match self.store.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        guard.diagnostics()["sources"]
            .as_object()
            .map(|sources| {
                sources
                    .iter()
                    .filter(|(_, entry)| entry["available_roots"].as_u64().unwrap_or(0) > 0)
                    .map(|(kind, _)| kind.clone())
                    .collect()
            })
            .unwrap_or_default()
    }

    pub fn check_updates_on_startup(&self) -> Result<bool, String> {
        Ok(self
            .config
            .lock()
            .map_err(lock_error)?
            .preferences
            .check_updates_on_startup)
    }

    /// 在后台线程完成首次扫描，窗口不必等待扫描结束即可显示：先发布上次扫描
    /// 留下的摘要缓存（热启动），再做全量扫描并整体替换。
    pub fn spawn_initial_scan(&self, app: &AppHandle) {
        let state = self.clone();
        let app = app.clone();
        std::thread::spawn(move || {
            if let Err(error) = state.warm_then_scan(&app) {
                eprintln!("首次扫描会话失败：{error}");
            }
        });
    }

    fn warm_then_scan(&self, app: &AppHandle) -> Result<(), String> {
        let started = Instant::now();
        // 热列表和首次全量扫描连续发布，避免局部刷新夹在中间。
        let _scan = self.scan_lock.lock().map_err(lock_error)?;
        let config = self.config.lock().map_err(lock_error)?.clone();
        match SessionStore::open(&config) {
            Ok(mut warm) => {
                warm.warm_batch(true);
                if !warm.is_empty() {
                    self.store
                        .lock()
                        .map_err(lock_error)?
                        .publish_metadata_from(&warm);
                    if let Err(error) =
                        emit_sessions_changed(app, json!({"type":"session-updated"}))
                    {
                        eprintln!("发布首批缓存会话失败：{error}");
                    }
                }
                warm.warm_from_cache();
                if !warm.is_empty() {
                    *self.store.lock().map_err(lock_error)? = warm;
                    if let Err(error) =
                        emit_sessions_changed(app, json!({"type":"session-updated"}))
                    {
                        eprintln!("发布热启动列表失败：{error}");
                    }
                    eprintln!(
                        "工作区耗时：模式=热启动，装载={}ms",
                        started.elapsed().as_millis()
                    );
                }
            }
            Err(error) => eprintln!("打开热启动缓存失败：{error}"),
        }
        self.scan_locked(app, None)
    }

    fn scan_and_publish(
        &self,
        app: &AppHandle,
        paths: Option<&BTreeSet<PathBuf>>,
    ) -> Result<(), String> {
        let _scan = self.scan_lock.lock().map_err(lock_error)?;
        self.scan_locked(app, paths)
    }

    /// 调用方必须已持有 scan_lock（修改类路由在入口处获取）。
    /// 摘要扫描和全文索引构建都在独立的工作副本上进行，不持有界面
    /// 读取的会话锁；先发布摘要列表让界面立即可读，索引构建完成后
    /// 再短暂加锁把工作副本整体换入。
    pub fn scan_locked(
        &self,
        app: &AppHandle,
        paths: Option<&BTreeSet<PathBuf>>,
    ) -> Result<(), String> {
        // 上一轮索引失败后回到全量路径：局部刷新只核对变化的会话，
        // 补不齐其余没有建完的索引。
        let paths = if self
            .search_index_error
            .lock()
            .map_err(lock_error)?
            .is_some()
        {
            None
        } else {
            paths
        };
        let full = paths.is_none();
        let started = Instant::now();
        // 全量刷新立即公布「扫描中」；局部刷新超过 SLOW_REFRESH 仍在进行才公布，
        // 在此之前完成的刷新对界面不可见。
        let ticket = if full {
            self.refresh.announce_full()?;
            None
        } else {
            Some(self.refresh.ticket())
        };
        if let Some(ticket) = &ticket {
            let app = app.clone();
            ticket
                .clone()
                .announce_after(started, SLOW_REFRESH, move || {
                    if let Err(error) =
                        app.emit("sessions-changed", json!({"type":"index-progress-changed"}))
                    {
                        eprintln!("发布索引进度失败：{error}");
                    }
                });
        }
        let mut indexed_any = false;
        let result = (|| {
            let config = self.config.lock().map_err(lock_error)?.clone();
            let mut working = SessionStore::open(&config)?;
            let scope = if let Some(paths) = paths {
                let shared_search = {
                    let mut live = self.store.lock().map_err(lock_error)?;
                    working.inherit_append(&mut live);
                    working.inherit_refresh_metadata(&live)
                };
                let Some(scope) = working.refresh_paths_metadata(paths)? else {
                    self.store
                        .lock()
                        .map_err(lock_error)?
                        .inherit_append(&mut working);
                    return Ok(());
                };
                if shared_search {
                    scope
                } else {
                    IndexScope::All
                }
            } else {
                working.inherit_append(&mut *self.store.lock().map_err(lock_error)?);
                working.refresh_metadata()?;
                IndexScope::All
            };
            self.store
                .lock()
                .map_err(lock_error)?
                .publish_scoped(&working, &scope);
            self.sync_watcher_roots(app);
            emit_sessions_changed(app, json!({"type":"session-updated"}))?;
            let metadata_ms = started.elapsed().as_millis();
            let indexing = Instant::now();
            indexed_any = working.rebuild_search_index_scoped(&scope, |processed, total| {
                // 进度使用独立锁，不等待会话列表锁或 SQLite 查询；未公布的
                // 局部刷新不写进度。
                if full || self.refresh.is_scanning() {
                    self.refresh.set_progress(
                        json!({"phase":"indexing", "processed":processed, "total":total}),
                    )?;
                }
                Ok(())
            })?;
            eprintln!(
                "工作区耗时：模式={}，摘要={}ms，索引={}ms",
                if paths.is_some() { "增量" } else { "全量" },
                metadata_ms,
                indexing.elapsed().as_millis()
            );
            self.store
                .lock()
                .map_err(lock_error)?
                .finish_publication(working);
            Ok::<(), String>(())
        })();
        *self.search_index_error.lock().map_err(lock_error)? = result.as_ref().err().cloned();
        let was_scanning = self.refresh.finish(
            ticket.as_ref(),
            result.as_ref().err().map(String::as_str),
            started.elapsed(),
        )?;
        if result.is_ok()
            && let Ok(store) = self.store.lock()
        {
            store.checkpoint_cache();
        }
        // 已公布的局部刷新在收尾后让搜索重新读取 scanning，错误同样需要广播。
        if indexed_any || result.is_err() || (ticket.is_some() && was_scanning) {
            emit_sessions_changed(app, json!({"type":"session-updated"}))?;
        }
        result
    }

    pub fn refresh_and_emit(&self, app: &AppHandle) -> Result<(), String> {
        self.scan_and_publish(app, None)
    }

    pub fn refresh_paths_and_emit(
        &self,
        app: &AppHandle,
        paths: &BTreeSet<PathBuf>,
    ) -> Result<(), String> {
        self.scan_and_publish(app, Some(paths))
    }

    /// 来源目录可能在刷新时新建或删除（例如用户首次运行 Codex/Claude/Gemini
    /// 后默认目录才出现），刷新后按当前来源重新同步监听。
    fn sync_watcher_roots(&self, app: &AppHandle) {
        let Some(watcher) = app.try_state::<crate::watcher::WatcherState>() else {
            return;
        };
        match self.watch_roots() {
            Ok(roots) => {
                if let Err(error) = watcher.rewatch(&roots) {
                    eprintln!("更新会话监听目录失败：{error}");
                }
            }
            Err(error) => eprintln!("获取会话监听目录失败：{error}"),
        }
    }

    pub fn watch_roots(&self) -> Result<crate::sessions::WatchRoots, String> {
        Ok(self.store.lock().map_err(lock_error)?.watch_roots())
    }

    fn refresh_tray(
        &self,
        app: &AppHandle,
        language: Option<crate::TrayLanguage>,
    ) -> Result<(), String> {
        // 串行构建和替换菜单，避免后台扫描把旧语言重新写回托盘。
        let mut current = self.tray_language.lock().map_err(lock_error)?;
        if let Some(language) = language {
            *current = language;
        }
        let (favorites, recents) = self.tray_sessions();
        crate::replace_tray_menu(app, *current, &favorites, &recents)
    }

    /// 托盘菜单数据：(收藏段, 最近段)；锁失败时返回空列表，托盘只显示固定项。
    pub fn tray_sessions(&self) -> (Vec<Value>, Vec<Value>) {
        let Ok(workspace) = self
            .workspace
            .lock()
            .map_err(lock_error)
            .and_then(|store| store.snapshot())
        else {
            return (Vec::new(), Vec::new());
        };
        let Ok(store) = self.store.lock() else {
            return (Vec::new(), Vec::new());
        };
        let favorites = store.favorite_summaries(TRAY_FAVORITE_SESSION_LIMIT, &workspace);
        let favorite_keys: BTreeSet<&str> = favorites
            .iter()
            .filter_map(|summary| summary["_key"].as_str())
            .collect();
        // 多取收藏段上限条，保证去重后仍能凑满最近段配额。
        let recents = store
            .recent_summaries(
                TRAY_RECENT_SESSION_LIMIT + TRAY_FAVORITE_SESSION_LIMIT,
                &workspace,
            )
            .into_iter()
            .filter(|summary| {
                // 无 _key 的摘要无法构造菜单项，不应占用配额。
                summary["_key"]
                    .as_str()
                    .is_some_and(|key| !favorite_keys.contains(key))
            })
            .take(TRAY_RECENT_SESSION_LIMIT)
            .collect();
        (favorites, recents)
    }

    /// 登录自启动偏好；托盘常驻语义独立于该注册项。
    pub fn launch_at_login(&self) -> bool {
        self.config
            .lock()
            .map(|config| config.preferences.launch_at_login)
            .unwrap_or(false)
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FrontendRequest {
    url: String,
    #[serde(default = "default_method")]
    method: String,
    #[serde(default)]
    body: Value,
    #[serde(default)]
    request_id: Option<String>,
}

fn default_method() -> String {
    "GET".into()
}

#[tauri::command]
pub async fn request_json(
    app: AppHandle,
    state: State<'_, BackendState>,
    request: FrontendRequest,
) -> Result<Value, ApiError> {
    let backend = state.inner().clone();
    let path = request.url.split('?').next().unwrap_or_default();
    let cancellable = request.method == "GET"
        && (matches!(
            path,
            "/api/search" | "/api/sessions" | "/api/stats" | "/api/stats/sessions" | "/api/facets"
        ) || path.starts_with("/api/sessions/"));
    let registration = if cancellable {
        request
            .request_id
            .as_ref()
            .map(|id| {
                let token = backend
                    .read_requests
                    .lock()
                    .map_err(lock_error)?
                    .register(id)?;
                Ok::<_, ApiError>((id.clone(), token))
            })
            .transpose()?
    } else {
        None
    };
    tauri::async_runtime::spawn_blocking(move || {
        let guard = registration.map(|(id, token)| {
            crate::request_control::ReadGuard::enter(backend.read_requests.clone(), id, token)
        });
        if guard.as_ref().is_some_and(|guard| guard.cancelled()) {
            return Err(crate::request_control::cancelled_error());
        }
        let started = Instant::now();
        let result = route_request(app, backend, request);
        crate::request_control::trace_duration("ipc.total", started);
        if guard.as_ref().is_some_and(|guard| guard.cancelled()) {
            Err(crate::request_control::cancelled_error())
        } else {
            result
        }
    })
    .await
    .map_err(|error| ApiError::from(format!("后端任务异常结束：{error}")))?
}

#[tauri::command]
pub fn cancel_read_request(
    state: State<'_, BackendState>,
    request_id: String,
) -> Result<(), ApiError> {
    state
        .read_requests
        .lock()
        .map_err(lock_error)?
        .cancel(&request_id);
    Ok(())
}

fn route_request(
    app: AppHandle,
    state: BackendState,
    mut request: FrontendRequest,
) -> Result<Value, ApiError> {
    let parsed = Url::parse(&format!("http://allsessions.local{}", request.url))
        .map_err(|_| ApiError::invalid("请求地址无效"))?;
    let path = parsed.path();
    let query = parsed.query_pairs().into_owned().collect::<HashMap<_, _>>();
    crate::sessions::validate_activity_range(&query).map_err(ApiError::invalid)?;
    let method = request.method.to_uppercase();

    // 修改来源或索引的操作与扫描串行；普通读取不等待全文索引。
    let _scan = if method == "POST"
        && matches!(
            path,
            "/api/settings"
                | "/api/settings/clear-cache"
                | "/api/settings/deletion-backup/delete"
                | "/api/settings/deletion-backup/cleanup"
                | "/api/settings/deletion-backup/encryption"
                | "/api/settings/deletion-backup/decrypt"
                | "/api/sessions/delete"
                | "/api/sessions/delete-message"
                | "/api/workspace/import"
        ) {
        Some(state.scan_lock.lock().map_err(lock_error)?)
    } else {
        None
    };

    match (method.as_str(), path) {
        #[cfg(feature = "mcp-prototype")]
        (
            _,
            "/api/mcp"
            | "/api/mcp/start"
            | "/api/mcp/stop"
            | "/api/mcp/config"
            | "/api/mcp/config/batch",
        ) => app
            .state::<crate::mcp_prototype::desktop::DesktopMcp>()
            .request(&method, path, &request.body, &state),
        ("GET", "/api/settings/export-redaction") => {
            let config = state.config.lock().map_err(lock_error)?;
            Ok(json!(config.export_redaction))
        }
        ("POST", "/api/settings/export-redaction") => {
            let rules = crate::export_redaction::ExportRedaction::parse(request.body)
                .map_err(ApiError::invalid)?;
            let path = state
                .config_path
                .as_deref()
                .ok_or_else(|| ApiError::invalid("无法确定配置文件位置"))?;
            let mut config = state.config.lock().map_err(lock_error)?;
            let mut updated = config.clone();
            updated.export_redaction = rules;
            config::save(path, &updated)?;
            *config = updated;
            state.clear_startup_error()?;
            Ok(json!(config.export_redaction))
        }
        ("POST", "/api/settings/export-redaction/test") => {
            let rules =
                crate::export_redaction::ExportRedaction::parse(request.body["rules"].take())
                    .map_err(ApiError::invalid)?;
            let sample = request.body["sample"]
                .as_str()
                .ok_or_else(|| ApiError::invalid("缺少脱敏测试文本"))?;
            Ok(json!(rules.test(sample).map_err(ApiError::invalid)?))
        }
        ("POST", "/api/export/redact") => {
            let rules = state
                .config
                .lock()
                .map_err(lock_error)?
                .export_redaction
                .clone();
            if request.body["rules"] != json!(rules) {
                return Err(ApiError::invalid(
                    "自定义脱敏设置已变化，请重新打开导出预览",
                ));
            }
            rules
                .apply(request.body["document"].take())
                .map_err(ApiError::invalid)
        }
        ("POST", "/api/tray/language") => {
            let language = match request.body["language"].as_str() {
                Some("en") => crate::TrayLanguage::English,
                Some("zh") => crate::TrayLanguage::Chinese,
                _ => return Err(ApiError::invalid("托盘语言必须是 zh 或 en")),
            };
            state.refresh_tray(&app, Some(language))?;
            Ok(json!({}))
        }
        ("GET", "/api/capabilities") => {
            let enabled = state.maintenance_enabled.load(Ordering::SeqCst);
            let mut capabilities = state
                .store
                .lock()
                .map_err(lock_error)?
                .capabilities(enabled);
            capabilities["recovery_required"] =
                json!(state.startup_error.lock().map_err(lock_error)?.is_some());
            Ok(capabilities)
        }
        ("POST", "/api/codex-maintenance") => {
            let enabled = request
                .body
                .get("enabled")
                .and_then(Value::as_bool)
                .ok_or_else(|| ApiError::invalid("enabled 必须是布尔值"))?;
            if !enabled {
                state.maintenance_enabled.store(false, Ordering::SeqCst);
            } else {
                let _guard = state.maintenance_lock.lock().map_err(lock_error)?;
                state.maintenance_enabled.store(true, Ordering::SeqCst);
            }
            Ok(json!({ "enabled": enabled }))
        }
        (_, path) if path.starts_with("/api/codex-provider-migration/") => {
            if !state.maintenance_enabled.load(Ordering::SeqCst) {
                return Err(ApiError::new(
                    ApiError::MAINTENANCE_DISABLED,
                    "Codex 维护模式未开启",
                ));
            }
            let _guard = state.maintenance_lock.lock().map_err(lock_error)?;
            if !state.maintenance_enabled.load(Ordering::SeqCst) {
                return Err(ApiError::new(
                    ApiError::MAINTENANCE_DISABLED,
                    "Codex 维护模式已关闭",
                ));
            }
            let result = match (method.as_str(), path) {
                ("GET", "/api/codex-provider-migration/preview") => maintenance::preview(
                    query.get("providers").map(String::as_str),
                    &state.maintenance_enabled,
                ),
                ("POST", "/api/codex-provider-migration/apply") => {
                    maintenance::apply(&request.body)
                }
                ("POST", "/api/codex-provider-migration/rollback") => {
                    maintenance::rollback(&request.body)
                }
                _ => Err("不支持的维护请求".to_string()),
            }?;
            if path != "/api/codex-provider-migration/preview" {
                state.refresh_and_emit(&app)?;
            }
            Ok(result)
        }
        ("GET", "/api/sessions") => {
            if let Some(error) = state
                .search_index_error
                .lock()
                .map_err(lock_error)?
                .as_ref()
                && state.store.lock().map_err(lock_error)?.scanning()
            {
                return Err(ApiError::from(error.clone()));
            }
            let workspace = state.workspace_snapshot()?;
            Ok(state
                .store
                .lock()
                .map_err(lock_error)?
                .list(&query, &workspace))
        }
        ("GET", "/api/search") => {
            let started = Instant::now();
            if let Some(error) = state
                .search_index_error
                .lock()
                .map_err(lock_error)?
                .as_ref()
            {
                return Err(ApiError::from(format!("全文索引构建失败：{error}")));
            }
            validate_search_query(&query)?;
            let workspace = state.workspace_snapshot()?;
            // 摘要快照在会话锁内快速取样；耗时的全文查询在锁外执行，
            // 搜索期间列表和详情读取不被阻塞。
            let plan = {
                let store = state.store.lock().map_err(lock_error)?;
                store.prepare_search(&query, &workspace)
            };
            let mut result = plan.search(&query, &workspace)?;
            eprintln!("搜索耗时：{}ms", started.elapsed().as_millis());
            result["scanning"] = json!(state.refresh.is_scanning());
            Ok(result)
        }
        ("POST", "/api/sessions/delete") => {
            if request.body.get("confirmed").and_then(Value::as_bool) != Some(true) {
                return Err(ApiError::new(
                    ApiError::CONFIRMATION_REQUIRED,
                    "永久删除需要显式确认",
                ));
            }
            let passphrase = crate::deletion_backup::passphrase(
                request.body["passphrase"].take(),
                state.backup_encryption()?,
            )
            .map_err(ApiError::invalid)?;
            let session_key = request
                .body
                .get("sessionKey")
                .and_then(Value::as_str)
                .filter(|value| !value.is_empty())
                .ok_or_else(|| ApiError::invalid("缺少 sessionKey"))?;
            let result = state
                .store
                .lock()
                .map_err(lock_error)?
                .delete_session(session_key, passphrase)?;
            if let Err(error) = state
                .workspace
                .lock()
                .map_err(lock_error)?
                .clear_session(session_key)
            {
                eprintln!("清理已删除会话的工作台数据失败：{error}");
            }
            emit_sessions_changed(&app, json!({ "type": "session-deleted" }))?;
            Ok(result)
        }
        ("POST", "/api/sessions/resume") => {
            let session_key = request
                .body
                .get("sessionKey")
                .and_then(Value::as_str)
                .filter(|value| !value.is_empty())
                .ok_or_else(|| ApiError::invalid("缺少 sessionKey"))?;
            let summary = state
                .store
                .lock()
                .map_err(lock_error)?
                .summary_for_key(session_key)
                .ok_or_else(|| ApiError::new(ApiError::SESSION_NOT_FOUND, "会话不存在"))?;
            let (terminal, custom) = {
                let config = state.config.lock().map_err(lock_error)?;
                (
                    config.preferences.terminal_app.clone(),
                    config.preferences.terminal_custom.clone(),
                )
            };
            crate::resume::resume_session(&summary, &terminal, &custom)
        }
        ("POST", "/api/sessions/delete-message") => {
            if request.body.get("confirmed").and_then(Value::as_bool) != Some(true) {
                return Err(ApiError::new(
                    ApiError::CONFIRMATION_REQUIRED,
                    "永久删除需要显式确认",
                ));
            }
            let passphrase = crate::deletion_backup::passphrase(
                request.body["passphrase"].take(),
                state.backup_encryption()?,
            )
            .map_err(ApiError::invalid)?;
            let session_key = request
                .body
                .get("sessionKey")
                .and_then(Value::as_str)
                .filter(|value| !value.is_empty())
                .ok_or_else(|| ApiError::invalid("缺少 sessionKey"))?;
            let message_key = request
                .body
                .get("messageKey")
                .and_then(Value::as_str)
                .filter(|value| !value.is_empty())
                .ok_or_else(|| ApiError::invalid("缺少 messageKey"))?;
            let result = state.store.lock().map_err(lock_error)?.delete_message(
                session_key,
                message_key,
                passphrase,
            )?;
            if let Err(error) = state
                .workspace
                .lock()
                .map_err(lock_error)?
                .clear_message(session_key, message_key)
            {
                eprintln!("清理已删除消息的工作台数据失败：{error}");
            }
            emit_sessions_changed(&app, json!({ "type": "session-updated" }))?;
            Ok(result)
        }
        ("POST", "/api/sessions/attachment") => {
            let session_key = request
                .body
                .get("sessionKey")
                .and_then(Value::as_str)
                .filter(|value| !value.is_empty())
                .ok_or_else(|| ApiError::invalid("缺少 sessionKey"))?;
            let locator = request
                .body
                .get("locator")
                .filter(|value| value.is_object())
                .ok_or_else(|| ApiError::invalid("缺少 locator"))?;
            let record = state
                .store
                .lock()
                .map_err(lock_error)?
                .attachment_record(session_key)?;
            record.read_attachment(locator)
        }
        ("GET", "/api/index-status") => Ok(state.refresh.progress()?),
        ("GET", "/api/settings") => Ok(state.settings_payload(&app)?),
        ("POST", "/api/settings/model-price") => {
            let path = state.config_path.as_deref().ok_or("无法确定配置文件位置")?;
            let model = request.body["model"]
                .as_str()
                .ok_or_else(|| ApiError::invalid("缺少模型名称"))?;
            let price = serde_json::from_value(request.body["price"].clone())
                .map_err(|error| ApiError::invalid(format!("模型价格无效：{error}")))?;
            let mut config = state.config.lock().map_err(lock_error)?;
            if state.startup_error.lock().map_err(lock_error)?.is_some() {
                return Err(ApiError::invalid("请先在设置中修复配置文件"));
            }
            let mut next = config.clone();
            next.model_prices = config
                .model_prices
                .with_price(model, price)
                .map_err(ApiError::invalid)?;
            config::save(path, &next)?;
            *config = next;
            Ok(json!({ "ok": true }))
        }
        ("GET", "/api/workspace") => Ok(state.workspace_snapshot()?.value()),
        ("GET", "/api/workspace/export") => Ok(json!(
            state
                .workspace
                .lock()
                .map_err(lock_error)?
                .export_transfer()?
        )),
        ("POST", "/api/workspace/import/preview") => {
            state.workspace_import(ImportAction::Preview, &request.body)
        }
        ("POST", "/api/workspace/import") => {
            let result = state.workspace_import(ImportAction::Apply, &request.body)?;
            if result.get("backup_path").is_some()
                && let Err(error) = state.refresh_tray(&app, None)
            {
                eprintln!("更新托盘菜单失败：{error}");
            }
            Ok(result)
        }
        ("POST", "/api/workspace/session") => {
            // 归档/移除/收藏影响托盘会话段可见性；备注、标签更新与
            // 托盘无关，不重建菜单。
            let affects_tray = ["archived", "removed", "favorite"]
                .iter()
                .any(|field| request.body.get(field).is_some());
            let result = state
                .workspace
                .lock()
                .map_err(lock_error)?
                .update_session(&request.body)?;
            if affects_tray && let Err(error) = state.refresh_tray(&app, None) {
                eprintln!("更新托盘菜单失败：{error}");
            }
            Ok(result)
        }
        ("POST", "/api/workspace/message") => Ok(state
            .workspace
            .lock()
            .map_err(lock_error)?
            .update_message(&request.body)?),
        ("POST", "/api/workspace/saved-filter") => Ok(state
            .workspace
            .lock()
            .map_err(lock_error)?
            .save_filter(&request.body)?),
        ("POST", "/api/workspace/saved-filter/delete") => Ok(state
            .workspace
            .lock()
            .map_err(lock_error)?
            .delete_filter(&request.body)?),
        ("POST", "/api/workspace/migrate-legacy") => Ok(state
            .workspace
            .lock()
            .map_err(lock_error)?
            .migrate_legacy(&request.body)?),
        ("POST", "/api/settings") => {
            let sources = config::parse_sources(
                request
                    .body
                    .get("sources")
                    .ok_or_else(|| ApiError::invalid("缺少 sources 字段"))?,
            )?;
            let config_path = state
                .config_path
                .clone()
                .ok_or_else(|| "无法确定配置文件位置".to_string())?;
            let config = {
                let mut config = state.config.lock().map_err(lock_error)?;
                config.sources = sources;
                config::save(&config_path, &config)?;
                config.clone()
            };
            drop(config);
            state.clear_startup_error()?;
            // 来源可能已变化，重扫复用后台路径（发布摘要在前、索引重建在后），
            // 不在会话锁内做全量刷新。设置保存本身已成功，重扫失败只记录到
            // 索引状态并在 /api/search 上报，不当作保存失败。
            if let Err(error) = state.scan_locked(&app, None) {
                eprintln!("保存设置后的会话重扫失败：{error}");
            }
            Ok(state.settings_payload(&app)?)
        }
        ("POST", "/api/settings/preferences") => {
            let preferences = config::parse_preferences(
                request
                    .body
                    .get("preferences")
                    .ok_or_else(|| ApiError::invalid("缺少 preferences 字段"))?,
            )?;
            let config_path = state
                .config_path
                .clone()
                .ok_or_else(|| "无法确定配置文件位置".to_string())?;
            let mut config = state.config.lock().map_err(lock_error)?;
            let icon_changed = config.preferences.app_icon != preferences.app_icon;
            config.preferences = preferences;
            let app_icon = config.preferences.app_icon.clone();
            let launch_at_login = config.preferences.launch_at_login;
            config::save(&config_path, &config)?;
            drop(config);
            state.clear_startup_error()?;
            // 图标切换立即生效；失败只在内部记录，不影响设置保存结果。
            crate::app_icon::apply(&app, &app_icon);
            // 登录自启动注册与偏好保持同步；失败同样只记录。
            crate::sync_autostart(&app, launch_at_login);
            let mut payload = state.settings_payload(&app)?;
            // Windows 托盘可能受系统刷新时机影响，切换后提供可选重启入口。
            payload["app_icon_restart_available"] =
                json!(cfg!(target_os = "windows") && icon_changed);
            Ok(payload)
        }
        ("POST", "/api/links/open") => {
            let enabled = state
                .config
                .lock()
                .map_err(lock_error)?
                .preferences
                .open_external_links;
            if !enabled {
                return Err(ApiError::new(
                    ApiError::EXTERNAL_LINKS_DISABLED,
                    "未开启在浏览器中打开会话链接",
                ));
            }
            let url = crate::external_link::validate_external_url(
                request
                    .body
                    .get("url")
                    .and_then(Value::as_str)
                    .ok_or_else(|| ApiError::invalid("缺少 url 字段"))?,
            )?;
            app.opener()
                .open_url(url, None::<&str>)
                .map_err(|error| format!("打开链接失败：{error}"))?;
            Ok(json!({ "opened": true }))
        }
        ("POST", "/api/settings/restart") => {
            if request.body.get("confirmed").and_then(Value::as_bool) != Some(true) {
                return Err(ApiError::invalid("重启应用需要确认"));
            }
            app.request_restart();
            Ok(json!({ "ok": true }))
        }
        ("POST", "/api/settings/clear-cache") => {
            state.store.lock().map_err(lock_error)?.clear_index_cache();
            // 清空后需要全量重扫和索引重建，同样走后台路径避免阻塞界面读取。
            state.scan_locked(&app, None)?;
            Ok(state.settings_payload(&app)?)
        }
        ("GET", "/api/settings/deletion-backup/encryption") => {
            Ok(json!({"enabled": state.backup_encryption()?}))
        }
        ("POST", "/api/settings/deletion-backup/encryption") => {
            let enabled = request.body["enabled"]
                .as_bool()
                .ok_or_else(|| ApiError::invalid("缺少备份加密开关"))?;
            let path = state
                .config_path
                .as_deref()
                .ok_or_else(|| ApiError::invalid("无法确定配置文件位置"))?;
            let mut config = state.config.lock().map_err(lock_error)?;
            let mut updated = config.clone();
            updated.encrypt_deletion_backups = enabled;
            config::save(path, &updated)?;
            *config = updated;
            state.clear_startup_error()?;
            Ok(json!({"enabled": enabled}))
        }
        ("POST", "/api/settings/deletion-backup/decrypt") => {
            let passphrase =
                crate::deletion_backup::passphrase(request.body["passphrase"].take(), true)
                    .map_err(ApiError::invalid)?
                    .ok_or_else(|| ApiError::invalid("请输入备份口令"))?;
            let name = request.body["name"]
                .as_str()
                .ok_or_else(|| ApiError::invalid("缺少备份名称"))?;
            let directory = request.body["directory"]
                .as_str()
                .ok_or_else(|| ApiError::invalid("缺少归档保存目录"))?;
            let path =
                crate::deletion_backup::decrypt(name, std::path::Path::new(directory), passphrase)
                    .map_err(ApiError::invalid)?;
            Ok(json!({"path": path.to_string_lossy()}))
        }
        (
            "POST",
            "/api/settings/deletion-backup/delete" | "/api/settings/deletion-backup/cleanup",
        ) => {
            if request.body.get("confirmed").and_then(Value::as_bool) != Some(true) {
                return Err(ApiError::new(
                    ApiError::CONFIRMATION_REQUIRED,
                    "删除备份需要显式确认",
                ));
            }
            let result = if path.ends_with("/cleanup") {
                let keep = match request.body.get("keep_latest") {
                    Some(value) => value
                        .as_u64()
                        .and_then(|keep| usize::try_from(keep).ok())
                        .ok_or_else(|| ApiError::invalid("备份保留数量无效"))?,
                    None => crate::deletion_backup::KEEP_LATEST,
                };
                let names = request
                    .body
                    .get("names")
                    .map(|value| {
                        serde_json::from_value::<Vec<String>>(value.clone())
                            .map_err(|_| ApiError::invalid("待清理备份列表无效"))
                    })
                    .transpose()?;
                crate::deletion_backup::cleanup(keep, names.as_deref())
            } else {
                let name = request
                    .body
                    .get("name")
                    .and_then(Value::as_str)
                    .ok_or_else(|| ApiError::invalid("缺少备份名称"))?;
                crate::deletion_backup::delete(name)
            };
            Ok(json!({
                "deletion_backup": crate::deletion_backup::storage_info(),
                "error": result.err(),
            }))
        }
        ("POST", "/api/settings/check-update") => {
            updater::check_for_updates(app);
            Ok(json!({ "ok": true }))
        }
        ("POST", "/api/settings/download-update") => {
            updater::download_update(app)?;
            Ok(json!({ "ok": true }))
        }
        ("POST", "/api/settings/install-update") => {
            updater::install_update(app)?;
            Ok(json!({ "ok": true }))
        }
        ("POST", "/api/settings/update-ready") => {
            if !cfg!(debug_assertions) && state.check_updates_on_startup()? {
                updater::check_for_updates_silently(app);
            }
            Ok(json!({ "ok": true }))
        }
        ("GET", "/api/facets") => {
            let workspace = state.workspace_snapshot()?;
            let mut facets = state
                .store
                .lock()
                .map_err(lock_error)?
                .facets(&query, &workspace);
            facets["workspace_tags"] = json!(workspace.tags());
            Ok(facets)
        }
        ("GET", "/api/stats/sessions") => {
            if query
                .get("sort")
                .is_some_and(|sort| !matches!(sort.as_str(), "recent" | "tokens" | "cost"))
            {
                return Err(ApiError::invalid("相关会话排序方式无效"));
            }
            let workspace = state.workspace_snapshot()?;
            let prices = state
                .config
                .lock()
                .map_err(lock_error)?
                .model_prices
                .clone();
            Ok(state
                .store
                .lock()
                .map_err(lock_error)?
                .stats_sessions(&query, &workspace, &prices))
        }
        ("GET", "/api/stats") => {
            let workspace = state.workspace_snapshot()?;
            let prices = state
                .config
                .lock()
                .map_err(lock_error)?
                .model_prices
                .clone();
            Ok(state
                .store
                .lock()
                .map_err(lock_error)?
                .stats(&query, &workspace, &prices))
        }
        ("GET", "/api/refresh") => {
            state.refresh_and_emit(&app)?;
            Ok(json!({ "ok": true }))
        }
        ("GET", path) if path.starts_with("/api/sessions/") && path.ends_with("/export") => {
            let raw = path
                .strip_prefix("/api/sessions/")
                .and_then(|value| value.strip_suffix("/export"))
                .unwrap_or_default();
            let key = percent_decode_str(raw)
                .decode_utf8()
                .map_err(|_| ApiError::invalid("会话 ID 编码无效"))?;
            let workspace = state.workspace_snapshot()?;
            let plan = state
                .store
                .lock()
                .map_err(lock_error)?
                .prepare_export(&key)?;
            // 与详情一致：记录在锁内快照，遍历解析与导出组装在锁外执行。
            let mut detail = plan.read(&workspace)?;
            detail["related_sessions"] = state
                .store
                .lock()
                .map_err(lock_error)?
                .related_sessions(&key, &workspace);
            workspace.decorate_detail(&mut detail);
            Ok(detail)
        }
        ("GET", path) if path.starts_with("/api/sessions/") => {
            let key = percent_decode_str(path.trim_start_matches("/api/sessions/"))
                .decode_utf8()
                .map_err(|_| ApiError::invalid("会话 ID 编码无效"))?;
            let workspace = state.workspace_snapshot()?;
            let mut detail = if let Some(around) = query.get("around") {
                let ordinal = around
                    .parse::<i64>()
                    .map_err(|_| ApiError::invalid("消息位置无效"))?;
                state.store.lock().map_err(lock_error)?.search_context(
                    &key,
                    ordinal,
                    query.get("message").map(String::as_str),
                    query.get("term").map(String::as_str).unwrap_or_default(),
                )?
            } else {
                let mut result = None;
                for attempt in 0..2 {
                    crate::request_control::check()?;
                    let started = Instant::now();
                    let mut store = state.store.lock().map_err(lock_error)?;
                    crate::request_control::trace_duration("detail.lock_wait", started);
                    let started = Instant::now();
                    let plan = store.prepare_detail(&key)?;
                    drop(store);
                    crate::request_control::trace_duration("detail.snapshot", started);
                    match plan {
                        crate::sessions::DetailRead::Cached(detail) => {
                            result = Some(detail);
                            break;
                        }
                        crate::sessions::DetailRead::Pending(plan) => {
                            // 文件读取、解析与体积估算均在会话锁外；仅回填时校验扫描代次。
                            let started = Instant::now();
                            // changed = 解析窗口内文件仍在追加（持续写入的活跃会话）。
                            let (detail, size, changed) = plan.read_with_change_flag()?;
                            crate::request_control::trace_duration("detail.parse", started);
                            crate::request_control::check()?;
                            // 首试不稳定（文件追加或缓存槽被扫描更新占用）时按最新快照
                            // 重试一次；末次接受结果：活跃会话的详情宁可短暂落后，
                            // 不能让查看详情一直报错。changed 时不回填缓存：略旧内容
                            // 会占据仍与旧记录匹配的缓存槽，直到下次扫描才被剔除。
                            let stable = !changed
                                && state
                                    .store
                                    .lock()
                                    .map_err(lock_error)?
                                    .cache_detail(&plan, &detail, size);
                            if stable || attempt > 0 {
                                result = Some(detail);
                                break;
                            }
                        }
                    }
                }
                result.ok_or_else(|| ApiError::new("detail_changed", "会话正在更新，请重试"))?
            };
            detail["related_sessions"] = state
                .store
                .lock()
                .map_err(lock_error)?
                .related_sessions(&key, &workspace);
            workspace.decorate_detail(&mut detail);
            Ok(detail)
        }
        _ => Err(ApiError::invalid(format!("不支持的请求：{method} {path}"))),
    }
}

/// 会话列表变化同时发布前端事件并刷新托盘菜单；菜单重建失败不打断发布。
fn emit_sessions_changed(app: &AppHandle, payload: Value) -> Result<(), String> {
    let result = app
        .emit("sessions-changed", payload)
        .map_err(|error| error.to_string());
    if let Err(error) = app.state::<BackendState>().refresh_tray(app, None) {
        eprintln!("更新托盘菜单失败：{error}");
    }
    result
}

fn validate_search_query(query: &HashMap<String, String>) -> Result<(), ApiError> {
    if query.get("q").is_none_or(|value| value.trim().is_empty())
        && !crate::search::SearchFilters::from_query(query).activity_only()
    {
        return Err(ApiError::invalid("缺少搜索内容"));
    }
    Ok(())
}

pub(crate) fn lock_error<T>(_: std::sync::PoisonError<T>) -> String {
    "应用内部状态已损坏".into()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn search_query(search: &str) -> HashMap<String, String> {
        Url::parse(&format!("http://allsessions.local/api/search?{search}"))
            .unwrap()
            .query_pairs()
            .into_owned()
            .collect()
    }

    #[test]
    fn 排行请求允许无关键词的明确工具或命令条件() {
        for query in [
            "q=&exact_tool=read_file",
            "q=&command=cargo",
            "exact_tool=bash",
            "command=git",
        ] {
            assert!(
                validate_search_query(&search_query(query)).is_ok(),
                "{query}"
            );
        }
    }

    #[test]
    fn 普通搜索仍要求内容且空白排行条件无效() {
        assert!(validate_search_query(&search_query("q=cargo")).is_ok());
        for query in [
            "",
            "q=",
            "q=%20&command=%20",
            "exact_tool=%20",
            "tool=bash",
            "role=tool",
        ] {
            let error = validate_search_query(&search_query(query)).unwrap_err();
            assert_eq!(error.code, ApiError::INVALID_REQUEST, "{query}");
        }
    }

    #[test]
    fn 活动范围拒绝非法日期与倒置边界() {
        for query in [
            "activity_from=2026-02-30",
            "activity_from=2026-03-02&activity_to=2026-03-01",
            "activity_to=invalid",
        ] {
            assert!(crate::sessions::validate_activity_range(&search_query(query)).is_err());
        }
        assert!(
            crate::sessions::validate_activity_range(&search_query(
                "activity_from=2026-03-01&activity_to=2026-03-01"
            ))
            .is_ok()
        );
    }
}
