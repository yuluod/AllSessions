import { sourceAgentForKind, sourceRailItemState } from "../source-rail.js";
// 状态栏与来源栏:来源计数、扫描健康状态与快捷键提示。
import { getLang, t } from "../i18n.js";
import { getThemeState } from "../theme-manager.js";
import {
  SOURCE_RAIL_AGENTS,
  elements,
  sourceDiagnosticCount,
  state,
} from "./shared.js";
import { activeFilterEntries } from "./active-filters.js";

function renderSourceRail() {
  const filterView =
    state.activeView === "list" || state.activeView === "stats";
  if (elements.sourceRailHint) {
    elements.sourceRailHint.textContent = t(
      filterView ? "sourceRailHint" : "sourceRailOpenSessions"
    );
  }
  // 来源计数与项目计数同口径：只含当前显示开关下可见的会话，
  // 项目筛选不再改变来源栏的数字与提示。
  const sourceCounts = state.facets?.source_counts || null;
  elements.sourceRailItems.forEach((button) => {
    const item = sourceRailItemState(
      button.dataset.sourceKind,
      state.filters.source_kind,
      sourceCounts
    );
    button.classList.toggle("active", filterView && item.active);
    if (filterView) button.setAttribute("aria-pressed", String(item.active));
    else button.removeAttribute("aria-pressed");
    const count = button.querySelector("[data-source-count]");
    if (count) {
      const changed = (count.firstChild?.textContent ?? "") !== item.count;
      if (changed) count.classList.add("count-flash");
      count.classList.toggle("count-zero", item.count === "0");
      count.replaceChildren(document.createTextNode(item.count));
      if (changed) {
        requestAnimationFrame(() => count.classList.remove("count-flash"));
      }
    }
    button.classList.toggle("is-empty", item.empty);
    // 展开态的分组排列：有会话的来源在前、零会话的在后；
    // 分组只看计数，与是否选中无关——选中零会话来源时原地高亮，不跳到上方组。
    button.style.order =
      item.count === "0" &&
      sourceAgentForKind(button.dataset.sourceKind) !== "all"
        ? 1
        : 0;
  });
  updateSourceRailMore();
}

// “其他来源”折叠开关状态（持久化；默认收起，常用来源只占必需的行数）。
function messageNavSourcesExpanded() {
  return localStorage.getItem("allsessions_sources_expanded") === "1";
}

function updateSourceRailMore() {
  const tree = elements.sourceRailList;
  if (!tree) return;
  let more = tree.querySelector(".source-tree__more");
  if (!more) {
    more = document.createElement("button");
    more.type = "button";
    more.className = "source-tree__more";
    more.style.order = "2";
    more.addEventListener("click", () => {
      const expanded = messageNavSourcesExpanded();
      localStorage.setItem(
        "allsessions_sources_expanded",
        expanded ? "0" : "1"
      );
      renderSourceRail();
    });
    const caret = document.createElement("span");
    caret.className = "more-caret";
    caret.setAttribute("aria-hidden", "true");
    const label = document.createElement("span");
    label.className = "more-label";
    label.dataset.i18n = "sourceRailMore";
    const count = document.createElement("strong");
    count.className = "more-count";
    more.append(caret, label, count);
    tree.append(more);
  }
  const hiddenCount = elements.sourceRailItems.filter((button) =>
    button.classList.contains("is-empty")
  ).length;
  const expanded = messageNavSourcesExpanded();
  tree.classList.toggle("expanded", expanded);
  more.hidden = hiddenCount === 0 && !expanded;
  more.setAttribute("aria-expanded", expanded ? "true" : "false");
  more.querySelector(".more-label").textContent = t("sourceRailMore");
  more.querySelector(".more-count").textContent = String(hiddenCount);
}

export function renderWorkspaceStatus(entries = activeFilterEntries()) {
  renderSourceRail();

  if (elements.statusHealthButton && elements.statusHealthText) {
    const diagnostics = state.diagnostics?.sources;
    const indexing = state.indexProgress;
    const issues = elements.statusHealthIssues;
    if (issues) issues.hidden = true;
    elements.statusHealthButton.title = indexing?.error || "";
    const progress = elements.indexProgressBar;
    if (progress) {
      progress.hidden = indexing?.phase !== "indexing";
      progress.max = Math.max(1, indexing?.total || 0);
      progress.value = indexing?.processed || 0;
      progress.setAttribute("aria-label", t("indexProgressLabel"));
    }
    if (indexing?.phase === "scanning" || indexing?.phase === "indexing") {
      elements.statusHealthButton.dataset.state = "loading";
      elements.statusHealthText.textContent =
        indexing.phase === "scanning"
          ? t("scanningSessions")
          : t("indexProgress", indexing);
    } else if (indexing?.phase === "error") {
      elements.statusHealthButton.dataset.state = "warning";
      elements.statusHealthText.textContent = t("indexProgressError");
    } else if (indexing?.phase === "unavailable") {
      elements.statusHealthButton.dataset.state = "unavailable";
      elements.statusHealthText.textContent = t("indexProgressUnavailable");
    } else if (!diagnostics) {
      elements.statusHealthButton.dataset.state = "unavailable";
      elements.statusHealthText.textContent = t("scanHealthUnavailable");
    } else {
      const indexedSessions = SOURCE_RAIL_AGENTS.reduce(
        (total, { kinds }) => total + sourceDiagnosticCount(kinds),
        0
      );
      const errorCount = Object.values(diagnostics).reduce(
        (total, diagnostic) => total + Number(diagnostic?.error_count || 0),
        0
      );
      elements.statusHealthButton.dataset.state = errorCount
        ? "partial"
        : "ready";
      elements.statusHealthText.textContent = t("scanHealthReady", {
        sessions: indexedSessions,
      });
      if (issues && errorCount > 0) {
        issues.hidden = false;
        issues.dataset.kind = "error";
        issues.textContent = t("scanHealthWarning", { errors: errorCount });
        elements.statusHealthButton.title = t("scanHealthViewIssues");
      }
    }
  }

  // 文件监听状态：活跃时低调标记「监听中」，失败时警示并引导进设置；
  // 静默失败比看不到新会话更难排查，这里让它可见。
  if (elements.statusWatch) {
    const watcher = state.watcherStatus;
    const failed = Boolean(watcher?.last_error);
    const live = watcher?.active === true && !failed;
    elements.statusWatch.hidden = !(live || failed);
    elements.statusWatch.dataset.state = failed ? "warning" : "live";
    if (elements.statusWatchText) {
      elements.statusWatchText.textContent = t(
        failed ? "statusWatchError" : "statusWatchLive"
      );
    }
    elements.statusWatch.title = watcher?.last_error || t("statusWatchHint");
  }

  if (elements.statusFilterText) {
    const count = entries.filter(
      (entry) =>
        state.activeView !== "stats" || !entry.type.startsWith("search")
    ).length;
    elements.statusFilterText.textContent = count
      ? count === 1
        ? t("statusFilterCountOne", { n: count })
        : t("statusFilterCount", { n: count })
      : t("statusFilterNone");
    if (elements.statusFilterClear) {
      elements.statusFilterClear.hidden = count === 0;
    }
  }
  if (elements.statusLanguage) {
    elements.statusLanguage.textContent = t(
      getLang() === "zh" ? "statusLanguageChinese" : "statusLanguageEnglish"
    );
  }
}
export function syncShortcutHints() {
  const platform =
    navigator.userAgentData?.platform || navigator.platform || "";
  const isMac = /^(mac|iphone|ipad|ipod)/i.test(platform);
  document.querySelectorAll("[data-platform-shortcut]").forEach((element) => {
    element.textContent = `${isMac ? "⌘" : "Ctrl"} ${element.dataset.platformShortcut}`;
  });
  if (elements.searchShortcut) {
    elements.searchShortcut.textContent = isMac ? "⌘ K" : "Ctrl K";
  }
  if (elements.settingsToggle) {
    const hint = isMac ? "⌘," : "Ctrl+,";
    elements.settingsToggle.title = `${t("settings")} (${hint})`;
  }
}

export function syncSchemeToggle() {
  const { scheme } = getThemeState();
  const keys = {
    light: "schemeLight",
    dark: "schemeDark",
    system: "schemeSystem",
  };
  elements.schemeOptions.forEach((button) => {
    const mode = button.dataset.schemeOption;
    button.setAttribute("aria-pressed", String(mode === scheme));
    button.setAttribute("aria-label", t(keys[mode]));
    button.title = t(keys[mode]);
  });
}
