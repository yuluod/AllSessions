import { open } from "@tauri-apps/plugin-dialog";
import { createLatestRequestGate } from "./async-coordinator.js";
import { getLang, t } from "./i18n.js";
import { agentPresentation } from "./source-descriptors.js";
import { sourceAgentForKind } from "./source-rail.js";

const RANGE_KEY = "allsessions_mcp_range";

// 检测到至少一个 Agent 时只保留检测到的；全部未检测到说明探测数据
// 不可用（如首次扫描未完成），退回全量可选，避免整页被禁用。
export function selectableClients(clients, projectConfigurations) {
  if (!clients?.some(({ detected }) => detected === true)) return clients ?? [];
  return clients.filter(
    ({ agent, detected }) =>
      detected !== false || projectConfigurations?.get(agent)?.enabled === true
  );
}

export function createMcpView(root, request) {
  const byId = (name) => root.querySelector(`#mcp-${name}`);
  const select = byId("agent-select");
  const agentGrid = byId("agent-grid");
  const selectedAgent = byId("selected-agent");
  const selectedAgentName = byId("selected-agent-name");
  const scopeSegmented = byId("scope-segmented");
  const config = byId("config");
  const toggle = byId("toggle");
  const rangeSelect = byId("range");
  const rangeSegmented = byId("range-segmented");
  const from = byId("from");
  const to = byId("to");
  const batchAdd = byId("batch-add");
  const batchRemove = byId("batch-remove");
  const pickConfig = byId("pick-config-directory");
  const copyUrl = byId("copy-url");
  const copySnippet = byId("copy-snippet");
  const retry = byId("retry");
  let configProject = "";
  let scope = "user";
  let configurations = new Map();
  let service = null;
  let working = "";
  let readingConfig = false;
  const configReadGate = createLatestRequestGate();
  const feedback = { service: null, agent: null, batch: null };
  const selectedClient = () =>
    service?.clients.find((client) => client.agent === select.value);
  const targetFor = (client) =>
    client?.targets.find((target) => target.scope === scope);
  const selectedTarget = () =>
    configurations.get(select.value)?.alternate ||
    targetFor(selectedClient()) ||
    selectedClient()?.targets.find((target) => target.scope === "manual");
  const selectedRange = () =>
    rangeSelect.value === "custom"
      ? { kind: "custom", from: from.value, to: to.value }
      : { kind: "recent", days: Number(rangeSelect.value) };

  const availableClients = () =>
    selectableClients(
      service?.clients,
      scope === "project" ? configurations : undefined
    );
  const automaticSelection = (clients = availableClients()) =>
    clients.filter((client) => targetFor(client)?.file);
  let savedRange = Object.fromEntries(
    new URLSearchParams(localStorage.getItem(RANGE_KEY) || "")
  );

  function showRange(range) {
    rangeSelect.value = range.kind === "custom" ? "custom" : String(range.days);
    from.value = range.from || "";
    to.value = range.to || "";
  }

  function rangeError() {
    if (rangeSelect.value !== "custom") return "";
    if (!from.value || !to.value) return "mcpRangeRequired";
    if (from.value > to.value) return "mcpRangeOrder";
    return "";
  }

  function render() {
    const available = availableClients();
    const selectableAgents = new Set(available.map(({ agent }) => agent));
    // 读取项目配置期间保留当前选择，状态返回后再判断该 Agent 是否仍可操作。
    if (service && !readingConfig && !selectableAgents.has(select.value)) {
      showAgent(available[0]?.agent ?? "");
    }
    const target = selectedTarget();
    const running = Boolean(service?.range);
    const status = byId("status");
    status.textContent = t(
      working === "load"
        ? "mcpLoading"
        : !service
          ? "mcpUnavailable"
          : running
            ? "mcpRunning"
            : "mcpStopped"
    );
    status.dataset.running = String(running);
    byId("url").textContent = service?.url || "—";
    rangeSelect.disabled = !service || running || Boolean(working);
    if (rangeSegmented) {
      for (const button of rangeSegmented.querySelectorAll(
        "[data-range-value]"
      )) {
        const active = button.dataset.rangeValue === rangeSelect.value;
        button.classList.toggle("active", active);
        button.setAttribute("aria-checked", String(active));
        button.disabled = rangeSelect.disabled;
      }
    }
    from.disabled = to.disabled = rangeSelect.disabled;
    byId("custom-range").hidden = rangeSelect.value !== "custom";
    toggle.disabled = !service || Boolean(working);
    toggle.textContent = t(
      working === "toggle"
        ? running
          ? "mcpStopping"
          : "mcpStarting"
        : running
          ? "mcpStop"
          : "mcpStart"
    );
    toggle.classList.toggle("button--primary", !running);
    copyUrl.disabled = !service || Boolean(working);
    retry.hidden = Boolean(service) || working === "load";
    select.disabled = !service || Boolean(working);
    const scopedProject = scope === "project";
    const hasDirectory = !scopedProject || Boolean(configProject);
    const automaticClients = automaticSelection(available);
    const groups = new Map();
    for (const client of automaticClients) {
      const { group, file: defaultFile } = targetFor(client);
      const file =
        configurations.get(client.agent)?.alternate?.file ?? defaultFile;
      if (!group) continue;
      const key = JSON.stringify([file, group]);
      if (!groups.has(key)) groups.set(key, { file, agents: [] });
      groups.get(key).agents.push(client.agent);
    }
    const sharedHints = new Map();
    const sharedMessages = [];
    for (const { file, agents } of groups.values()) {
      if (agents.length < 2) continue;
      const labels = agents.map((agent) => agentPresentation(agent).label);
      const message = t("mcpSharedConfig", {
        file,
        agents: new Intl.ListFormat(getLang()).format(labels),
      });
      sharedMessages.push(message);
      for (const agent of agents) sharedHints.set(agent, message);
    }
    const sharedNotice = byId("shared-notice");
    sharedNotice.hidden = !sharedMessages.length;
    sharedNotice.textContent = sharedMessages.join("\n");
    const batchCount = automaticClients.length;
    const checkedCount = automaticClients.filter(
      ({ agent }) => configurations.get(agent)?.enabled === true
    ).length;
    if (agentGrid) {
      for (const row of agentGrid.children) {
        const agent = row.dataset.agent;
        const button = row.querySelector("button");
        const checkbox = row.querySelector("input");
        const manual = row.querySelector(".mcp-agent-manual");
        const client = service.clients.find((item) => item.agent === agent);
        const rowTarget = targetFor(client);
        const automatic = Boolean(rowTarget?.file);
        const result = configurations.get(agent);
        const known = typeof result?.enabled === "boolean";
        const active = agent === select.value;
        const selectable = selectableAgents.has(agent);
        button.classList.toggle("active", active);
        if (active) button.setAttribute("aria-current", "true");
        else button.removeAttribute("aria-current");
        button.disabled = select.disabled || !selectable;
        button.title = selectable
          ? agentPresentation(agent).label
          : t("mcpNotDetected");
        row.classList.toggle("is-undetected", !selectable);
        checkbox.parentElement.hidden = !automatic || !selectable;
        checkbox.disabled = select.disabled || !known;
        checkbox.checked = result?.enabled === true;
        checkbox.indeterminate = hasDirectory && !known;
        checkbox.setAttribute(
          "aria-label",
          t("mcpConfigureAgent", { name: agentPresentation(agent).label })
        );
        if (sharedHints.has(agent))
          checkbox.setAttribute("aria-describedby", sharedNotice.id);
        else checkbox.removeAttribute("aria-describedby");
        checkbox.parentElement.title =
          result?.error ||
          (readingConfig ? t("mcpLoading") : sharedHints.get(agent) || "");
        manual.hidden =
          !selectable ||
          automatic ||
          !(
            rowTarget ||
            client.targets.some((target) => target.scope === "manual")
          );
        manual.textContent = t("mcpManual");
      }
    }
    if (selectedAgent && selectedAgentName) {
      if (select.value) {
        selectedAgent.hidden = false;
        selectedAgent.dataset.sourceAgent = sourceAgentForKind(select.value);
        selectedAgentName.textContent = agentPresentation(select.value).label;
      } else {
        selectedAgent.hidden = true;
        delete selectedAgent.dataset.sourceAgent;
        selectedAgentName.textContent = "";
      }
    }
    byId("scope-field").hidden = !service;
    if (scopeSegmented) {
      for (const button of scopeSegmented.querySelectorAll(
        "[data-scope-value]"
      )) {
        const active = scope === button.dataset.scopeValue;
        button.classList.toggle("active", active);
        button.setAttribute("aria-checked", String(active));
        button.disabled = select.disabled;
      }
    }
    byId("config-directory-field").hidden = !scopedProject;
    byId("config-directory").textContent = configProject || t("mcpNoProject");
    pickConfig.disabled = Boolean(working);
    byId("batch-bar").hidden = !batchCount;
    byId("batch-count").textContent = t(
      working === "batch-config"
        ? "mcpBatchWorking"
        : readingConfig
          ? "mcpLoading"
          : hasDirectory
            ? "mcpBatchCount"
            : "mcpChooseConfigDirectory",
      { checked: checkedCount, count: batchCount }
    );
    batchAdd.disabled = batchRemove.disabled =
      !batchCount || Boolean(working) || readingConfig || !hasDirectory;
    const hint = byId("agent-hint");
    const targetLocation = target?.file
      ? t(scopedProject ? "mcpProjectTarget" : "mcpUserTarget", {
          file: target.file,
        })
      : "";
    const targetHint = target?.hint ? t(target.hint) : "";
    hint.textContent =
      [targetLocation, targetHint].filter(Boolean).join(" · ") ||
      (select.value ? t("mcpScopeUnavailable") : "");
    hint.hidden = !hint.textContent;
    config.hidden = !target?.snippet;
    const addressOnly = target?.hint === "mcpVsCodeUser";
    byId("config-summary").textContent = t(
      addressOnly
        ? "mcpAddress"
        : target?.hint === "mcpRunCommand"
          ? "mcpCommand"
          : "mcpConfig"
    );
    byId("snippet").textContent = target?.snippet || "";
    copySnippet.textContent = t(
      addressOnly ? "mcpCopyAddress" : "mcpCopyConfig"
    );
    copySnippet.disabled = Boolean(working);
    const configError = configurations.get(select.value)?.error;
    for (const [section, value] of Object.entries({
      ...feedback,
      agent: feedback.agent || (configError && errorFeedback(configError)),
    })) {
      const message = byId(`${section}-feedback`);
      message.hidden = !value;
      message.textContent = value ? t(value.key, value.vars) : "";
      message.dataset.error = String(Boolean(value?.error));
    }
  }

  const errorFeedback = (error) => ({
    key: "mcpError",
    error: true,
    vars: { message: error?.message || String(error) },
  });

  async function perform(action, scope, operation) {
    if (working) return;
    working = action;
    feedback[scope] = null;
    render();
    try {
      await operation();
    } catch (error) {
      feedback[scope] = errorFeedback(error);
      if (action === "write-config") config.open = true;
    } finally {
      working = "";
      render();
    }
  }

  const post = (action, body, signal) =>
    request(`/api/mcp/${action}`, { method: "POST", body, signal });

  const scopeRequest = () => ({
    scope,
    ...(scope === "project" ? { project: configProject } : {}),
  });

  function configureBatch(enabled) {
    return perform("batch-config", "batch", async () => {
      const { results } = await post("config/batch", {
        ...scopeRequest(),
        enabled,
        // 后端按这份清单执行，保证实际写入范围与界面计数一致。
        agents: automaticSelection().map(({ agent }) => agent),
      });
      configurations = new Map(results.map((row) => [row.agent, row]));
      feedback.agent = null;
      const count = results.filter(({ changed }) => changed).length;
      const failures = results.filter(({ error }) => error);
      feedback.batch = failures.length
        ? {
            key: "mcpBatchPartial",
            error: true,
            vars: {
              count,
              errors: failures
                .map(
                  ({ agent, error }) =>
                    `${agentPresentation(agent).label} · ${error}`
                )
                .join("\n"),
            },
          }
        : {
            key: count ? "mcpBatchUpdated" : "mcpBatchUnchanged",
            vars: { count },
          };
    });
  }

  async function refreshConfigurations() {
    configurations = new Map();
    if (scope === "project" && !configProject) {
      configReadGate.cancel();
      readingConfig = false;
      render();
      return;
    }
    const read = configReadGate.begin();
    readingConfig = true;
    render();
    try {
      const { results } = await post(
        "config/batch",
        scopeRequest(),
        read.signal
      );
      if (read.isCurrent())
        configurations = new Map(results.map((row) => [row.agent, row]));
    } catch (error) {
      if (read.isCurrent()) feedback.batch = errorFeedback(error);
    } finally {
      if (read.isCurrent()) {
        readingConfig = false;
        render();
      }
    }
  }

  function showAgent(agent) {
    select.value = agent;
    feedback.agent = null;
    config.open = true;
  }

  function renderAgentGrid(clients) {
    if (!agentGrid) return;
    agentGrid.replaceChildren(
      ...clients.map(({ agent }) => {
        const row = document.createElement("div");
        row.className = "mcp-agent-row";
        row.dataset.agent = agent;
        const button = document.createElement("button");
        button.type = "button";
        button.className = "mcp-agent-chip";
        button.dataset.sourceAgent = sourceAgentForKind(agent);
        const dot = document.createElement("span");
        dot.className = "source-tree__dot";
        dot.setAttribute("aria-hidden", "true");
        const label = document.createElement("span");
        label.className = "mcp-agent-chip-label";
        label.textContent = agentPresentation(agent).label;
        button.title = label.textContent;
        button.append(dot, label);
        const control = document.createElement("label");
        control.className = "mcp-agent-check";
        const checkbox = document.createElement("input");
        checkbox.type = "checkbox";
        checkbox.disabled = true;
        control.append(checkbox);
        const manual = document.createElement("span");
        manual.className = "mcp-agent-manual";
        row.append(button, control, manual);
        return row;
      })
    );
  }

  async function load() {
    if (working) return;
    let loaded = false;
    await perform("load", "service", async () => {
      const previous = select.value;
      const restoreRange = !service || service.range;
      service = await request("/api/mcp");
      if (service.range || restoreRange) {
        showRange(
          service.range ||
            (savedRange.kind ? savedRange : service.default_range)
        );
      }
      select.replaceChildren(
        ...service.clients.map(
          ({ agent }) => new Option(agentPresentation(agent).label, agent)
        )
      );
      renderAgentGrid(service.clients);
      // 重建选项后先恢复原选择，再由 render 回落到可操作项。
      showAgent(previous);
      feedback.batch = null;
      loaded = true;
    });
    if (loaded) await refreshConfigurations();
  }

  const copy = (content, scope) =>
    perform("copy", scope, async () => {
      await navigator.clipboard.writeText(content);
      feedback[scope] = { key: "mcpCopied" };
    });
  retry.addEventListener("click", load);
  for (const field of [rangeSelect, from, to]) {
    field.addEventListener("change", () => {
      feedback.service = null;
      render();
    });
  }
  if (rangeSegmented) {
    rangeSegmented.addEventListener("click", (event) => {
      const button = event.target.closest("[data-range-value]");
      if (!button || button.disabled) return;
      if (rangeSelect.value === button.dataset.rangeValue) return;
      rangeSelect.value = button.dataset.rangeValue;
      feedback.service = null;
      render();
    });
  }
  if (agentGrid) {
    agentGrid.addEventListener("click", (event) => {
      const button = event.target.closest(".mcp-agent-chip");
      if (!button || button.disabled) return;
      showAgent(button.closest("[data-agent]").dataset.agent);
      render();
    });
    agentGrid.addEventListener("change", (event) => {
      const checkbox = event.target;
      if (checkbox.type !== "checkbox" || checkbox.disabled || working) return;
      const agent = checkbox.closest("[data-agent]").dataset.agent;
      const enabled = checkbox.checked;
      showAgent(agent);
      feedback.batch = null;
      return perform("write-config", "agent", async () => {
        const result = await post("config", {
          ...scopeRequest(),
          agent,
          enabled,
        });
        // 多个客户端可能共用一个配置文件，需要同步重新读取。
        await refreshConfigurations();
        if (result.changed) feedback.agent = { key: "mcpConfigUpdated" };
      });
    });
  }
  if (scopeSegmented) {
    scopeSegmented.addEventListener("click", (event) => {
      const button = event.target.closest("[data-scope-value]");
      if (!button || button.disabled) return;
      if (scope === button.dataset.scopeValue) return;
      scope = button.dataset.scopeValue;
      showAgent(select.value);
      feedback.batch = null;
      return refreshConfigurations();
    });
  }
  pickConfig.addEventListener("click", async () => {
    let directory;
    await perform("pick-config", "agent", async () => {
      directory = await open({
        directory: true,
        title: t("mcpChooseConfigDirectory"),
        defaultPath: configProject || undefined,
      });
    });
    if (directory && directory !== configProject) {
      configProject = directory;
      feedback.agent = null;
      feedback.batch = null;
      await refreshConfigurations();
    }
  });
  toggle.addEventListener("click", () =>
    perform("toggle", "service", async () => {
      if (service.range) {
        service.range = (await post("stop", {})).range;
        return;
      }
      const key = rangeError();
      if (key) {
        feedback.service = { key, error: true };
        return;
      }
      service.range = (await post("start", { range: selectedRange() })).range;
      savedRange = service.range;
      localStorage.setItem(
        RANGE_KEY,
        new URLSearchParams(savedRange).toString()
      );
    })
  );
  copyUrl.addEventListener("click", () => copy(service.url, "service"));
  batchAdd.addEventListener("click", () => configureBatch(true));
  batchRemove.addEventListener("click", () => configureBatch(false));
  copySnippet.addEventListener("click", () =>
    copy(selectedTarget().snippet, "agent")
  );
  return { load, render };
}
