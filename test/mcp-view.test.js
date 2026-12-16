import assert from "node:assert/strict";
import test from "node:test";

// mcp-view 的导入链包含 i18n.js，其模块顶层会读取语言偏好。
globalThis.localStorage = {
  getItem: () => null,
  setItem: () => {},
};

const { selectableClients } = await import("../public/mcp-view.js");

test("存在检测到的 Agent 时仅保留检测项，全部未检测则退回全量", () => {
  const clients = [
    { agent: "codex", detected: true },
    { agent: "claude", detected: false },
    // 缺少 detected 字段的载荷按兼容口径视为可选。
    { agent: "gemini" },
  ];
  assert.deepEqual(
    selectableClients(clients).map(({ agent }) => agent),
    ["codex", "gemini"]
  );
  assert.deepEqual(
    selectableClients(clients.slice(1)).map(({ agent }) => agent),
    ["claude", "gemini"]
  );
  assert.deepEqual(selectableClients([{ agent: "codex", detected: false }]), [
    { agent: "codex", detected: false },
  ]);
  assert.deepEqual(selectableClients([]), []);
  assert.deepEqual(selectableClients(undefined), []);
});

test("当前项目已启用的 Agent 可操作，切换项目后重新判断", () => {
  const clients = [
    { agent: "codex", detected: true },
    { agent: "vscode_copilot", detected: false },
    { agent: "claude", detected: false },
  ];
  const configurations = new Map([
    ["vscode_copilot", { enabled: true }],
    ["claude", { enabled: false }],
  ]);
  assert.deepEqual(
    selectableClients(clients, configurations),
    clients.slice(0, 2)
  );
  assert.deepEqual(selectableClients(clients, new Map()), clients.slice(0, 1));
});

test("MCP 客户端名称区分版本，图标沿用来源分组", async () => {
  const { agentPresentation } = await import("../public/source-descriptors.js");
  const { sourceAgentForKind } = await import("../public/source-rail.js");
  for (const [agent, label, icon] of [
    ["workbuddy", "WorkBuddy", "workbuddy"],
    ["workbuddy_ai", "WorkBuddy AI", "workbuddy"],
    ["codebuddy", "CodeBuddy Code", "codebuddy"],
    ["qoder", "Qoder CLI", "qoder"],
    ["qoder_cn", "Qoder CLI CN", "qoder"],
    ["qoder_ide", "Qoder IDE", "qoder"],
    ["qoder_desktop", "Qoder Desktop", "qoder"],
  ]) {
    assert.equal(agentPresentation(agent).label, label);
    assert.equal(sourceAgentForKind(agent), icon);
  }
});
