import assert from "node:assert/strict";
import test from "node:test";

const storage = new Map([["allsessions_lang", "zh"]]);
const classes = new Set();
const shell = {
  classList: {
    contains(name) {
      return classes.has(name);
    },
    toggle(name, force) {
      const next = force === undefined ? !classes.has(name) : Boolean(force);
      if (next) classes.add(name);
      else classes.delete(name);
      return next;
    },
  },
};
const attributes = new Map();
let clickHandler = null;
const toggle = {
  title: "",
  setAttribute(name, value) {
    attributes.set(name, value);
  },
  addEventListener(event, handler) {
    if (event === "click") clickHandler = handler;
  },
};

globalThis.localStorage = {
  getItem(key) {
    return storage.get(key) ?? null;
  },
  setItem(key, value) {
    storage.set(key, value);
  },
};
globalThis.window = {
  matchMedia() {
    return { matches: false, addEventListener() {} };
  },
};
globalThis.document = {
  documentElement: { style: { setProperty() {}, removeProperty() {} } },
  querySelector(selector) {
    if (selector === ".page-shell") return shell;
    if (selector === "#rail-toggle") return toggle;
    return null;
  },
  querySelectorAll() {
    return [];
  },
};

const { initPaneLayout, setRailCollapsed, fitPaneWidths, syncPaneLayout } =
  await import("../public/pane-layout.js");

test("拖宽两侧栏时联合保留正文空间，放大窗口恢复原始偏好", () => {
  const preferred = { rail: 400, list: 760 };
  const fitted = fitPaneWidths({ ...preferred, budget: 900 });
  assert.ok(fitted.rail + fitted.list <= 900);
  assert.ok(fitted.rail >= 180);
  assert.ok(fitted.list >= 320);
  assert.deepEqual(fitPaneWidths({ ...preferred, budget: 2000 }), preferred);
  const collapsed = fitPaneWidths({
    rail: 56,
    list: 760,
    budget: 700,
    railCollapsed: true,
  });
  assert.equal(collapsed.rail, 56);
  assert.equal(collapsed.list, 644);
});

test("小窗口启动不会裁掉已保存栏宽，放大后恢复完整偏好", () => {
  const values = new Map();
  globalThis.document.documentElement.style = {
    setProperty: (key, value) => values.set(key, value),
    removeProperty: (key) => values.delete(key),
  };
  storage.set(
    "allsessions_pane_widths",
    JSON.stringify({ rail: 400, list: 760 })
  );
  storage.set("allsessions_source_rail_collapsed", "false");
  globalThis.window.innerWidth = 1100;
  initPaneLayout();
  assert.ok(
    parseInt(values.get("--rail-w")) + parseInt(values.get("--list-w")) <= 580
  );
  globalThis.window.innerWidth = 2400;
  syncPaneLayout();
  assert.equal(values.get("--rail-w"), "400px");
  assert.equal(values.get("--list-w"), "760px");
  assert.deepEqual(JSON.parse(storage.get("allsessions_pane_widths")), {
    rail: 400,
    list: 760,
  });
});

test("侧栏收起状态持久化并同步无障碍标签", () => {
  storage.set("allsessions_source_rail_collapsed", "true");
  initPaneLayout();
  assert.equal(classes.has("rail-collapsed"), true);
  assert.equal(attributes.get("aria-expanded"), "false");
  assert.equal(toggle.title, "展开来源栏");

  clickHandler();
  assert.equal(classes.has("rail-collapsed"), false);
  assert.equal(attributes.get("aria-expanded"), "true");
  assert.equal(toggle.title, "收起来源栏");
  assert.equal(storage.get("allsessions_source_rail_collapsed"), "false");

  setRailCollapsed(true);
  assert.equal(classes.has("rail-collapsed"), true);
  assert.equal(attributes.get("aria-expanded"), "false");
  assert.equal(storage.get("allsessions_source_rail_collapsed"), "true");
});

test("紧凑会话页为正文留空间，切换 MCP 页后来源栏宽度保持不变", () => {
  const values = new Map();
  const layout = { dataset: { view: "list" } };
  const { document, window } = globalThis;
  const originalStyle = document.documentElement.style;
  const originalQuerySelector = document.querySelector;
  const originalMatchMedia = window.matchMedia;
  const originalWidth = window.innerWidth;
  document.documentElement.style = {
    setProperty: (name, value) => values.set(name, value),
    removeProperty: (name) => values.delete(name),
  };
  document.querySelector = (selector) =>
    selector === ".app-layout" ? layout : originalQuerySelector(selector);
  window.matchMedia = (query) => ({
    get matches() {
      return window.innerWidth <= Number(query.match(/\d+/)[0]);
    },
    addEventListener() {},
  });
  try {
    storage.set("allsessions_pane_widths", JSON.stringify({ rail: 400 }));
    storage.set("allsessions_source_rail_collapsed", "false");
    window.innerWidth = 960;
    initPaneLayout();
    const compactRail = values.get("--rail-w");
    assert.equal(compactRail, "230px");
    assert.equal(values.has("--list-w"), false);
    layout.dataset.view = "mcp";
    syncPaneLayout();
    assert.equal(values.get("--rail-w"), compactRail);
    assert.equal(values.has("--list-w"), false);
    layout.dataset.view = "list";
    window.innerWidth = 1440;
    syncPaneLayout();
    assert.equal(values.get("--rail-w"), "400px");
    window.innerWidth = 760;
    syncPaneLayout();
    assert.equal(values.has("--rail-w"), false);
  } finally {
    document.documentElement.style = originalStyle;
    document.querySelector = originalQuerySelector;
    window.matchMedia = originalMatchMedia;
    window.innerWidth = originalWidth;
  }
});

test("双击分隔条清除拖拽偏好并回落 CSS 默认宽度", () => {
  // 真实浏览器中 removeProperty 会同步反映到 getBoundingClientRect
  // （强制布局刷新），重置取到的是 :root 默认宽度而非刚拖拽的内联值。
  // 桩在 removeProperty 时回落默认宽度，锁定该取值时序。
  const defaults = { rail: 260, list: 500 };
  const paneWidths = { ...defaults };
  const originalQuerySelector = globalThis.document.querySelector;
  const originalQuerySelectorAll = globalThis.document.querySelectorAll;
  const originalStyle = globalThis.document.documentElement.style;
  const values = new Map();
  const panes = {
    "#source-rail": {
      getBoundingClientRect: () => ({ width: paneWidths.rail }),
    },
    ".session-pane": {
      getBoundingClientRect: () => ({ width: paneWidths.list }),
    },
  };
  const handles = new Map();
  globalThis.document.querySelector = (selector) =>
    panes[selector] ?? originalQuerySelector(selector);
  globalThis.document.querySelectorAll = (selector) => {
    if (selector !== "[data-pane-resizer]")
      return originalQuerySelectorAll(selector);
    return ["rail", "list"].map((pane) => {
      if (!handles.has(pane)) {
        handles.set(pane, {
          dataset: { paneResizer: pane },
          handlers: new Map(),
          setAttribute() {},
          addEventListener(event, handler) {
            this.handlers.set(event, handler);
          },
        });
      }
      return handles.get(pane);
    });
  };
  globalThis.document.documentElement.style = {
    setProperty: (key, value) => values.set(key, value),
    removeProperty: (key) => {
      values.delete(key);
      if (key === "--rail-w") paneWidths.rail = defaults.rail;
      if (key === "--list-w") paneWidths.list = defaults.list;
    },
  };
  try {
    storage.set(
      "allsessions_pane_widths",
      JSON.stringify({ rail: 350, list: 700 })
    );
    storage.set("allsessions_source_rail_collapsed", "false");
    globalThis.window.innerWidth = 2000;
    initPaneLayout();
    assert.equal(values.get("--rail-w"), "350px");
    handles.get("rail").handlers.get("dblclick")();
    assert.equal(values.get("--rail-w"), "260px");
    assert.equal(values.get("--list-w"), "700px");
    assert.deepEqual(JSON.parse(storage.get("allsessions_pane_widths")), {
      list: 700,
    });
  } finally {
    globalThis.document.querySelector = originalQuerySelector;
    globalThis.document.querySelectorAll = originalQuerySelectorAll;
    globalThis.document.documentElement.style = originalStyle;
  }
});
