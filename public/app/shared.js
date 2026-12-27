// 共享状态与工具:常量、state/elements 快照、请求门闩、来源标签与全局提示。
import { createToastController } from "../toast-controller.js";
import { createIcon } from "./icons.js";
import { t, translateBackendError } from "../i18n.js";
import { fetchJson as requestJson } from "../api-client.js";
import { createLatestRequestGate } from "../async-coordinator.js";

export const PAGE_LIMIT = 50;
export const MAX_BULK_EXPORT_SESSIONS = 20;
export const BULK_EXPORT_CONCURRENCY = 4;
export const PROJECT_PREVIEW_LIMIT = 6;
export const MOBILE_LAYOUT_QUERY = "(max-width: 760px)";
export const INSPECTOR_DRAWER_QUERY = "(max-width: 1640px)";
export { SOURCE_RAIL_AGENTS } from "../source-rail.js";
export const ARCHIVE_KEY = "codex_viewer_archived_sessions";
export const REMOVED_SESSIONS_KEY = "allsessions_removed_sessions";
export const REMOVED_MESSAGES_KEY = "allsessions_removed_messages";
export const sessionRequestGate = createLatestRequestGate();
export const detailRequestGate = createLatestRequestGate();
export const statsRequestGate = createLatestRequestGate();
export const statsSessionsRequestGate = createLatestRequestGate();

export const state = {
  capabilities: null,
  diagnostics: null,
  facets: null,
  stats: null,
  statsDirty: true,
  sessionsTotal: null,
  statsSessions: null,
  statsSessionsSort: "recent",
  statsSessionsLoading: false,
  statsSessionsError: null,
  sessions: [],
  sessionSort: "recent",
  sessionsDirty: false,
  scanning: false,
  selectedSessionKey: null,
  activeTab: "conversation",
  hasMore: false,
  nextCursor: null,
  searchQuery: "",
  searchSort: "relevance",
  searchRole: "",
  searchTool: "",
  searchExactTool: "",
  searchCommand: "",
  searchRegex: false,
  searchFrom: "",
  searchTo: "",
  selectedSearchHit: null,
  showArchived: false,
  showCodexArchived: false,
  showHidden: false,
  showRemoved: false,
  favoriteOnly: false,
  showAllProjects: false,
  currentDetail: null,
  detailQuery: "",
  showTools: true,
  showContext: true,
  conversationDesc: false,
  activeView: "list",
  lastSessionError: null,
  sessionsLoading: false,
  searchTotal: null,
  workspaceLoadError: null,
  recoverySettingsOpened: false,
  tauriEventsBound: false,
  filters: {
    provider: "",
    source_kind: "",
    date: "",
    activity_from: "",
    activity_to: "",
    cwd: "",
    tag: "",
  },
  roleFilter: "",
  workspace: {
    sessions: {},
    removed_messages: {},
    saved_filters: [],
    storage: null,
  },
  selectedSessionKeys: new Set(),
  bulkSelectionMode: false,
  bulkExportRunning: false,
};

export function isSearchActive() {
  return Boolean(
    state.searchQuery || state.searchExactTool || state.searchCommand
  );
}

export function hasSearchOptions() {
  return Boolean(
    state.searchRole ||
    state.searchTool ||
    state.searchRegex ||
    state.searchFrom ||
    state.searchTo
  );
}

export function isMessageRemoved(message) {
  return message?._removed === true;
}

export function sessionWorkspace(sessionOrKey) {
  const key =
    typeof sessionOrKey === "string" ? sessionOrKey : sessionOrKey?._key;
  return state.workspace.sessions?.[key] || sessionOrKey?.workspace || {};
}
function isCodexArchivedSession(session) {
  return session?.archived === true && session.archive_source === "codex";
}
export function scrollToWorkspaceSection(element) {
  if (!element) return;
  const reducedMotion = window.matchMedia(
    "(prefers-reduced-motion: reduce)"
  ).matches;
  element.scrollIntoView({
    behavior: reducedMotion ? "auto" : "smooth",
    block: "start",
  });
}
function isHiddenSession(session) {
  return session?.hidden === true;
}

export function hiddenReasonLabel(session) {
  if (!isHiddenSession(session)) {
    return "";
  }
  if (session.hidden_reason === "subagent") {
    return t("hiddenSubagent");
  }
  return session.hidden_reason || t("hiddenSession");
}

export function visibilityLabel(session) {
  if (isCodexArchivedSession(session)) {
    return t("codexArchived");
  }
  return hiddenReasonLabel(session) || t("visibleSession");
}

export const elements = {
  appLayout: document.querySelector(".app-layout"),
  sidebarLeft: document.querySelector(".sidebar-left"),
  projectNav: document.querySelector(".project-nav"),
  projectNavHint: document.querySelector("#project-nav-hint"),
  sessionRoot: document.querySelector("#session-root"),
  sessionCount: document.querySelector("#session-count"),
  sourceRailItems: Array.from(
    document.querySelectorAll("#source-rail-list [data-source-kind]")
  ),
  providerFilter: document.querySelector("#provider-filter"),
  dateFilter: document.querySelector("#date-filter"),
  workspaceTagFilter: document.querySelector("#workspace-tag-filter"),
  sessionSort: document.querySelector("#session-sort"),
  favoriteOnlyToggle: document.querySelector("#favorite-only-toggle"),
  searchInput: document.querySelector("#search-input"),
  searchShortcut: document.querySelector("#search-shortcut"),
  searchRoleFilter: document.querySelector("#search-role-filter"),
  searchToolInput: document.querySelector("#search-tool-input"),
  searchRegexToggle: document.querySelector("#search-regex-toggle"),
  searchFromInput: document.querySelector("#search-from-input"),
  searchToInput: document.querySelector("#search-to-input"),
  resetFilters: document.querySelector("#reset-filters"),
  refreshBtn: document.querySelector("#refresh-btn"),
  showArchivedToggle: document.querySelector("#show-archived-toggle"),
  showCodexArchivedToggle: document.querySelector(
    "#show-codex-archived-toggle"
  ),
  showHiddenToggle: document.querySelector("#show-hidden-toggle"),
  showRemovedToggle: document.querySelector("#show-removed-toggle"),
  projectList: document.querySelector("#project-list"),
  activeFilterBar: document.querySelector("#active-filter-bar"),
  sessionList: document.querySelector("#session-list"),
  sessionListPagination: document.querySelector("#session-list-pagination"),
  sessionListFooter: document.querySelector("#session-list-footer"),
  bulkToolbar: document.querySelector("#bulk-toolbar"),
  selectVisibleBtn: document.querySelector("#select-visible-btn"),
  bulkSelectionCount: document.querySelector("#bulk-selection-count"),
  bulkActions: document.querySelector("#bulk-actions"),
  bulkLimitHint: document.querySelector("#bulk-limit-hint"),
  bulkExportFormat: document.querySelector("#bulk-export-format"),
  bulkRedactToggle: document.querySelector("#bulk-redact-toggle"),
  bulkExportBtn: document.querySelector("#bulk-export-btn"),
  clearSelectionBtn: document.querySelector("#clear-selection-btn"),
  statusHealthButton: document.querySelector("#status-health-button"),
  statusHealthText: document.querySelector("#status-health-text"),
  statusHealthIssues: document.querySelector("#status-health-issues"),
  statusWatch: document.querySelector("#status-watch"),
  statusWatchText: document.querySelector("#status-watch-text"),
  statusFilterClear: document.querySelector("#status-filter-clear"),
  indexProgressBar: document.querySelector("#index-progress"),
  statusFilterText: document.querySelector("#status-filter-text"),
  statusLanguage: document.querySelector("#status-language"),
  detailEmpty: document.querySelector("#detail-empty"),
  detailLoading: document.querySelector("#detail-loading"),
  detailView: document.querySelector("#detail-view"),
  detailTitle: document.querySelector("#detail-title"),
  detailTags: document.querySelector("#detail-tags"),
  propsContent: document.querySelector("#props-content"),
  sessionInspectorToggle: document.querySelector("#session-inspector-toggle"),
  propsCloseBtn: document.querySelector("#props-close-btn"),
  detailSearchInput: document.querySelector("#detail-search-input"),
  showToolsToggle: document.querySelector("#show-tools-toggle"),
  showContextToggle: document.querySelector("#show-context-toggle"),
  conversationDescToggle: document.querySelector("#conversation-desc-toggle"),
  messageNavInlineList: document.querySelector("#message-nav-inline-list"),
  sourceRailList: document.querySelector("#source-rail-list"),
  sourceRailHint: document.querySelector("#source-rail-hint"),
  messageOutline: document.querySelector("#message-outline"),
  messageOutlineList: document.querySelector("#message-outline-list"),
  messageOutlineToggle: document.querySelector("#message-outline-toggle"),
  conversationList: document.querySelector("#conversation-list"),
  toolOperations: document.querySelector("#tool-operations"),
  sessionInsights: document.querySelector("#session-insights"),
  rawEvents: document.querySelector("#raw-events"),
  conversationTab: document.querySelector("#conversation-tab"),
  rawTab: document.querySelector("#raw-tab"),
  tabButtons: Array.from(document.querySelectorAll(".tab-button")),
  exportMdBtn: document.querySelector("#export-md-btn"),
  exportJsonBtn: document.querySelector("#export-json-btn"),
  exportRedactToggle: document.querySelector("#export-redact-toggle"),
  exportFullMdBtn: document.querySelector("#export-full-md-btn"),
  exportFullJsonBtn: document.querySelector("#export-full-json-btn"),
  exportFullDialog: document.querySelector("#export-full-dialog"),
  exportFullDialogDesc: document.querySelector(
    "#export-full-dialog-description"
  ),
  exportFullDialogStatus: document.querySelector("#export-full-dialog-status"),
  exportFullDialogClose: document.querySelector("#export-full-dialog-close"),
  exportFullDialogCancel: document.querySelector("#export-full-dialog-cancel"),
  exportFullDialogConfirm: document.querySelector(
    "#export-full-dialog-confirm"
  ),
  sessionArchiveBtn: document.querySelector("#session-archive-btn"),
  sessionFavoriteBtn: document.querySelector("#session-favorite-btn"),
  sessionOrganizeMenu: document.querySelector("#session-organize-menu"),
  detailMoreMenu: document.querySelector("#detail-more-menu"),
  sessionNameInput: document.querySelector("#session-name-input"),
  sessionTagsInput: document.querySelector("#session-tags-input"),
  sessionNoteInput: document.querySelector("#session-note-input"),
  saveSessionWorkspaceBtn: document.querySelector(
    "#save-session-workspace-btn"
  ),
  revealSourceBtn: document.querySelector("#reveal-source-btn"),
  revealProjectBtn: document.querySelector("#reveal-project-btn"),
  resumeSessionBtn: document.querySelector("#resume-session-btn"),
  resumeConfirmDialog: document.querySelector("#resume-confirm-dialog"),
  resumeConfirmSkip: document.querySelector("#resume-confirm-skip"),
  resumeConfirmCancel: document.querySelector("#resume-confirm-cancel"),
  resumeConfirmAction: document.querySelector("#resume-confirm-action"),
  resumeConfirmClose: document.querySelector("#resume-confirm-close"),
  statsDashboard: document.querySelector("#stats-dashboard"),
  statsRange: document.querySelector("#stats-range"),
  statsExportRedactToggle: document.querySelector(
    "#stats-export-redact-toggle"
  ),
  statsExportButtons: [...document.querySelectorAll("[data-stats-export]")],
  statsSessions: document.querySelector("#stats-sessions"),
  statsMetrics: document.querySelector("#stats-metrics"),
  statsUnpricedModels: document.querySelector("#stats-unpriced-models"),
  statsGrid: document.querySelector("#stats-grid"),
  projectReview: document.querySelector("#project-review"),
  trendChartBody: document.querySelector("#trend-chart-body"),
  tokenHeatmapBody: document.querySelector("#token-heatmap-body"),
  agentChartBody: document.querySelector("#agent-chart-body"),
  toolsDashboard: document.querySelector("#tools-dashboard"),
  openCodexArchiveBtn: document.querySelector("#open-codex-archive-btn"),
  mobileBackBtn: document.querySelector("#mobile-back-btn"),
  schemeOptions: Array.from(document.querySelectorAll("[data-scheme-option]")),
  settingsToggle: document.querySelector("#settings-toggle"),
  settingsDialog: document.querySelector("#settings-dialog"),
  settingsCloseBtn: document.querySelector("#settings-close-btn"),
  settingsTabs: Array.from(document.querySelectorAll("[data-settings-tab]")),
  settingsPanels: Array.from(
    document.querySelectorAll("[data-settings-panel]")
  ),
  settingsLanguageSelect: document.querySelector("#settings-language-select"),
  settingsThemeInputs: Array.from(
    document.querySelectorAll('[name="settings-theme"]')
  ),
  settingsSchemeInputs: Array.from(
    document.querySelectorAll('[name="settings-scheme"]')
  ),
  settingsDensityInputs: Array.from(
    document.querySelectorAll('[name="settings-density"]')
  ),
  shortcutsDialog: document.querySelector("#shortcuts-dialog"),
  shortcutsHelpBtn: document.querySelector("#shortcuts-help-btn"),
  shortcutsDialogClose: document.querySelector("#shortcuts-dialog-close"),
  settingsKeepRunning: document.querySelector("#settings-keep-running"),
  settingsHideDock: document.querySelector("#settings-hide-dock"),
  settingsHideDockRow: document.querySelector("#settings-hide-dock-row"),
  settingsLaunchAtLogin: document.querySelector("#settings-launch-at-login"),
  settingsOpenExternalLinks: document.querySelector(
    "#settings-open-external-links"
  ),
  settingsExportRules: document.querySelector("#settings-export-rules"),
  settingsStartupUpdates: document.querySelector("#settings-startup-updates"),
  settingsAppIconInputs: Array.from(
    document.querySelectorAll('[name="settings-app-icon"]')
  ),
  settingsConfirmResume: document.querySelector("#settings-confirm-resume"),
  settingsTerminalApp: document.querySelector("#settings-terminal-app"),
  settingsTerminalCustomPick: document.querySelector(
    "#settings-terminal-custom-pick"
  ),
  settingsUnsavedHint: document.querySelector("#settings-unsaved-hint"),
  settingsDiscardPrompt: document.querySelector("#settings-discard-prompt"),
  settingsKeepEditing: document.querySelector("#settings-keep-editing"),
  settingsDiscardChanges: document.querySelector("#settings-discard-changes"),
  settingsSourceOverview: document.querySelector("#settings-source-overview"),
  settingsSources: document.querySelector("#settings-sources"),
  settingsRecovery: document.querySelector("#settings-recovery"),
  settingsRecoveryMessage: document.querySelector("#settings-recovery-message"),
  settingsDiagnosticsMeta: document.querySelector("#settings-diagnostics-meta"),
  settingsCopyDiagnostics: document.querySelector("#settings-copy-diagnostics"),
  settingsRescan: document.querySelector("#settings-rescan"),
  settingsCachePath: document.querySelector("#settings-cache-path"),
  settingsCacheSize: document.querySelector("#settings-cache-size"),
  settingsDeletionBackupPath: document.querySelector(
    "#settings-deletion-backup-path"
  ),
  settingsDeletionBackupCount: document.querySelector(
    "#settings-deletion-backup-count"
  ),
  settingsDeletionBackupSize: document.querySelector(
    "#settings-deletion-backup-size"
  ),
  settingsDeletionBackupList: document.querySelector(
    "#settings-deletion-backup-list"
  ),
  settingsEncryptDeletionBackups: document.querySelector(
    "#settings-encrypt-deletion-backups"
  ),
  settingsDeleteOldBackups: document.querySelector(
    "#settings-delete-old-backups"
  ),
  settingsBackupKeepLatest: document.querySelector(
    "#settings-backup-keep-latest"
  ),
  settingsWorkspacePath: document.querySelector("#settings-workspace-path"),
  settingsWorkspaceCount: document.querySelector("#settings-workspace-count"),
  settingsWorkspaceExport: document.querySelector("#settings-workspace-export"),
  settingsWorkspaceImport: document.querySelector("#settings-workspace-import"),
  settingsWorkspaceFile: document.querySelector("#settings-workspace-file"),
  settingsClearCache: document.querySelector("#settings-clear-cache"),
  settingsVersion: document.querySelector("#settings-version"),
  settingsCheckUpdate: document.querySelector("#settings-check-update"),
  settingsRepositoryLink: document.querySelector("#settings-repository-link"),
  settingsLicenseLink: document.querySelector("#settings-license-link"),
  settingsSaveBtn: document.querySelector("#settings-save-btn"),
  settingsStatus: document.querySelector("#settings-status"),
  sessionDeleteBtn: document.querySelector("#session-delete-btn"),
  handoffBtn: document.querySelector("#handoff-btn"),
  handoffDialog: document.querySelector("#handoff-dialog"),
  handoffDialogClose: document.querySelector("#handoff-dialog-close"),
  handoffMeta: document.querySelector("#handoff-meta"),
  handoffWarning: document.querySelector("#handoff-warning"),
  handoffNextStep: document.querySelector("#handoff-next-step"),
  handoffNotes: document.querySelector("#handoff-notes"),
  handoffExcerpts: document.querySelector("#handoff-excerpts"),
  handoffOutput: document.querySelector("#handoff-output"),
  handoffCopiedState: document.querySelector("#handoff-copied-state"),
  handoffEndBtn: document.querySelector("#handoff-end-btn"),
  handoffViewSourceBtn: document.querySelector("#handoff-view-source-btn"),
  handoffCopyBtn: document.querySelector("#handoff-copy-btn"),
  handoffDiscardDialog: document.querySelector("#handoff-discard-dialog"),
  handoffDiscardClose: document.querySelector("#handoff-discard-close"),
  handoffDiscardCancel: document.querySelector("#handoff-discard-cancel"),
  handoffDiscardConfirm: document.querySelector("#handoff-discard-confirm"),
  archiveDialog: document.querySelector("#archive-confirm-dialog"),
  archiveDialogClose: document.querySelector("#archive-dialog-close"),
  archiveDialogCancel: document.querySelector("#archive-dialog-cancel"),
  archiveDialogConfirm: document.querySelector("#archive-dialog-confirm"),
  archiveDialogStatus: document.querySelector("#archive-dialog-status"),
  deleteDialog: document.querySelector("#delete-dialog"),
  deleteDialogTitle: document.querySelector("#delete-dialog-title"),
  deleteDialogDescription: document.querySelector("#delete-dialog-description"),
  deleteDialogWarning: document.querySelector("#delete-dialog-warning"),
  deleteBackupEncryptionNote: document.querySelector(
    "#delete-backup-encryption-note"
  ),
  deleteDialogStatus: document.querySelector("#delete-dialog-status"),
  deleteDialogClose: document.querySelector("#delete-dialog-close"),
  deleteSoftBtn: document.querySelector("#delete-soft-btn"),
  deletePermanentBtn: document.querySelector("#delete-permanent-btn"),
  deleteConfirmBtn: document.querySelector("#delete-confirm-btn"),
  sessionItemTemplate: document.querySelector("#session-item-template"),
  conversationItemTemplate: document.querySelector(
    "#conversation-item-template"
  ),
  rawEventTemplate: document.querySelector("#raw-event-template"),
};
export function displaySourceLabel(summary) {
  if (isCodexArchivedSession(summary)) {
    return t("codexArchived");
  }
  return summary.display_source || summary.source_kind || "";
}

export function sourceKindValue(summary) {
  if (isCodexArchivedSession(summary)) return "codex_archived";
  return summary?.source_kind || "unknown";
}

export function resumeCommandForSession(summary) {
  const kind = sourceKindValue(summary);
  const sessionId = summary?.id;
  if (
    !sessionId ||
    sessionId.startsWith("-") ||
    !/^[a-z0-9_.:/-]+$/i.test(sessionId)
  ) {
    return null;
  }
  switch (kind) {
    case "claude_code":
      return typeof summary.resume_command === "string"
        ? summary.resume_command
        : `claude --resume ${sessionId}`;
    case "codex":
    case "codex_archived":
      return `codex resume ${sessionId}`;
    case "gemini":
      return `gemini --resume ${sessionId}`;
    case "grok":
      return `grok --resume ${sessionId}`;
    case "pi":
      return `pi --session ${sessionId}`;
    case "omp":
      return typeof summary.resume_command === "string"
        ? summary.resume_command
        : `omp --resume ${sessionId}`;
    case "kimi":
      return `kimi --resume ${sessionId}`;
    case "minimax_code":
      return `mcode --session ${sessionId}`;
    case "opencode":
      return `opencode --session ${sessionId}`;
    case "kilo":
      return summary.resume_supported === true &&
        typeof summary.resume_command === "string"
        ? summary.resume_command
        : null;
    case "zcode":
      return `zcode --resume ${sessionId}`;
    case "devin":
      return summary.resume_supported === true
        ? `devin --resume ${sessionId}`
        : null;
    case "factory_droid":
      return summary.resume_supported === true &&
        typeof summary.resume_command === "string"
        ? summary.resume_command
        : null;
    case "copilot":
      // 后端从所选记录推导真实 Home；不为旧缓存或不可恢复目录猜测命令。
      return summary.resume_supported === true &&
        typeof summary.copilot_resume_command === "string"
        ? summary.copilot_resume_command
        : null;
    case "hermes":
      // 命名 profile 是独立数据目录，恢复需带官方 wrapper 的 -p 参数；
      // 非默认环境的库由扫描端标记 resume_supported=false，按钮随之禁用。
      if (summary.resume_supported !== true) return null;
      return summary.profile
        ? `hermes -p ${summary.profile} --resume ${sessionId}`
        : `hermes -p default --resume ${sessionId}`;
    case "deepseek":
      return summary.resume_supported === true &&
        typeof summary.resume_command === "string"
        ? summary.resume_command
        : null;
    case "codebuddy":
      return `codebuddy --resume ${sessionId}`;
    case "qoder":
      // 展示口径用官方命令；实际命令由后端按安装的可执行文件与数据根构造。
      return `qoder --resume ${sessionId}`;
    case "qoder_cn":
      return `qoderclicn --resume ${sessionId}`;
    case "antigravity":
      if (
        summary.resume_supported === false ||
        summary.antigravity_import === true
      )
        return null;
      return typeof summary.resume_command === "string"
        ? summary.resume_command
        : `agy --conversation ${sessionId}`;
    default:
      return null;
  }
}

export function compactSourceLabel(label) {
  const compact = String(label)
    .replace(/\s*\b(Code CLI|Code|CLI)\b\s*$/i, "")
    .trim();
  return compact || label;
}

export function sourceKindLabel(sourceKind) {
  if (sourceKind === "codex_archived") return t("codexArchived");
  const source = state.facets?.sources?.find(
    (candidate) => candidate.kind === sourceKind
  );
  return source?.display_name || sourceKind;
}

export function sourceDiagnosticCount(kinds) {
  const diagnostics = state.diagnostics?.sources || {};
  return kinds.reduce(
    (total, kind) => total + Number(diagnostics[kind]?.indexed_sessions || 0),
    0
  );
}

export async function fetchJson(url, options) {
  return requestJson(url, options, {
    formatError: (status) => t("requestFailed", { status }),
    translateCode: translateBackendError,
  });
}
export function visibleSessions() {
  return state.sessions;
}
function buildDismissButton(onDismiss) {
  const button = document.createElement("button");
  button.type = "button";
  button.className = "app-banner-dismiss";
  button.setAttribute("aria-label", t("dismissNotice"));
  button.textContent = "×";
  button.addEventListener("click", onDismiss);
  return button;
}

const showToast = createToastController({
  document,
  dismissLabel: () => t("dismissNotice"),
  createDismissIcon: () => createIcon("x", { size: 12 }),
});

export function announce(message, options) {
  // 播报独立于提示队列，避免常驻提示占满时延迟或丢失操作反馈。
  // 带动作的提示（如撤销）把动作拼入播报文本：#aria-live 只写纯文本，
  // 否则读屏用户不知道限时动作存在。
  const ariaLive = document.querySelector("#aria-live");
  if (ariaLive)
    ariaLive.textContent = options?.actionLabel
      ? t("toastActionAvailable", {
          message,
          action: options.actionLabel,
        })
      : message;
  showToast(message, options);
}

// 错误横幅改为手动关闭：含恢复指引的错误若被定时器冲掉，用户会丢失下一步线索。
export function showError(message) {
  let banner = document.querySelector("#error-banner");
  if (!banner) {
    banner = document.createElement("div");
    banner.id = "error-banner";
    banner.className = "error-banner";
    banner.setAttribute("role", "alert");
    document.querySelector(".page-shell").prepend(banner);
  }
  const text = document.createElement("span");
  text.className = "error-banner-text";
  text.textContent = message;
  banner.replaceChildren(
    text,
    buildDismissButton(() => banner.classList.add("hidden"))
  );
  banner.classList.remove("hidden");
}
