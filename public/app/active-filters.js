import { t } from "../i18n.js";
import { cwdParts } from "../session-format.js";
import { sourceKindLabel, state } from "./shared.js";

export function activeFilterEntries() {
  const entries = [];
  for (const [type, label] of [
    ["searchRole", "searchRoleFilter"],
    ["searchTool", "searchToolPlaceholder"],
    ["searchFrom", "searchFromDate"],
    ["searchTo", "searchToDate"],
    ["searchRegex", "searchRegexToggle"],
  ]) {
    if (!state[type]) continue;
    const roles = {
      user: "searchRoleUser",
      assistant: "searchRoleAssistant",
      tool: "searchRoleTool",
    };
    entries.push({
      type,
      label: t(label),
      value:
        type === "searchRegex"
          ? t("filterEnabled")
          : type === "searchRole"
            ? roles[state[type]]
              ? t(roles[state[type]])
              : state[type]
            : state[type],
    });
  }
  if (state.filters.activity_from || state.filters.activity_to) {
    entries.push({
      type: "activityRange",
      label: t("statsRange"),
      value: `${state.filters.activity_from || t("statsRangeAnyStart")} — ${state.filters.activity_to || t("statsRangeAnyEnd")}`,
    });
  }
  for (const [type, label] of [
    ["searchExactTool", "statsToolRanking"],
    ["searchCommand", "statsCommandRanking"],
  ]) {
    if (state[type])
      entries.push({ type, label: t(label), value: state[type] });
  }
  if (state.searchQuery) {
    entries.push({
      type: "search",
      label: t("filterSearch"),
      value: state.searchQuery,
    });
  }
  if (state.filters.source_kind) {
    entries.push({
      type: "source_kind",
      label: t("sourceKind"),
      value: sourceKindLabel(state.filters.source_kind),
    });
  }
  if (state.filters.provider) {
    entries.push({
      type: "provider",
      label: t("provider"),
      value: state.filters.provider,
    });
  }
  if (state.filters.date) {
    entries.push({ type: "date", label: t("date"), value: state.filters.date });
  }
  if (state.filters.cwd) {
    const { main } = cwdParts(state.filters.cwd);
    entries.push({
      type: "cwd",
      label: t("cwd"),
      value: main,
      title: state.filters.cwd,
    });
  }
  if (state.filters.tag) {
    entries.push({
      type: "tag",
      label: t("workspaceTagFilter"),
      value: state.filters.tag,
    });
  }
  if (state.showArchived) {
    entries.push({
      type: "showArchived",
      label: t("showArchived"),
      value: t("filterEnabled"),
    });
  }
  if (state.showCodexArchived) {
    entries.push({
      type: "showCodexArchived",
      label: t("showCodexArchived"),
      value: t("filterEnabled"),
    });
  }
  if (state.showHidden) {
    entries.push({
      type: "showHidden",
      label: t("showHidden"),
      value: t("filterEnabled"),
    });
  }
  if (state.showRemoved) {
    entries.push({
      type: "showRemoved",
      label: t("showRemoved"),
      value: t("filterEnabled"),
    });
  }
  if (state.favoriteOnly) {
    entries.push({
      type: "favorite",
      label: t("favoriteOnly"),
      value: t("filterEnabled"),
    });
  }
  return entries;
}
