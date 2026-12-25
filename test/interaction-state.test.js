import assert from "node:assert/strict";
import test from "node:test";
import { readFile } from "node:fs/promises";
import vm from "node:vm";
import {
  createLatestRequestGate,
  createRefreshCoordinator,
} from "../public/async-coordinator.js";
import {
  applySessionPage,
  invalidateQuery,
  changeSessionSelection,
} from "../public/workspace-state.js";
import {
  shouldConfirmResume,
  setConfirmResume,
} from "../public/interaction-preferences.js";
import {
  HANDOFF_LIMITS,
  buildHandoffMarkdown,
  createHandoffDraft,
  handoffSelectable,
  orderedSelectionMessages,
  takeChars,
  validateSelections,
} from "../public/handoff.js";

// 隔离应用装配和真实 IPC，直接执行生产函数，验证状态变化而非源码形状。
async function loadModule(file, globals) {
  const source = (
    await readFile(new URL(`../public/${file}`, import.meta.url), "utf8")
  )
    .replace(/^import[\s\S]*?from\s+"[^"]+";\s*/gm, "")
    .replace(/^export /gm, "");
  const context = vm.createContext({
    createLatestRequestGate,
    createRefreshCoordinator,
    applySessionPage,
    invalidateQuery,
    changeSessionSelection,
    recordMetric() {},
    handoffController: null,
    ...globals,
  });
  vm.runInContext(source, context);
  return context;
}

test("加载更多后仅从分页按钮用键盘激活才选择新会话", async () => {
  for (const [detail, buttonFocused, shouldSelect] of [
    [1, true, false],
    [0, true, true],
    [0, false, false],
  ]) {
    let click;
    const button = {
      addEventListener: (_, listener) => {
        click = listener;
      },
    };
    const document = { body: {}, createElement: () => button };
    document.activeElement = buttonFocused ? button : document.body;
    const row = {
      focus: () => {
        document.activeElement = row;
      },
    };
    const state = {
      hasMore: true,
      sessions: [{ _key: "first" }],
      selectedSessionKey: "first",
    };
    const app = await loadModule("app/session-list.js", {
      document,
      state,
      CSS: { escape: (key) => key },
      t: (key) => key,
      elements: {
        sessionListPagination: { replaceChildren() {}, append() {} },
        sessionList: { querySelector: () => row },
      },
    });
    app.bindSessionListActions({
      loadMoreSessions: async () => {
        state.sessions.push({ _key: "next" });
        document.activeElement = document.body;
        return true;
      },
    });
    app.selectSession = (key) => {
      state.selectedSessionKey = key;
    };
    app.renderLoadMoreButton();
    await click({ detail });
    assert.equal(state.sessions.length, 2);
    assert.equal(state.selectedSessionKey, shouldSelect ? "next" : "first");
    assert.equal(document.activeElement === row, shouldSelect);
  }
});

function node() {
  return {
    classList: { add() {}, remove() {}, toggle() {} },
    value: "",
    textContent: "",
    querySelector: () => null,
  };
}

test("工具和 MCP 页点击来源或项目返回会话列表，统计页按来源筛选", async () => {
  const cases = [
    { view: "tools", kind: "jetbrains_air", next: "list", requests: ["query"] },
    { view: "tools", kind: "codex", next: "list", requests: ["background"] },
    { view: "tools", cwd: "/fixture", next: "list", requests: ["query"] },
    { view: "mcp", kind: "jetbrains_air", next: "list", requests: ["query"] },
    { view: "mcp", cwd: "/fixture", next: "list", requests: ["query"] },
    {
      view: "stats",
      kind: "jetbrains_air",
      next: "stats",
      requests: ["query"],
    },
    { view: "list", kind: "codex", next: "list", requests: [] },
  ];
  for (const { view, kind, cwd, next, requests } of cases) {
    const state = {
      activeView: view,
      sessionsDirty: true,
      filters: { source_kind: "codex", cwd: "" },
    };
    const seen = [];
    const globals = {
      document: {
        body: { dataset: { view } },
        querySelector: () => null,
        querySelectorAll: () => [],
      },
      window: { matchMedia: () => ({ matches: false }) },
      MOBILE_LAYOUT_QUERY: "(max-width: 760px)",
      history: { replaceState() {} },
      URLSearchParams,
      elements: {},
      state,
      renderActiveFilters() {},
      renderWorkspaceStatus() {},
      syncSessionSortControl() {},
      syncPaneLayout() {},
      refreshWorkspace(scopes) {
        assert.equal(state.activeView, next);
        assert.equal(scopes.join(","), "query,stats");
        assert.equal(state.filters.source_kind, kind || "codex");
        assert.equal(state.filters.cwd, cwd || "");
        seen.push("query");
      },
      loadSessions({ background }) {
        assert.equal(background, true);
        seen.push("background");
      },
    };
    const navigation = await loadModule("app/navigation.js", globals);
    const filters = await loadModule("app/filters.js", globals);
    filters.bindFilterActions({
      refreshWorkspace: globals.refreshWorkspace,
      loadSessions: globals.loadSessions,
      activateWorkspaceView: navigation.activateWorkspaceView,
    });
    if (cwd) await filters.setCwdFilter(cwd);
    else await filters.setSourceKindFilter(kind);
    assert.equal(state.activeView, next);
    assert.equal(globals.document.body.dataset.view, next);
    assert.deepEqual(seen, requests);
  }
});

test("统计跳转只加载一次，按会话键同步高亮、选中状态和详情", async () => {
  for (const dirty of [false, true]) {
    const state = {
      activeView: "stats",
      sessionsDirty: dirty,
      selectedSessionKeys: new Set(),
      sessions: [{ _key: "a" }, { _key: "b" }],
    };
    const rows = state.sessions.map(({ _key }) => {
      const row = {
        dataset: { sessionKey: _key },
        active: _key === "a",
        classList: {
          toggle(name, active) {
            row[name] = active;
          },
        },
        setAttribute(name, value) {
          this[name] = value;
        },
        closest: () => null,
      };
      return row;
    });
    const calls = [];
    const globals = {
      state,
      document: {
        body: { dataset: {} },
        querySelector: () => null,
        querySelectorAll: () => [],
      },
      window: { matchMedia: () => ({ matches: false }) },
      MOBILE_LAYOUT_QUERY: "",
      CSS: { escape: (key) => key },
      elements: {
        sessionList: {
          querySelectorAll: () => rows,
          querySelector: () =>
            rows.find(
              (row) => row.dataset.sessionKey === state.selectedSessionKey
            ),
        },
      },
      detailRequestGate: { cancel() {} },
      clearTimeout,
      syncFilterControls() {},
      syncSessionSortControl() {},
      syncPaneLayout() {},
      syncUrl() {},
      renderActiveFilters() {},
      loadSessions(options) {
        calls.push(options?.background ? "background" : "list");
        state.sessionsDirty = false;
        return true;
      },
    };
    const list = await loadModule("app/session-list.js", globals);
    list.bindSessionListActions({
      loadSessionDetail: (key) => calls.push(key),
    });
    const nav = await loadModule("app/navigation.js", {
      ...globals,
      selectSession: list.selectSession,
    });
    await nav.openReviewSession("b");
    assert.deepEqual(calls, ["list", "b"]);
    assert.deepEqual(
      rows.map((row) => row.active),
      [false, true]
    );
    assert.equal(rows[1]["aria-selected"], "true");
    assert.equal(rows[1].tabIndex, 0);
    calls.length = 0;
    state.activeView = "stats";
    state.sessionsDirty = dirty;
    await nav.openActivitySearch("tool", "shell");
    assert.deepEqual(calls, ["list"]);
    assert.equal(state.searchExactTool, "shell");
  }
});

test("MCP 列表显示每个 Agent 的实际状态，并同步单项和批量操作", async () => {
  const fields = new Map();
  const element = (tag) => ({
    ...node(),
    dataset: {},
    children: [],
    addEventListener(event, handler) {
      this[event] = handler;
    },
    append(...children) {
      for (const child of children) child.parentElement = this;
      this.children.push(...children);
    },
    replaceChildren(...children) {
      this.children = [];
      this.append(...children);
      this.value = children[0]?.value || "";
    },
    querySelector(selector) {
      return (
        [this, ...this.children].find(
          (child) =>
            child.tag === selector || `.${child.className}` === selector
        ) ||
        this.children
          .map((child) => child.querySelector(selector))
          .find(Boolean)
      );
    },
    querySelectorAll(selector) {
      return this.children.filter((child) => child.closest(selector) === child);
    },
    closest(selector) {
      if (selector === "[data-agent]" && this.dataset.agent) return this;
      if (selector === "[data-scope-value]" && this.dataset.scopeValue)
        return this;
      if (selector === `.${this.className}`) return this;
      return this.parentElement?.closest(selector);
    },
    tag,
    setAttribute(name, value) {
      this[name] = value;
    },
    removeAttribute(name) {
      delete this[name];
    },
  });
  const field = (id) => {
    if (!fields.has(id)) fields.set(id, { ...element(), id: `mcp-${id}` });
    return fields.get(id);
  };
  const scopeButtons = ["user", "project"].map((scope) => {
    const button = element("button");
    button.dataset.scopeValue = scope;
    field("scope-segmented").append(button);
    return button;
  });
  let selectedProject = "/fixture/first";
  const app = await loadModule("mcp-view.js", {
    document: { createElement: element },
    localStorage: { getItem: () => null },
    URLSearchParams,
    Option: function (textContent, value) {
      return { textContent, value };
    },
    t: (key, vars) => (key === "mcpSharedConfig" ? vars.agents : key),
    getLang: () => "zh",
    open: () => selectedProject,
    agentPresentation: (agent) => ({ label: agent }),
    sourceAgentForKind: (agent) => agent,
  });
  const agents = ["codex", "gemini", "cursor", "zcode"];
  const clients = agents.map((agent) => ({
    agent,
    targets: [
      { scope: "user", file: `/fixture/${agent}.json`, group: "mcpServers" },
      {
        scope: "project",
        file: agent === "zcode" ? ".zcode/config.json" : ".mcp.json",
        group:
          { gemini: "servers", zcode: "mcp.servers" }[agent] || "mcpServers",
        snippet: agent === "zcode" ? "ZCode native" : "",
      },
    ],
  }));
  clients.push({ agent: "grok", targets: [{ scope: "manual" }] });
  const enabledAgents = new Set(["cursor"]);
  const enabledProjects = new Set();
  const writes = [];
  const view = app.createMcpView(
    {
      querySelector(selector) {
        const id = selector.slice(5);
        if (id === "range-segmented") return null;
        return field(id);
      },
    },
    async (url, options) => {
      if (url === "/api/mcp")
        return { clients, default_range: { kind: "recent", days: 7 } };
      const { scope, project, agent, enabled } = options.body;
      if (typeof enabled === "boolean")
        writes.push({ agent, enabled, project });
      if (url === "/api/mcp/config") {
        if (scope === "project") {
          enabledProjects[enabled ? "add" : "delete"](project);
        } else {
          enabledAgents[enabled ? "add" : "delete"](agent);
        }
        return { changed: true, enabled };
      }
      assert.equal(url, "/api/mcp/config/batch");
      return {
        results: agents.map((agent) => {
          if (agent === "gemini") return { agent, error: "配置文件冲突" };
          if (scope === "project" && agent === "zcode")
            return {
              agent,
              enabled: false,
              ...(project === "/fixture/first"
                ? {
                    alternate: {
                      file: ".agents/mcp.json",
                      snippet: "ZCode compatible",
                    },
                  }
                : {}),
            };
          if (scope === "project")
            return { agent, enabled: enabledProjects.has(project) };
          if (typeof enabled === "boolean")
            enabledAgents[enabled ? "add" : "delete"](agent);
          return { agent, enabled: enabledAgents.has(agent), changed: false };
        }),
      };
    }
  );
  await view.load();
  const grid = field("agent-grid");
  const [codex, gemini, cursor, zcode, grok] = grid.children.map((row) =>
    row.querySelector("input")
  );
  assert.equal(codex.checked, false);
  assert.equal(cursor.checked, true);
  assert.equal(field("shared-notice").hidden, true);
  assert.equal(gemini.indeterminate, true);
  assert.equal(grok.parentElement.hidden, true);
  grid.click({ target: grid.children[4].querySelector("button") });
  assert.equal(field("selected-agent-name").textContent, "grok");
  await field("batch-add").click();
  assert.equal(codex.checked, true);
  assert.equal(cursor.checked, true);
  assert.equal(gemini.checked, false);
  codex.checked = false;
  await grid.change({ target: codex });
  assert.equal(codex.checked, false);
  assert.equal(cursor.checked, true);
  await field("batch-remove").click();
  assert.equal(cursor.checked, false);
  await field("scope-segmented").click({ target: scopeButtons[1] });
  assert.equal(codex.disabled, true);
  assert.equal(field("shared-notice").textContent, "codex和cursor");
  assert.equal(codex["aria-describedby"], "mcp-shared-notice");
  assert.equal(gemini["aria-describedby"], undefined);
  assert.equal(zcode["aria-describedby"], undefined);
  await field("pick-config-directory").click();
  const showZCode = () =>
    grid.click({ target: grid.children[3].querySelector("button") });
  showZCode();
  assert.equal(field("snippet").textContent, "ZCode compatible");
  codex.checked = true;
  await grid.change({ target: codex });
  assert.equal(cursor.checked, true);
  assert.equal(zcode.checked, false);
  selectedProject = "/fixture/second";
  await field("pick-config-directory").click();
  assert.equal(codex.checked, false);
  assert.equal(cursor.checked, false);
  showZCode();
  assert.equal(field("snippet").textContent, "ZCode native");
  selectedProject = "/fixture/first";
  await field("pick-config-directory").click();
  assert.equal(cursor.checked, true);
  cursor.checked = false;
  await grid.change({ target: cursor });
  assert.equal(codex.checked, false);
  await field("scope-segmented").click({ target: scopeButtons[0] });
  assert.equal(field("shared-notice").hidden, true);
  assert.equal(codex["aria-describedby"], undefined);
  assert.deepEqual(writes, [
    { agent: undefined, enabled: true, project: undefined },
    { agent: "codex", enabled: false, project: undefined },
    { agent: undefined, enabled: false, project: undefined },
    { agent: "codex", enabled: true, project: "/fixture/first" },
    { agent: "cursor", enabled: false, project: "/fixture/first" },
  ]);
});

test("后台刷新隐藏视图只标记失效，前台查询立即取消旧请求", async () => {
  const state = {
    activeView: "tools",
    statsDirty: false,
    sessionsDirty: false,
  };
  let cancelled = 0;
  const gate = { cancel: () => cancelled++ };
  const app = await loadModule("app/data.js", {
    state,
    sessionRequestGate: gate,
    detailRequestGate: gate,
    statsRequestGate: gate,
    statsSessionsRequestGate: gate,
    createIndexProgressPoller: () => ({}),
    document: { addEventListener() {} },
    fetchJson: () => assert.fail("隐藏列表和统计不应请求数据"),
  });
  await app.refreshWorkspace(["sessions", "stats"]);
  assert.equal(state.sessionsDirty, true);
  assert.equal(state.statsDirty, true);
  // 3 次 = 隐藏视图标脏时取消在途列表请求 + loadStats 早退取消两个统计门闩。
  assert.equal(cancelled, 3);
});

test("用户主动查询直接路径同样取消在途统计请求", async () => {
  // 搜索、清筛选等直接 loadSessions 的路径若不取消在途 stats 请求，
  // 旧响应完成后会写回旧数据并清掉 statsDirty，统计页长期展示过期结果。
  const globals = dataEnvironment();
  let statsCancelled = 0;
  const gate = createLatestRequestGate();
  globals.statsRequestGate = {
    begin: gate.begin.bind(gate),
    cancel: () => {
      statsCancelled++;
      gate.cancel();
    },
  };
  globals.fetchJson = async () => ({
    sessions: [{ _key: "one" }],
    has_more: false,
    next_cursor: null,
  });
  const app = await loadModule("app/data.js", globals);
  await app.loadSessions();
  assert.equal(statsCancelled, 1);
  assert.equal(globals.state.statsDirty, true);
});

test("终端恢复显示禁用原因，切换会话后清除旧提示", async () => {
  const attributes = {};
  const button = {
    setAttribute: (key, value) => (attributes[key] = value),
    removeAttribute: (key) => delete attributes[key],
  };
  const app = await loadModule("app/detail-view.js", {
    elements: { resumeSessionBtn: button },
    sessionWorkspace: () => ({}),
    resumeCommandForSession: (summary) => summary.resume_supported,
    t: (key) => key,
  });
  const reason = "该库不在 Hermes 默认数据目录";
  app.syncSessionWorkspaceControls({
    resume_supported: false,
    resume_unsupported_reason: reason,
  });
  assert.equal(button.disabled, true);
  assert.equal(button.title, reason);
  assert.equal(attributes["aria-description"], reason);
  app.syncSessionWorkspaceControls({ resume_supported: true });
  assert.equal(button.disabled, false);
  assert.equal(button.title, "resumeSessionTitle");
  assert.equal(attributes["aria-description"], undefined);
});

test("原始事件页在首次切换到该页时才创建节点", async () => {
  let appended = 0;
  const raw = { append: () => appended++, innerHTML: "" };
  const state = { activeTab: "conversation" };
  const viewNode = { classList: { toggle() {} }, setAttribute() {} };
  const app = await loadModule("app/detail-view.js", {
    state,
    elements: {
      rawEvents: raw,
      tabButtons: [],
      conversationTab: viewNode,
      rawTab: viewNode,
    },
    document: { createElement: () => ({}) },
    t: (key) => key,
  });
  app.renderRawEvents([]);
  assert.equal(appended, 0);
  state.activeTab = "raw";
  app.updateTabs();
  assert.equal(appended, 1);
  app.updateTabs();
  assert.equal(appended, 1);
});

test("控制器通过入口注入跨视图行为，不在内部重新装配导航和刷新", async () => {
  const captures = {};
  const factory = (name) => (options) => {
    captures[name] = options;
    return {};
  };
  const context = await loadModule("app/controllers.js", {
    createConversationView: factory("conversation"),
    createSettingsController: factory("settings"),
    createUpdateController: factory("update"),
    createMaintenanceController: factory("maintenance"),
    createHandoffController: () => ({ bind() {} }),
    handoffSelectable: () => false,
    elements: {},
    state: {},
    isMessageRemoved() {},
    fetchJson() {},
    showError() {},
    sessionWorkspace() {},
    displaySourceLabel: (v) => v,
    announce() {},
  });
  const callbacks = {
    onSelectSession() {},
    onRequestDelete() {},
    onRestoreMessage() {},
    onLanguageChanged() {},
    refreshData: async () => {},
  };
  context.initializeControllers(callbacks);
  assert.equal(
    captures.conversation.onSelectSession,
    callbacks.onSelectSession
  );
  assert.equal(
    captures.conversation.onRequestDelete,
    callbacks.onRequestDelete
  );
  assert.equal(
    captures.conversation.onRestoreMessage,
    callbacks.onRestoreMessage
  );
  assert.equal(
    captures.settings.onLanguageChanged,
    callbacks.onLanguageChanged
  );
  assert.equal(captures.maintenance.refreshData, callbacks.refreshData);
});

test("信息栏在宽屏可收起并释放空间，抽屉与停靠状态独立", async () => {
  let drawerLayout = false;
  const classes = new Set();
  const attributes = {};
  const layoutClasses = new Set();
  const classList = (set) => ({
    toggle(name, enabled) {
      if (enabled) set.add(name);
      else set.delete(name);
    },
  });
  let focused = false;
  const inside = {};
  const panel = {
    classList: classList(classes),
    setAttribute: (key, value) => (attributes[key] = value),
    contains: (element) => element === inside,
  };
  const buttonAttributes = {};
  const document = { activeElement: null };
  const state = { currentDetail: {} };
  const context = await loadModule("app/detail-view.js", {
    syncPaneLayout() {},
    state,
    document,
    window: { matchMedia: () => ({ matches: drawerLayout }) },
    INSPECTOR_DRAWER_QUERY: "(max-width: 1640px)",
    elements: {
      propsContent: { closest: () => panel },
      appLayout: { classList: classList(layoutClasses) },
      sessionInspectorToggle: {
        setAttribute: (key, value) => (buttonAttributes[key] = value),
        focus: () => (focused = true),
      },
    },
  });
  const assertOpen = (open) => {
    assert.equal(classes.has("is-open"), open);
    assert.equal(attributes["aria-hidden"], String(!open));
    assert.equal(buttonAttributes["aria-expanded"], String(open));
  };
  context.syncInspectorLayout();
  assertOpen(true);
  document.activeElement = inside;
  context.setInspectorOpen(false);
  assertOpen(false);
  assert.equal(focused, true);
  assert.equal(layoutClasses.has("inspector-collapsed"), true);
  drawerLayout = true;
  context.syncInspectorLayout();
  assertOpen(false);
  context.setInspectorOpen(true);
  assertOpen(true);
  drawerLayout = false;
  context.syncInspectorLayout();
  assertOpen(false);
  context.setInspectorOpen(true);
  assertOpen(true);
  assert.equal(layoutClasses.has("inspector-collapsed"), false);
  context.closeInspectorDrawer();
  assertOpen(true);
  drawerLayout = true;
  context.syncInspectorLayout();
  assertOpen(false);
  state.currentDetail = null;
  context.setInspectorOpen(true);
  assertOpen(false);
});

function dataEnvironment() {
  const state = {
    sessions: [{ _key: "one" }],
    selectedSessionKey: "one",
    currentDetail: { summary: { _key: "one" } },
    roleFilter: "assistant",
    detailQuery: "保留搜索",
    searchQuery: "全局词",
    _initialized: true,
  };
  const scroller = { scrollTop: 120, scrollHeight: 1000, clientHeight: 300 };
  const elements = new Proxy(
    {
      conversationList: { closest: () => scroller, querySelector: () => null },
      sessionList: { querySelectorAll: () => [] },
    },
    { get: (target, key) => target[key] ?? (target[key] = node()) }
  );
  const globals = {
    state,
    elements,
    URLSearchParams,
    console: { error() {} },
    document: { querySelector: () => node(), addEventListener() {} },
    window: { matchMedia: () => ({ matches: false }) },
    requestAnimationFrame: (fn) => fn(),
    MOBILE_LAYOUT_QUERY: "",
    detailRequestGate: createLatestRequestGate(),
    sessionRequestGate: createLatestRequestGate(),
    statsRequestGate: createLatestRequestGate(),
    statsSessionsRequestGate: createLatestRequestGate(),
    nextPaint: async () => {},
    isAbortError: () => false,
    isSearchActive: () => false,
    hasSearchOptions: () => false,
    fetchJson: async () => ({
      summary: { _key: "one" },
      conversation_messages: [],
      raw_events: [],
    }),
    conversationView: { renderConversation() {} },
    createIndexProgressPoller: () => ({}),
    sessionNeedsLiveReload: () => false,
    visibleSessions: () => state.sessions,
    t: (key) => key,
  };
  for (const name of [
    "syncRoleFilterButtons",
    "setDetailLoading",
    "setDetailPane",
    "syncDetailTitle",
    "renderDetailTags",
    "syncSessionWorkspaceControls",
    "syncSessionArchiveButton",
    "syncSessionDeleteButton",
    "renderPropsPanel",
    "renderRawEvents",
    "updateTabs",
    "renderSessionList",
    "renderSessionListFooter",
    "syncFilterControls",
    "syncSessionRoot",
    "syncUrl",
    "showError",
    "showSelectSessionPlaceholder",
  ])
    globals[name] = () => {};
  globals.buildSessionsUrl = () => "/sessions";
  return globals;
}

test("同一会话实时更新保留角色、会话内搜索和阅读位置，普通切换重置筛选", async () => {
  const globals = dataEnvironment();
  const app = await loadModule("app/data.js", globals);
  assert.equal(await app.loadSessionDetail("one", { live: true }), true);
  assert.equal(globals.state.roleFilter, "assistant");
  assert.equal(globals.state.detailQuery, "保留搜索");
  assert.equal(globals.elements.conversationList.closest().scrollTop, 120);
  await app.loadSessionDetail("one");
  assert.equal(globals.state.roleFilter, "");
  assert.equal(globals.state.detailQuery, "全局词");
});

test("切换详情时只有最新请求可以收起加载提示，取消时立即收起", async () => {
  const globals = dataEnvironment();
  const requests = new Map();
  globals.fetchJson = (url) =>
    new Promise((resolve) => {
      const key = url.split("/").at(-1);
      requests.set(key, () =>
        resolve({
          summary: { _key: key },
          conversation_messages: [],
          raw_events: [],
        })
      );
    });
  let loading = false;
  globals.setDetailLoading = (value) => (loading = value);
  const app = await loadModule("app/data.js", globals);
  const select = (key) => {
    changeSessionSelection(globals.state, key, null, globals.detailRequestGate);
    return app.loadSessionDetail(key);
  };
  const first = select("two");
  assert.equal(loading, true);
  const latest = select("three");
  requests.get("two")();
  assert.equal(await first, false);
  assert.equal(loading, true);
  assert.equal(globals.state.currentDetail, null);
  requests.get("three")();
  assert.equal(await latest, true);
  assert.equal(loading, false);
  assert.equal(globals.state.currentDetail.summary._key, "three");
  const cancelled = select("four");
  assert.equal(loading, true);
  globals.detailRequestGate.cancel();
  assert.equal(loading, false);
  requests.get("four")();
  assert.equal(await cancelled, false);
});

test("未变化的会话后台刷新不重新请求详情，也不取消正在进行的详情请求", async () => {
  const globals = dataEnvironment();
  const inFlight = globals.detailRequestGate.begin();
  let requests = 0;
  globals.fetchJson = async () => {
    requests++;
    return { sessions: [{ _key: "one" }], has_more: false };
  };
  const app = await loadModule("app/data.js", globals);
  await app.loadSessions({ background: true });
  assert.equal(requests, 1);
  assert.equal(inFlight.isCurrent(), true);
  assert.equal(globals.state.roleFilter, "assistant");
});

test("查询失败保留旧结果、显示失败状态并禁止继续追加旧分页", async () => {
  const globals = dataEnvironment();
  let requests = 0;
  globals.fetchJson = async () => {
    requests++;
    throw new Error("不可用");
  };
  let statuses = 0;
  globals.renderSessionListFooter = () => statuses++;
  const app = await loadModule("app/data.js", globals);
  assert.equal(await app.loadSessions(), false);
  assert.equal(globals.state.sessions[0]._key, "one");
  assert.equal(globals.state.lastSessionError.message, "不可用");
  assert.equal(globals.state.sessionsLoading, false);
  assert.ok(statuses >= 2);
  assert.equal(await app.loadMoreSessions(), false);
  assert.equal(requests, 1);
});

test("统计视图隐藏搜索标签时，状态栏与重置按钮仍使用完整筛选条件", async () => {
  const entries = [{ type: "search" }, { type: "source_kind" }];
  let reads = 0;
  const bar = { innerHTML: "旧条件" };
  const app = await loadModule("app/filters.js", {
    state: { activeView: "stats" },
    elements: {
      activeFilterBar: bar,
      resetFilters: {
        classList: { toggle: (name, hidden) => assert.equal(hidden, false) },
      },
    },
    activeFilterEntries() {
      reads++;
      return entries;
    },
    renderWorkspaceStatus: (filters) => assert.equal(filters, entries),
  });
  app.renderActiveFilters();
  assert.equal(bar.innerHTML, "");
  assert.equal(reads, 1);
});

test("统计排行、项目回顾和相关会话使用入口提供的导航回调", async () => {
  let stats, related;
  const app = await loadModule("app/data.js", {
    state: { stats: {} },
    elements: {},
    createIndexProgressPoller: () => ({}),
    document: { addEventListener() {} },
    renderStats: (_, __, actions) => {
      stats = actions;
    },
    renderStatsSessionList: (_, __, actions) => {
      related = actions;
    },
  });
  const calls = [];
  app.bindStatsNavigation({
    onSelectSession: (key) => calls.push(key),
    onSelectRanking: (kind, value) => calls.push([kind, value]),
  });
  app.renderCurrentStats();
  stats.onSelectRanking("tool", "shell");
  stats.onSelectSession("review");
  related.onSelectSession("related");
  assert.deepEqual(calls, [["tool", "shell"], "review", "related"]);
});

test("清空关键词仍能看到所有保留的搜索条件", async () => {
  const state = {
    filters: {},
    searchRole: "tool",
    searchTool: "shell",
    searchRegex: true,
    searchFrom: "2026-11-01",
    searchTo: "2026-11-10",
    searchQuery: "",
  };
  const app = await loadModule("app/active-filters.js", {
    state,
    t: (key) => key,
  });
  assert.deepEqual(
    Array.from(app.activeFilterEntries(), (entry) => entry.type),
    ["searchRole", "searchTool", "searchFrom", "searchTo", "searchRegex"]
  );
});

test("搜索列表计数使用匹配数，失败时不继续展示旧总数", async () => {
  const state = { stats: { total: 120 }, searchTotal: 2 };
  const elements = { sessionCount: { textContent: "" } };
  const app = await loadModule("app/session-list.js", {
    state,
    elements,
    isSearchActive: () => true,
    visibleSessions: () => [{}, {}],
  });
  app.updateSessionCount();
  assert.equal(elements.sessionCount.textContent, "2");
  state.lastSessionError = new Error("失败");
  app.updateSessionCount();
  assert.equal(elements.sessionCount.textContent, "—");
});

test("多选模式下 aria-selected 表示勾选态，退出后恢复当前会话态", async () => {
  const makeItem = (key) => ({
    dataset: { sessionKey: key },
    attrs: {},
    setAttribute(name, value) {
      this.attrs[name] = value;
    },
  });
  const makeRow = (key) => {
    const item = makeItem(key);
    const checkbox = {
      attrs: {},
      setAttribute(name, value) {
        this.attrs[name] = value;
      },
    };
    return {
      item,
      checkbox,
      querySelector: (sel) =>
        sel === ".session-item"
          ? item
          : sel === ".session-select-checkbox"
            ? checkbox
            : null,
    };
  };
  const rows = [makeRow("a"), makeRow("b")];
  const sessionList = {
    attrs: { role: "listbox" },
    classList: { toggle() {} },
    getAttribute(name) {
      return this.attrs[name];
    },
    setAttribute(name, value) {
      this.attrs[name] = value;
    },
    querySelectorAll: (sel) => (sel === ".session-row" ? rows : []),
  };
  const toggle = { setAttribute() {} };
  const hiddenNode = () => ({ classList: { toggle() {} } });
  const state = {
    bulkSelectionMode: false,
    selectedSessionKeys: new Set(),
    selectedSessionKey: "a",
    sessions: [],
  };
  const elements = {
    sessionList,
    bulkToolbar: hiddenNode(),
    bulkActions: hiddenNode(),
    bulkExportBtn: { disabled: false },
    selectVisibleBtn: { disabled: false },
    bulkSelectionCount: { textContent: "" },
    bulkLimitHint: { textContent: "" },
  };
  const app = await loadModule("app/session-list.js", {
    state,
    elements,
    t: (key) => key,
    document: { querySelector: () => toggle },
    MAX_BULK_EXPORT_SESSIONS: 20,
  });

  app.updateBulkToolbar();
  assert.equal(rows[0].item.attrs["aria-selected"], "true");
  assert.equal(rows[1].item.attrs["aria-selected"], "false");
  assert.equal(sessionList.attrs["aria-multiselectable"], "false");

  state.bulkSelectionMode = true;
  state.selectedSessionKeys.add("b");
  app.updateBulkToolbar();
  // a 仍是当前会话但未勾选；b 已勾选——语义已切到勾选态。
  assert.equal(rows[0].item.attrs["aria-selected"], "false");
  assert.equal(rows[1].item.attrs["aria-selected"], "true");
  assert.equal(sessionList.attrs["aria-multiselectable"], "true");
  assert.equal(rows[0].checkbox.attrs.tabindex, "0");

  state.bulkSelectionMode = false;
  state.selectedSessionKeys.clear();
  app.updateBulkToolbar();
  assert.equal(rows[0].item.attrs["aria-selected"], "true");
  assert.equal(rows[0].checkbox.attrs.tabindex, "-1");
});

test("恢复确认偏好可重新开启，存储不可读时默认确认", () => {
  let value = null;
  globalThis.localStorage = {
    getItem: () => value,
    setItem: (_, next) => {
      value = next;
    },
  };
  try {
    assert.equal(shouldConfirmResume(), true);
    setConfirmResume(false);
    assert.equal(shouldConfirmResume(), false);
    setConfirmResume(true);
    assert.equal(shouldConfirmResume(), true);
    globalThis.localStorage.getItem = () => {
      throw new Error("不可读");
    };
    assert.equal(shouldConfirmResume(), true);
  } finally {
    delete globalThis.localStorage;
  }
});

test("详情请求期间继续滚动时，后台更新使用替换前的最新位置", async () => {
  const globals = dataEnvironment();
  globals.nextPaint = async () => {
    globals.elements.conversationList.closest().scrollTop = 240;
  };
  const app = await loadModule("app/data.js", globals);
  await app.loadSessionDetail("one", { live: true });
  assert.equal(globals.elements.conversationList.closest().scrollTop, 240);
});

test("后台更新等待下一帧期间用户滚动时，不恢复旧阅读位置", async () => {
  const globals = dataEnvironment();
  let frame;
  globals.requestAnimationFrame = (callback) => {
    frame = callback;
  };
  const app = await loadModule("app/data.js", globals);
  await app.loadSessionDetail("one", { live: true });
  assert.equal(typeof frame, "function");
  const scroller = globals.elements.conversationList.closest();
  scroller.scrollTop = 360;
  frame();
  assert.equal(scroller.scrollTop, 360);
});

test("交接复制后离开不弹确认，摘录回跳按消息键委托视图定位", async () => {
  const clicks = {};
  const stub = (name) => ({
    addEventListener(event, fn) {
      if (event === "click") clicks[name] = fn;
    },
    classList: { add() {}, remove() {}, toggle() {} },
    dataset: {},
    value: "",
    textContent: "",
    title: "",
    disabled: false,
    replaceChildren() {},
    querySelector: () => null,
    querySelectorAll: () => [],
    focus() {},
  });
  const modalLog = [];
  const elements = new Proxy(
    {
      handoffDialog: {
        open: false,
        showModal() {
          this.open = true;
        },
        close() {
          this.open = false;
        },
        contains: () => false,
        addEventListener() {},
      },
      handoffDiscardDialog: {
        open: false,
        showModal() {
          this.open = true;
          modalLog.push("discard");
        },
        close() {
          this.open = false;
        },
        addEventListener() {},
      },
    },
    { get: (target, key) => target[key] ?? (target[key] = stub(key)) }
  );
  const msgs = [
    { _message_key: "k1", role: "user", timestamp: "t", text: "第一条" },
    { _message_key: "k2", role: "assistant", timestamp: "t", text: "第二条" },
  ];
  const state = {
    currentDetail: { summary: { _key: "s" }, conversation_messages: msgs },
  };
  const jumps = [];
  const errors = [];
  const copied = [];
  const view = {
    renderConversation() {},
    syncHandoffMarks() {},
    visibleMessageKeys: () => new Set(["k1"]),
    scrollToMessageKey: (key) => {
      jumps.push(key);
      return key === "k1" ? 0 : null;
    },
  };
  const context = await loadModule("app/handoff.js", {
    t: (key) => key,
    getLang: () => "zh",
    formatTimestamp: (value) => String(value ?? ""),
    HANDOFF_LIMITS,
    buildHandoffMarkdown,
    createHandoffDraft,
    handoffSelectable,
    orderedSelectionMessages,
    takeChars,
    validateSelections,
    document: {
      activeElement: null,
      querySelector: () => ({ closest: () => null }),
      createElement: () => stub("dom"),
    },
    navigator: {
      clipboard: { writeText: async (text) => copied.push(text) },
    },
  });
  const controller = context.createHandoffController({
    state,
    elements,
    sessionWorkspace: () => ({}),
    displaySourceLabel: () => "Claude Code",
    announce() {},
    showError: (error) => errors.push(error),
    getConversationView: () => view,
  });
  controller.bind();

  clicks.handoffBtn(); // 进入交接模式
  assert.equal(controller.isActive(), true);
  controller.onToggle(msgs[0]);
  await clicks.handoffCopyBtn();
  assert.equal(copied.length, 1);

  // 跨过时间边界后离开：输出与已复制版本一致时不应弹放弃确认。
  await new Promise((resolve) => setTimeout(resolve, 10));
  assert.equal(await controller.confirmLeave({ key: "other" }), true);
  assert.deepEqual(modalLog, []);

  // 回跳委托给视图按消息键定位；缺失与被筛选的键给出对应错误。
  controller.jumpToSource("k1");
  assert.deepEqual(jumps, ["k1"]);
  controller.jumpToSource("missing");
  controller.jumpToSource("k2");
  assert.deepEqual(errors, ["handoffJumpMissing", "handoffJumpFiltered"]);
});
