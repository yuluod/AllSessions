// 应用入口:装配各模块、绑定全局事件并执行初始化与首屏加载。
import {
  t,
  getLang,
  setLang,
  refreshLanguage,
  updateStaticI18n,
} from "./i18n.js";
import { initTheme, setScheme } from "./theme-manager.js";
import { initPaneLayout, syncRailToggle } from "./pane-layout.js";
import { initReadingToolbar } from "./reading-toolbar.js";
import { bindPopoverMenus, showDialogFromPopover } from "./ui-components.js";
import {
  shouldConfirmResume,
  setConfirmResume,
} from "./interaction-preferences.js";
import { resolveGlobalShortcut, resolveTabIndex } from "./keyboard-nav.js";
import { exportSessionMarkdown, exportSessionJson } from "./session-export.js";
import { exportStats } from "./stats-export.js";
import { bindModelPrices } from "./model-prices-view.js";
import { expireProjectReviewActivity } from "./project-review.js";
import { bindTauriSessionEvents } from "./session-events.js";
import { DESKTOP_RUNTIME_REQUIRED } from "./api-client.js";
import {
  INSPECTOR_DRAWER_QUERY,
  MOBILE_LAYOUT_QUERY,
  announce,
  detailRequestGate,
  elements,
  fetchJson,
  scrollToWorkspaceSection,
  sessionRequestGate,
  sessionWorkspace,
  showError,
  state,
  visibleSessions,
} from "./app/shared.js";
import {
  bindFilterActions,
  resetFilterState,
  restoreFromUrl,
  setSourceKindFilter,
  setActivityRange,
  syncFilterControls,
  syncSessionRoot,
  syncUrl,
  updateFacetFilters,
} from "./app/filters.js";
import {
  bindSessionListActions,
  renderSessionList,
  setSessionSelected,
  syncSessionWriteTimes,
  updateBulkToolbar,
} from "./app/session-list.js";
import {
  parseWorkspaceTags,
  renderDetailTags,
  renderPropsPanel,
  renderRawEvents,
  resumeCurrentSession,
  revealCurrentPath,
  setDetailPlaceholder,
  setInspectorOpen,
  setPropsPlaceholder,
  syncDetailTitle,
  syncInspectorLayout,
  syncSessionArchiveButton,
  syncSessionDeleteButton,
  syncRoleFilterButtons,
  syncSessionWorkspaceControls,
  updateTabs,
} from "./app/detail-view.js";
import {
  applySoftDeletion,
  clearPendingArchive,
  clearPendingDeletion,
  closeArchiveConfirmDialog,
  closeDeleteDialog,
  confirmPermanentDeletion,
  confirmSessionArchive,
  openArchiveConfirmDialog,
  openDeleteDialog,
  restoreRemovedMessage,
  setSessionArchived,
  showPermanentDeleteConfirmation,
} from "./app/dialogs.js";
import {
  exportSelectedSessions,
  loadWorkspaceState,
  updateSessionWorkspace,
} from "./app/workspace.js";
import {
  bindStatsNavigation,
  indexProgressPoller,
  loadCapabilities,
  loadFacets,
  loadMoreSessions,
  loadSessionDetail,
  loadSessions,
  loadStats,
  renderCurrentStats,
  loadWorkspaceDiagnostics,
  refreshWorkspace,
} from "./app/data.js";
import {
  syncSchemeToggle,
  syncShortcutHints,
  renderWorkspaceStatus,
} from "./app/status.js";
import {
  activateWorkspaceView,
  showWorkspaceView,
  renderMcpView,
  bindTauriTrayEvents,
  closeTopDialogFromKeyboard,
  isEditableShortcutTarget,
  moveSessionSelection,
  openActivitySearch,
  openFocusedSession,
  openReviewSession,
  refreshSessions,
} from "./app/navigation.js";
import {
  bindTauriSettingsEvent,
  initializeControllers,
  conversationView,
  handoffController,
  maintenanceController,
  settingsController,
  updateController,
} from "./app/controllers.js";

// 在首次渲染前连接交互回调，视图无需反向导入数据和导航模块。
bindFilterActions({ activateWorkspaceView, loadSessions, refreshWorkspace });
bindSessionListActions({
  loadSessions,
  loadMoreSessions,
  loadSessionDetail,
  loadStats,
});
const onSelectSession = (key) =>
  openReviewSession(key).catch((error) => showError(error.message));
bindStatsNavigation({
  onSelectSession,
  onSelectRanking: (kind, value) =>
    openActivitySearch(kind, value).catch((error) => showError(error.message)),
});
initializeControllers({
  onSelectSession,
  onRequestDelete: (message) => openDeleteDialog({ kind: "message", message }),
  onRestoreMessage: restoreRemovedMessage,
  onLanguageChanged: rerenderLocalizedContent,
  onWorkspaceImported: async () => {
    await loadWorkspaceState();
    await refreshWorkspace(["facets", "diagnostics", "query", "stats"]);
    const key = state.currentDetail?.summary?._key;
    if (key && key === state.selectedSessionKey) {
      await loadSessionDetail(key, { live: true });
    }
    return state.workspace.storage;
  },
  refreshData: () =>
    refreshWorkspace(["facets", "diagnostics", "sessions", "stats"]),
});

initTheme();
initPaneLayout();
initReadingToolbar();

let trayLanguageUpdate = Promise.resolve();

function syncTrayLanguage() {
  if (!window.__TAURI__?.core?.invoke) return;
  const language = getLang();
  trayLanguageUpdate = trayLanguageUpdate
    .then(() =>
      fetchJson("/api/tray/language", { method: "POST", body: { language } })
    )
    .catch((error) => console.error("更新托盘语言失败", error));
}

function rerenderLocalizedContent() {
  syncSchemeToggle();
  syncRailToggle();
  syncSessionRoot();
  updateFacetFilters();
  syncFilterControls();
  if (state.workspaceLoadError) {
    renderWorkspaceLoadFailure(state.workspaceLoadError);
  } else {
    renderSessionList();
  }
  if (state.currentDetail) {
    syncDetailTitle(state.currentDetail.summary);
    renderDetailTags(state.currentDetail.summary);
    syncSessionWorkspaceControls(state.currentDetail.summary);
    syncSessionArchiveButton();
    syncSessionDeleteButton();
    renderPropsPanel(state.currentDetail.summary);
    conversationView.renderConversation(
      state.currentDetail.conversation_messages
    );
    renderRawEvents(state.currentDetail.raw_events);
    updateTabs();
  } else if (elements.detailLoading.hidden) {
    setDetailPlaceholder(t("selectSession"), t("selectSessionDesc"));
    setPropsPlaceholder(t("selectSession"));
  }
  updateBulkToolbar();
  if (state.stats) {
    renderCurrentStats();
  }
  renderWorkspaceStatus();
  syncShortcutHints();
  settingsController.renderLocalized();
  syncTrayLanguage();
  maintenanceController.renderLocalized();
  updateController.renderLocalized();
  renderMcpView();
  handoffController?.onLanguageChanged();
}
function isDesktopRuntimeUnavailable(error) {
  return error instanceof Error && error.code === DESKTOP_RUNTIME_REQUIRED;
}
function renderWorkspaceLoadFailure(error) {
  state.workspaceLoadError = error;
  const message =
    error instanceof Error && error.message ? error.message : t("errorUnknown");
  const stateCard = document.createElement("section");
  stateCard.className = "workspace-load-state";
  stateCard.setAttribute("role", "alert");

  const heading = document.createElement("h2");
  heading.textContent = t("workspaceUnavailable");

  const copy = document.createElement("p");
  copy.textContent = isDesktopRuntimeUnavailable(error)
    ? t("desktopAppRequired")
    : t("workspaceLoadHelp");

  const retryButton = document.createElement("button");
  retryButton.className = "ghost-button";
  retryButton.type = "button";
  retryButton.textContent = t("retry");
  retryButton.addEventListener("click", async () => {
    retryButton.disabled = true;
    retryButton.textContent = t("retrying");
    await loadInitialWorkspace();
  });

  const actions = document.createElement("div");
  actions.className = "workspace-load-actions";
  actions.append(retryButton);
  if (!isDesktopRuntimeUnavailable(error)) {
    const settingsButton = document.createElement("button");
    settingsButton.className = "ghost-button";
    settingsButton.type = "button";
    settingsButton.textContent = t("openSettingsForRecovery");
    settingsButton.addEventListener("click", () => {
      void settingsController.open("sources");
    });
    actions.append(settingsButton);
  }

  stateCard.append(heading, copy);
  if (!isDesktopRuntimeUnavailable(error)) {
    const detail = document.createElement("p");
    detail.className = "workspace-load-detail";
    detail.textContent = message;
    stateCard.append(detail);
  }
  stateCard.append(actions);
  elements.sessionList.replaceChildren(stateCard);
  elements.activeFilterBar?.replaceChildren();
  elements.sessionCount.textContent = "-";
  elements.sessionRoot.textContent = t("workspaceUnavailable");
  elements.sessionRoot.removeAttribute("title");
  renderWorkspaceStatus();
}

function openRecoverySettingsOnce() {
  if (
    state.capabilities?.recovery_required !== true ||
    state.recoverySettingsOpened
  ) {
    return;
  }
  state.recoverySettingsOpened = true;
  void settingsController.open("sources");
}

async function bindTauriSessionEventsOnce() {
  if (state.tauriEventsBound) return;
  try {
    await bindTauriSessionEvents({
      onIndexProgress: () => void indexProgressPoller.refresh(),
      refresh: async () => {
        void indexProgressPoller.refresh();
        await refreshWorkspace(["facets", "diagnostics", "sessions", "stats"]);
      },
      onSessionAdded: (summary) => {
        const ariaLive = document.querySelector("#aria-live");
        if (!ariaLive) return;
        const message = `${t("newSessionAdded")}: ${summary.cwd || summary.id}`;
        ariaLive.textContent = message;
        // 只在内容未被后续通告覆盖时清空，避免截断排队中的下一条播报。
        setTimeout(() => {
          if (ariaLive.textContent === message) ariaLive.textContent = "";
        }, 3000);
      },
      onMalformed: (error) =>
        console.warn("Invalid session event payload", error),
      onError: (error) => {
        console.error(error);
        showError(`${t("refreshFailed")}: ${error.message}`);
      },
    });
    state.tauriEventsBound = true;
  } catch (error) {
    console.warn("Tauri session event binding is unavailable", error);
  }
}

async function loadInitialWorkspace() {
  if (!state._initialized) {
    state.scanning = true;
    renderSessionList();
  }
  try {
    // 后端首次扫描在后台进行，先订阅事件再拉取，避免漏掉扫描完成通知。
    await bindTauriSessionEventsOnce();
    await loadWorkspaceState();
    await Promise.all([loadFacets(), loadCapabilities()]);
    // /api/settings 聚合诊断与存储信息，不在首屏关键路径上，后台补齐。
    void loadWorkspaceDiagnostics().catch((error) => {
      console.error("读取工作区诊断失败", error);
    });
    const sessionsLoaded = await loadSessions({ reportError: false });
    if (!sessionsLoaded) {
      throw state.lastSessionError || new Error(t("loadListFailed"));
    }
    state._initialized = true;
    void indexProgressPoller.refresh();
    state.workspaceLoadError = null;
    void loadStats();
    openRecoverySettingsOnce();
    return true;
  } catch (error) {
    console.error(error);
    state._initialized = false;
    renderWorkspaceLoadFailure(error);
    openRecoverySettingsOnce();
    return false;
  }
}

async function initialize() {
  window.addEventListener("languagechange", () => {
    if (refreshLanguage()) rerenderLocalizedContent();
  });
  syncTrayLanguage();
  restoreFromUrl();
  maintenanceController.bind();
  syncInspectorLayout();
  syncSchemeToggle();
  elements.schemeOptions.forEach((button) => {
    button.addEventListener("click", () =>
      setScheme(button.dataset.schemeOption)
    );
  });
  elements.statusLanguage?.addEventListener("click", () => {
    setLang(getLang() === "zh" ? "en" : "zh");
    rerenderLocalizedContent();
  });
  document.addEventListener("allsessions:themechange", () => {
    syncSchemeToggle();
    // 图表色读 --src-* token：主题切换后重绘统计，扇区颜色才随主题更新。
    if (state.activeView === "stats" && state.stats) renderCurrentStats();
  });
  bindPopoverMenus();
  // 空态快捷操作：直达搜索与统计视图。
  document
    .getElementById("empty-search-action")
    ?.addEventListener("click", () => {
      elements.searchInput?.focus();
      elements.searchInput?.select();
    });
  document
    .getElementById("empty-stats-action")
    ?.addEventListener("click", () => {
      document.querySelector('[data-sidebar-tab="stats"]')?.click();
    });
  window
    .matchMedia(INSPECTOR_DRAWER_QUERY)
    .addEventListener("change", syncInspectorLayout);

  elements.sourceRailItems.forEach((button) => {
    button.addEventListener("click", () => {
      setSourceKindFilter(button.dataset.sourceKind || "").catch((error) => {
        console.error(error);
        showError(`${t("loadListFailed")}: ${error.message}`);
      });
    });
  });
  elements.statusHealthButton?.addEventListener("click", () => {
    void settingsController.open("sources");
  });
  elements.statusWatch?.addEventListener("click", () => {
    void settingsController.open("sources");
  });
  elements.statusFilterClear?.addEventListener("click", () => {
    // 一键回到「全部会话」：状态栏是过滤条件的汇总出口，
    // 比逐项清空搜索框、下拉与开关更短路径。
    resetFilterState();
    syncFilterControls();
    syncUrl();
    void refreshWorkspace(["query", "stats"]).catch((error) => {
      console.error(error);
      showError(`${t("loadListFailed")}: ${error.message}`);
    });
  });

  const filterToggle = document.querySelector("#session-filter-toggle");
  if (filterToggle) {
    const key = "allsessions_session_filters_expanded";
    filterToggle.setAttribute(
      "aria-expanded",
      String(localStorage.getItem(key) === "1")
    );
    filterToggle.addEventListener("click", () => {
      const expanded = filterToggle.getAttribute("aria-expanded") !== "true";
      filterToggle.setAttribute("aria-expanded", String(expanded));
      localStorage.setItem(key, expanded ? "1" : "0");
    });
  }

  elements.providerFilter?.addEventListener("change", async (event) => {
    state.filters.provider = event.target.value;
    syncUrl();
    await refreshWorkspace(["query", "stats"]);
  });

  elements.dateFilter?.addEventListener("change", async (event) => {
    const date = event.target.value;
    await setActivityRange({ start: date, end: date });
  });

  elements.workspaceTagFilter?.addEventListener("change", async (event) => {
    state.filters.tag = event.target.value;
    syncUrl();
    await refreshWorkspace(["query", "stats"]);
  });

  elements.sessionSort?.addEventListener("change", (event) => {
    state.sessionSort = event.target.value;
    syncUrl();
    void loadSessions({ background: true });
  });

  elements.resetFilters?.addEventListener("click", async () => {
    resetFilterState();
    syncFilterControls();
    syncUrl();
    await refreshWorkspace(["query", "stats"]);
  });

  elements.refreshBtn?.addEventListener("click", () => {
    void refreshSessions();
  });

  if (elements.showArchivedToggle) {
    elements.showArchivedToggle.addEventListener("change", async () => {
      state.showArchived = elements.showArchivedToggle.checked;
      syncUrl();
      await refreshWorkspace(["query", "stats", "facets"]);
    });
  }

  if (elements.showCodexArchivedToggle) {
    elements.showCodexArchivedToggle.addEventListener("change", async () => {
      state.showCodexArchived = elements.showCodexArchivedToggle.checked;
      syncUrl();
      await refreshWorkspace(["query", "stats", "facets"]);
    });
  }

  if (elements.showHiddenToggle) {
    elements.showHiddenToggle.addEventListener("change", async () => {
      state.showHidden = elements.showHiddenToggle.checked;
      syncUrl();
      await refreshWorkspace(["query", "stats", "facets"]);
    });
  }

  if (elements.showRemovedToggle) {
    elements.showRemovedToggle.addEventListener("change", async () => {
      state.showRemoved = elements.showRemovedToggle.checked;
      syncUrl();
      await refreshWorkspace(["query", "stats", "facets"]);
    });
  }

  elements.favoriteOnlyToggle?.addEventListener("click", async () => {
    state.favoriteOnly = !state.favoriteOnly;
    syncFilterControls();
    syncUrl();
    await refreshWorkspace(["query", "stats"]);
  });

  document
    .querySelector("#bulk-select-toggle")
    ?.addEventListener("click", () => {
      state.bulkSelectionMode = !state.bulkSelectionMode;
      if (!state.bulkSelectionMode) state.selectedSessionKeys.clear();
      renderSessionList();
    });
  elements.selectVisibleBtn?.addEventListener("click", () => {
    const visible = visibleSessions();
    const allSelected =
      visible.length > 0 &&
      visible.every((session) => state.selectedSessionKeys.has(session._key));
    visible.forEach((session) =>
      setSessionSelected(session._key, !allSelected)
    );
  });
  elements.clearSelectionBtn?.addEventListener("click", () => {
    state.bulkSelectionMode = false;
    state.selectedSessionKeys.clear();
    renderSessionList();
  });
  elements.bulkExportBtn?.addEventListener("click", exportSelectedSessions);

  elements.openCodexArchiveBtn?.addEventListener("click", async () => {
    state.showCodexArchived = true;
    state.filters.source_kind = "codex_archived";
    if (elements.showCodexArchivedToggle)
      elements.showCodexArchivedToggle.checked = true;
    syncFilterControls();
    syncUrl();
    showWorkspaceView("list");
    await refreshWorkspace(["query", "stats", "facets"]);
    elements.sidebarLeft?.scrollIntoView({ block: "start" });
  });

  elements.mobileBackBtn?.addEventListener("click", () =>
    scrollToWorkspaceSection(elements.sidebarLeft)
  );

  elements.sessionDeleteBtn?.addEventListener("click", () =>
    openDeleteDialog({ kind: "session" })
  );
  elements.sessionArchiveBtn?.addEventListener("click", async () => {
    const key = state.currentDetail?.summary?._key;
    if (!key) return;
    if (sessionWorkspace(key).archived !== true) {
      openArchiveConfirmDialog(key);
      return;
    }
    elements.sessionArchiveBtn.disabled = true;
    try {
      await setSessionArchived(key, false);
    } catch (error) {
      showError(`${t("workspaceSaveFailed")}: ${error.message}`);
    } finally {
      elements.sessionArchiveBtn.disabled = false;
    }
  });
  elements.archiveDialogClose?.addEventListener(
    "click",
    closeArchiveConfirmDialog
  );
  elements.archiveDialogCancel?.addEventListener(
    "click",
    closeArchiveConfirmDialog
  );
  elements.archiveDialogConfirm?.addEventListener(
    "click",
    confirmSessionArchive
  );
  elements.archiveDialog?.addEventListener("click", (event) => {
    if (event.target === elements.archiveDialog) closeArchiveConfirmDialog();
  });
  elements.archiveDialog?.addEventListener("cancel", (event) => {
    if (elements.archiveDialogConfirm?.disabled) event.preventDefault();
    else clearPendingArchive();
  });
  elements.deleteDialogClose?.addEventListener("click", closeDeleteDialog);
  // 最高风险弹窗的主行动区给显式取消出口，与右上角关闭一致走安全关闭。
  document
    .querySelector("#delete-cancel-btn")
    ?.addEventListener("click", closeDeleteDialog);
  elements.deleteSoftBtn?.addEventListener("click", applySoftDeletion);
  elements.deletePermanentBtn?.addEventListener(
    "click",
    showPermanentDeleteConfirmation
  );
  elements.deleteConfirmBtn?.addEventListener(
    "click",
    confirmPermanentDeletion
  );
  elements.deleteDialog?.addEventListener("click", (event) => {
    if (event.target === elements.deleteDialog) closeDeleteDialog();
  });
  elements.deleteDialog?.addEventListener("cancel", (event) => {
    if (elements.deleteConfirmBtn?.disabled) event.preventDefault();
    else clearPendingDeletion();
  });

  elements.sessionInspectorToggle?.addEventListener("click", () => {
    const panel = elements.propsContent?.closest(".props-panel");
    setInspectorOpen(!panel?.classList.contains("is-open"));
  });
  elements.propsCloseBtn?.addEventListener("click", () => {
    setInspectorOpen(false);
    elements.sessionInspectorToggle?.focus();
  });
  // 抽屉布局下信息面板为浮动层：点击面板与开关以外的区域视为关闭意图。
  // pointerdown 先于目标元素自身的 click 生效，避免外部按钮"点了没反应"的观感。
  document.addEventListener("pointerdown", (event) => {
    const panel = elements.propsContent?.closest(".props-panel");
    if (!panel?.classList.contains("is-open")) return;
    if (!window.matchMedia(INSPECTOR_DRAWER_QUERY).matches) return;
    const target = event.target;
    if (!(target instanceof Node)) return;
    if (panel.contains(target)) return;
    if (elements.sessionInspectorToggle?.contains(target)) return;
    setInspectorOpen(false);
  });

  const workspaceTabs = Array.from(document.querySelectorAll(".sidebar-tab"));
  workspaceTabs.forEach((tab) => {
    tab.addEventListener("click", () => {
      activateWorkspaceView(tab.dataset.sidebarTab).catch((error) => {
        console.error(error);
        showError(error.message);
      });
    });
    tab.addEventListener("keydown", (event) => {
      const columns = workspaceTabs.filter(
        (item) => item.offsetTop === workspaceTabs[0].offsetTop
      ).length;
      const nextIndex = resolveTabIndex(
        event.key,
        workspaceTabs.indexOf(tab),
        workspaceTabs.length,
        columns
      );
      if (nextIndex === null) return;
      event.preventDefault();
      workspaceTabs[nextIndex].focus();
      workspaceTabs[nextIndex].click();
    });
  });

  for (const [button, exportSession] of [
    [elements.exportMdBtn, exportSessionMarkdown],
    [elements.exportJsonBtn, exportSessionJson],
  ]) {
    button?.addEventListener("click", async () => {
      if (!state.currentDetail) return;
      try {
        await exportSession(state.currentDetail, {
          redact: elements.exportRedactToggle?.checked === true,
        });
      } catch (error) {
        showError(`${t("exportSessionFailed")}: ${error.message}`);
      }
    });
  }

  for (const button of elements.statsExportButtons || []) {
    button.addEventListener("click", () => {
      exportStats(state.stats, button.dataset.statsExport, {
        redact: elements.statsExportRedactToggle?.checked !== false,
      });
    });
  }

  // 完整导出走后端重新遍历原始会话，导出不受已加载窗口约束；
  // 原始事件量巨大的会话先给出规模提示并确认后再解析。
  const FULL_EXPORT_CONFIRM_EVENTS = 20_000;
  let pendingFullExport = null;
  let fullExportRunning = false;

  async function runFullExport() {
    const pending = pendingFullExport;
    if (!pending || fullExportRunning) return;
    fullExportRunning = true;
    const buttons = [
      elements.exportMdBtn,
      elements.exportJsonBtn,
      elements.exportFullMdBtn,
      elements.exportFullJsonBtn,
      elements.exportFullDialogConfirm,
    ].filter(Boolean);
    buttons.forEach((button) => (button.disabled = true));
    elements.exportFullDialogStatus.textContent = t("exportFullInProgress");
    try {
      const detail = await fetchJson(
        `/api/sessions/${encodeURIComponent(pending.key)}/export`
      );
      pendingFullExport = null;
      elements.exportFullDialog?.close();
      const options = { redact: pending.redact, full: true };
      if (pending.format === "json") {
        await exportSessionJson(detail, options);
      } else {
        await exportSessionMarkdown(detail, options);
      }
    } catch (error) {
      const message = `${t("exportFullFailed")}: ${error.message}`;
      if (elements.exportFullDialog?.open) {
        elements.exportFullDialogStatus.textContent = message;
      } else {
        showError(message);
      }
    } finally {
      fullExportRunning = false;
      buttons.forEach((button) => (button.disabled = false));
    }
  }

  function requestFullExport(format) {
    const summary = state.currentDetail?.summary;
    if (!summary?._key || fullExportRunning) return;
    pendingFullExport = {
      key: summary._key,
      format,
      redact: elements.exportRedactToggle?.checked === true,
    };
    const events = Number(summary.event_count) || 0;
    if (events > FULL_EXPORT_CONFIRM_EVENTS && elements.exportFullDialog) {
      elements.exportFullDialogDesc.textContent = t("exportFullConfirmDesc", {
        n: events,
      });
      elements.exportFullDialogStatus.textContent = "";
      showDialogFromPopover(elements.exportFullDialog);
      elements.exportFullDialogConfirm?.focus();
      return;
    }
    void runFullExport();
  }

  function closeFullExportDialog() {
    if (elements.exportFullDialogConfirm?.disabled) return;
    elements.exportFullDialog?.close();
    pendingFullExport = null;
  }

  elements.exportFullMdBtn?.addEventListener("click", () => {
    requestFullExport("markdown");
  });
  elements.exportFullJsonBtn?.addEventListener("click", () => {
    requestFullExport("json");
  });
  elements.exportFullDialogConfirm?.addEventListener("click", () => {
    void runFullExport();
  });
  elements.exportFullDialogClose?.addEventListener(
    "click",
    closeFullExportDialog
  );
  elements.exportFullDialogCancel?.addEventListener(
    "click",
    closeFullExportDialog
  );
  elements.exportFullDialog?.addEventListener("click", (event) => {
    if (event.target === elements.exportFullDialog) closeFullExportDialog();
  });
  elements.exportFullDialog?.addEventListener("cancel", (event) => {
    if (elements.exportFullDialogConfirm?.disabled) event.preventDefault();
    else pendingFullExport = null;
  });

  // 收藏/取消共用通路：完成后 toast 提供撤销，撤销不再重复给撤销。
  async function setSessionFavorite(key, favorite, offerUndo = true) {
    await updateSessionWorkspace(key, { favorite });
    if (state.currentDetail?.summary?._key === key) {
      syncSessionWorkspaceControls(state.currentDetail.summary);
      renderDetailTags(state.currentDetail.summary);
    }
    await refreshWorkspace(["query", "stats", "facets"]);
    announce(
      t(favorite ? "sessionFavorited" : "sessionUnfavorited"),
      offerUndo
        ? {
            actionLabel: t("toastUndo"),
            onAction: () => {
              void setSessionFavorite(key, !favorite, false).catch((error) =>
                showError(`${t("workspaceSaveFailed")}: ${error.message}`)
              );
            },
          }
        : undefined
    );
  }

  elements.sessionFavoriteBtn?.addEventListener("click", async () => {
    const key = state.currentDetail?.summary?._key;
    if (!key) return;
    elements.sessionFavoriteBtn.disabled = true;
    try {
      await setSessionFavorite(key, sessionWorkspace(key).favorite !== true);
    } catch (error) {
      showError(`${t("workspaceSaveFailed")}: ${error.message}`);
    } finally {
      elements.sessionFavoriteBtn.disabled = false;
    }
  });

  // 双击详情标题进入内联重命名：Enter/失焦保存，Esc 取消，空值恢复原始标题。
  elements.detailTitle?.addEventListener("dblclick", () => {
    const summary = state.currentDetail?.summary;
    const key = summary?._key;
    if (!key || elements.detailTitle.querySelector("input")) return;
    const input = document.createElement("input");
    input.className = "detail-title-input";
    input.type = "text";
    input.maxLength = 120;
    input.value = sessionWorkspace(summary).display_name || "";
    input.placeholder = summary.title || t("workspaceDisplayNamePlaceholder");
    input.setAttribute("aria-label", t("renameSession"));
    let cancelled = false;
    const stillOpen = () => state.currentDetail?.summary?._key === key;
    const finish = async () => {
      const name = input.value.trim();
      const previous = sessionWorkspace(summary).display_name || "";
      if (!cancelled && name !== previous) {
        try {
          await updateSessionWorkspace(key, { display_name: name });
          if (stillOpen()) syncSessionWorkspaceControls(summary);
          renderSessionList();
          announce(t("workspaceSaved"));
        } catch (error) {
          showError(`${t("workspaceSaveFailed")}: ${error.message}`);
        }
      }
      if (stillOpen()) syncDetailTitle(summary);
    };
    input.addEventListener("keydown", (event) => {
      if (event.key === "Enter") input.blur();
      else if (event.key === "Escape") {
        cancelled = true;
        input.blur();
      }
    });
    input.addEventListener("blur", () => void finish());
    elements.detailTitle.replaceChildren(input);
    input.focus();
    input.select();
  });

  elements.saveSessionWorkspaceBtn?.addEventListener("click", async () => {
    const key = state.currentDetail?.summary?._key;
    if (!key) return;
    elements.saveSessionWorkspaceBtn.disabled = true;
    try {
      await updateSessionWorkspace(key, {
        display_name: elements.sessionNameInput?.value || "",
        tags: parseWorkspaceTags(elements.sessionTagsInput?.value || ""),
        note: elements.sessionNoteInput?.value || "",
      });
      syncSessionWorkspaceControls(state.currentDetail.summary);
      syncDetailTitle(state.currentDetail.summary);
      renderDetailTags(state.currentDetail.summary);
      renderSessionList();
      await loadFacets();
      announce(t("workspaceSaved"));
      if (elements.sessionOrganizeMenu) {
        elements.sessionOrganizeMenu.open = false;
        // 保存入口在整理菜单内，关闭后焦点还给菜单开关，避免掉到 body。
        elements.sessionOrganizeMenu.querySelector("summary")?.focus();
      }
    } catch (error) {
      showError(`${t("workspaceSaveFailed")}: ${error.message}`);
    } finally {
      elements.saveSessionWorkspaceBtn.disabled = false;
    }
  });
  elements.revealSourceBtn?.addEventListener("click", () => {
    void revealCurrentPath("source");
  });
  elements.revealProjectBtn?.addEventListener("click", () => {
    void revealCurrentPath("project");
  });
  elements.resumeSessionBtn?.addEventListener("click", () => {
    void resumeCurrentSession();
  });

  let searchDebounce = null;
  document
    .querySelector("#project-review-open")
    ?.addEventListener("click", () => {
      activateWorkspaceView("stats")
        .then(() => loadStats())
        .catch((error) => showError(error.message));
    });
  document
    .querySelector("#search-sort")
    ?.addEventListener("change", (event) => {
      state.searchSort = event.target.value;
      void loadSessions();
    });
  // 结构化搜索筛选：改动即重查；日期与正则即时生效。
  // 输入框（关键词、工具名）必须先写入 state、只对重新查询防抖——
  // 若把状态更新也延迟，两个输入框会在 300ms 内互相取消尚未写入的值。
  const cancelPendingSearch = () => {
    clearTimeout(searchDebounce);
    sessionRequestGate.cancel();
    detailRequestGate.cancel();
    state.selectedSearchHit = null;
  };
  const scheduleSearchReload = () => {
    cancelPendingSearch();
    searchDebounce = setTimeout(() => {
      syncUrl();
      void loadSessions();
    }, 300);
  };
  elements.searchRoleFilter?.addEventListener("change", (event) => {
    state.searchRole = event.target.value;
    syncUrl();
    void loadSessions();
  });
  elements.searchToolInput?.addEventListener("input", (event) => {
    state.searchTool = event.target.value.trim();
    scheduleSearchReload();
  });
  elements.searchFromInput?.addEventListener("change", (event) => {
    state.searchFrom = event.target.value;
    syncUrl();
    void loadSessions();
  });
  elements.searchToInput?.addEventListener("change", (event) => {
    state.searchTo = event.target.value;
    syncUrl();
    void loadSessions();
  });
  elements.searchRegexToggle?.addEventListener("click", () => {
    state.searchRegex = !state.searchRegex;
    syncFilterControls();
    syncUrl();
    void loadSessions();
  });
  document
    .querySelector("#search-full-session")
    ?.addEventListener("click", () => {
      state.selectedSearchHit = null;
      void loadSessionDetail(state.selectedSessionKey);
    });
  elements.searchInput?.addEventListener("input", (event) => {
    const query = event.target.value.trim();
    const switchedView = state.activeView !== "list";
    state.searchQuery = query;
    cancelPendingSearch();
    searchDebounce = setTimeout(async () => {
      if (switchedView) {
        showWorkspaceView("list");
      }
      syncUrl();
      await loadSessions();
      if (switchedView && window.matchMedia(MOBILE_LAYOUT_QUERY).matches) {
        scrollToWorkspaceSection(elements.sidebarLeft);
      }
    }, 300);
  });

  document.addEventListener("keydown", (event) => {
    if (event.defaultPrevented) return;
    const activeElement = document.activeElement;
    const action = resolveGlobalShortcut(event, {
      editableTarget: isEditableShortcutTarget(event.target),
      bulkSelection:
        state.bulkSelectionMode || state.selectedSessionKeys.size > 0,
      focusedSession: Boolean(activeElement?.matches?.(".session-item")),
      focusedSessionKey: activeElement
        ?.closest?.(".session-row")
        ?.querySelector(".session-item")?.dataset.sessionKey,
      detailSessionKey: state.currentDetail?.summary?._key,
      dialogOpen: Boolean(document.querySelector("dialog[open]")),
      settingsDialogActive:
        activeElement?.closest?.("dialog[open]") === elements.settingsDialog,
      inspectorOpen: Boolean(
        window.matchMedia(INSPECTOR_DRAWER_QUERY).matches &&
        elements.propsContent
          ?.closest(".props-panel")
          ?.classList.contains("is-open")
      ),
      arrowFromList:
        activeElement?.matches?.(".session-item") ||
        activeElement === document.body,
    });
    if (!action) return;
    switch (action.type) {
      case "close-dialog":
        if (closeTopDialogFromKeyboard()) event.preventDefault();
        break;
      case "close-inspector":
        event.preventDefault();
        setInspectorOpen(false);
        elements.sessionInspectorToggle?.focus();
        break;
      case "focus-search":
        event.preventDefault();
        if (state.activeView !== "list") void activateWorkspaceView("list");
        elements.searchInput?.focus();
        elements.searchInput?.select();
        break;
      case "toggle-settings":
        event.preventDefault();
        if (elements.settingsDialog?.open) {
          settingsController.close();
        } else if (!document.querySelector("dialog[open]")) {
          void settingsController.open();
        }
        break;
      case "refresh":
        event.preventDefault();
        void refreshSessions();
        break;
      case "toggle-inspector":
        event.preventDefault();
        setInspectorOpen(
          !elements.propsContent
            ?.closest(".props-panel")
            ?.classList.contains("is-open")
        );
        break;
      case "switch-view":
        event.preventDefault();
        activateWorkspaceView(action.view).catch((error) => {
          console.error(error);
          showError(error.message);
        });
        break;
      case "toggle-selection": {
        event.preventDefault();
        const key = activeElement.dataset.sessionKey;
        setSessionSelected(key, !state.selectedSessionKeys.has(key));
        break;
      }
      case "move-message":
        if (
          state.activeView === "list" &&
          state.activeTab === "conversation" &&
          state.currentDetail
        ) {
          event.preventDefault();
          conversationView.moveUserMessage(action.direction);
        }
        break;
      case "move-selection":
        event.preventDefault();
        if (state.activeView !== "list") void activateWorkspaceView("list");
        moveSessionSelection(action.direction);
        break;
      case "open-focused":
        if (openFocusedSession()) event.preventDefault();
        break;
      case "focus-detail-search":
        event.preventDefault();
        if (state.currentDetail && state.activeView === "list") {
          if (state.activeTab !== "conversation") {
            state.activeTab = "conversation";
            updateTabs();
          }
          elements.detailSearchInput?.focus();
          elements.detailSearchInput?.select();
        } else {
          if (state.activeView !== "list") void activateWorkspaceView("list");
          elements.searchInput?.focus();
          elements.searchInput?.select();
        }
        break;
      case "shortcuts-help":
        event.preventDefault();
        if (!elements.shortcutsDialog?.open) {
          elements.shortcutsDialog?.showModal();
          elements.shortcutsDialogClose?.focus();
        }
        break;
      case "toggle-favorite":
        if (state.currentDetail && state.activeView === "list") {
          event.preventDefault();
          elements.sessionFavoriteBtn?.click();
        }
        break;
      case "toggle-archive":
        if (state.currentDetail && state.activeView === "list") {
          event.preventDefault();
          elements.sessionArchiveBtn?.click();
        }
        break;
      case "resume-session":
        if (
          state.currentDetail &&
          state.activeView === "list" &&
          !elements.resumeSessionBtn?.disabled
        ) {
          event.preventDefault();
          requestResumeWithConfirm();
        }
        break;
      case "load-more": {
        const loadMore =
          elements.sessionListPagination?.querySelector(".load-more-btn");
        if (loadMore && !loadMore.disabled) {
          event.preventDefault();
          loadMore.click();
        }
        break;
      }
    }
  });

  // 裸键 R 触发外部副作用（打开终端），后果比 f/a 重且不可撤销，
  // 先经轻量确认；勾选「不再提示」后持久化跳过。
  function requestResumeWithConfirm() {
    if (!shouldConfirmResume()) {
      elements.resumeSessionBtn?.click();
      return;
    }
    if (!elements.resumeConfirmDialog?.open) {
      if (elements.resumeConfirmSkip)
        elements.resumeConfirmSkip.checked = false;
      elements.resumeConfirmDialog?.showModal();
      elements.resumeConfirmAction?.focus();
    }
  }
  elements.resumeConfirmAction?.addEventListener("click", () => {
    if (elements.resumeConfirmSkip?.checked) {
      try {
        setConfirmResume(false);
      } catch {
        // 偏好写入失败不阻止已明确确认的本次恢复，下次仍需确认。
        showError(t("workspaceSaveFailed"));
      }
    }
    elements.resumeConfirmDialog?.close();
    elements.resumeSessionBtn?.click();
  });
  const closeResumeConfirm = () => elements.resumeConfirmDialog?.close();
  elements.resumeConfirmCancel?.addEventListener("click", closeResumeConfirm);
  elements.resumeConfirmClose?.addEventListener("click", closeResumeConfirm);
  elements.resumeConfirmDialog?.addEventListener("click", (event) => {
    if (event.target === elements.resumeConfirmDialog) closeResumeConfirm();
  });

  elements.shortcutsHelpBtn?.addEventListener("click", () => {
    if (!elements.shortcutsDialog?.open) {
      elements.shortcutsDialog?.showModal();
      elements.shortcutsDialogClose?.focus();
    }
  });
  elements.shortcutsDialogClose?.addEventListener("click", () =>
    elements.shortcutsDialog?.close()
  );
  elements.shortcutsDialog?.addEventListener("click", (event) => {
    if (event.target === elements.shortcutsDialog)
      elements.shortcutsDialog.close();
  });

  elements.tabButtons.forEach((button) => {
    button.addEventListener("click", () => {
      state.activeTab = button.dataset.tab;
      updateTabs();
    });
    button.addEventListener("keydown", (e) => {
      const tabs = elements.tabButtons;
      const idx = tabs.indexOf(button);
      let next = null;
      if (e.key === "ArrowRight") next = (idx + 1) % tabs.length;
      if (e.key === "ArrowLeft") next = (idx - 1 + tabs.length) % tabs.length;
      if (e.key === "Home") next = 0;
      if (e.key === "End") next = tabs.length - 1;
      if (next === null) return;
      e.preventDefault();
      tabs[next].focus();
      tabs[next].click();
    });
  });

  updateStaticI18n();
  document.documentElement.lang = getLang() === "zh" ? "zh-CN" : "en";
  syncShortcutHints();
  // 消息导航浮动目录：收起态即右缘进度轨；展开/收起偏好持久化，默认收起。
  // 放在 updateStaticI18n 之后，避免静态文案覆盖运行状态文案。
  const NAV_OUTLINE_KEY = "allsessions_nav_outline";
  const applyMessageOutlineCollapsed = (collapsed) => {
    const outline = elements.messageOutline;
    if (!outline) return;
    outline.classList.toggle("collapsed", collapsed);
    outline
      .closest(".conversation-body")
      ?.classList.toggle("outline-collapsed", collapsed);
    const toggle = elements.messageOutlineToggle;
    if (toggle) {
      toggle.textContent = t(
        collapsed ? "messageNav" : "messageOutlineCollapse"
      );
      toggle.setAttribute("aria-expanded", collapsed ? "false" : "true");
      toggle.title = t(
        collapsed ? "messageOutlineExpand" : "messageOutlineCollapse"
      );
    }
  };
  applyMessageOutlineCollapsed(
    localStorage.getItem(NAV_OUTLINE_KEY) !== "expanded"
  );
  elements.messageOutlineToggle?.addEventListener("click", () => {
    const collapsed = !elements.messageOutline.classList.contains("collapsed");
    localStorage.setItem(NAV_OUTLINE_KEY, collapsed ? "collapsed" : "expanded");
    applyMessageOutlineCollapsed(collapsed);
  });
  maintenanceController.renderLocalized();

  settingsController.bind();
  bindModelPrices({
    getModels: () => state.stats?.unpriced_models ?? [],
    requestJson: fetchJson,
    onSaved: loadStats,
  });
  // 更新检查与设置事件订阅不阻塞首屏:列表加载完成前不等待这两个
  // 网络往返,失败只记日志。
  void updateController.bind().catch((error) => {
    console.error("绑定更新通道失败", error);
  });
  void bindTauriSettingsEvent().catch((error) => {
    console.error("绑定设置事件失败", error);
  });
  void bindTauriTrayEvents().catch((error) => {
    console.error("绑定托盘会话事件失败", error);
  });

  // 会话内搜索的 Esc：有词先清空，空词退出焦点；都不冒泡到全局 Esc。
  elements.detailSearchInput?.addEventListener("keydown", (event) => {
    if (event.isComposing || event.keyCode === 229) return;
    if (event.key === "Enter") {
      event.preventDefault();
      event.stopPropagation();
      document
        .querySelector(event.shiftKey ? "#search-previous" : "#search-next")
        ?.click();
      return;
    }
    if (event.key !== "Escape") return;
    event.stopPropagation();
    if (elements.detailSearchInput.value) {
      elements.detailSearchInput.value = "";
      elements.detailSearchInput.dispatchEvent(new Event("input"));
    } else {
      elements.detailSearchInput.blur();
    }
  });
  elements.detailSearchInput?.addEventListener("input", (event) => {
    state.detailQuery = event.target.value.trim();
    if (state.currentDetail) {
      conversationView.renderConversation(
        state.currentDetail.conversation_messages || []
      );
    }
  });

  elements.showToolsToggle?.addEventListener("change", () => {
    state.showTools = elements.showToolsToggle.checked;
    if (state.currentDetail) {
      conversationView.renderConversation(
        state.currentDetail.conversation_messages || []
      );
    }
  });

  elements.showContextToggle?.addEventListener("change", () => {
    state.showContext = elements.showContextToggle.checked;
    if (state.currentDetail) {
      conversationView.renderConversation(
        state.currentDetail.conversation_messages || []
      );
    }
  });

  elements.conversationDescToggle?.addEventListener("change", () => {
    state.conversationDesc = elements.conversationDescToggle.checked;
    if (state.currentDetail) {
      conversationView.renderConversation(
        state.currentDetail.conversation_messages || []
      );
    }
  });

  document.querySelectorAll("#role-filter .role-filter-btn").forEach((btn) => {
    btn.addEventListener("click", () => {
      state.roleFilter = btn.dataset.role;
      syncRoleFilterButtons();
      if (state.currentDetail) {
        conversationView.renderConversation(
          state.currentDetail.conversation_messages || []
        );
      }
    });
  });

  // 原地更新会过期的活动提示，保留列表和时间线里的焦点。
  setInterval(() => {
    syncSessionWriteTimes();
    expireProjectReviewActivity(elements.projectReview);
  }, 30_000);
  await loadInitialWorkspace();
}

initialize().catch((error) => {
  console.error(error);
  renderWorkspaceLoadFailure(error);
});
