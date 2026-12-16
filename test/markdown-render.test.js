import assert from "node:assert/strict";
import test from "node:test";

import { renderMarkdown } from "../public/markdown.js";

class TestNode {
  constructor(type, value = "") {
    this.type = type;
    this.value = value;
    this.children = [];
    this.className = "";
    this.style = {};
    this.attributes = new Map();
  }

  setAttribute(name, value) {
    this.attributes.set(String(name), String(value));
  }

  append(...nodes) {
    nodes.forEach((node) => {
      if (node.type === "fragment") this.children.push(...node.children);
      else this.children.push(node);
    });
  }

  replaceChildren(...nodes) {
    this.children = [];
    this.append(...nodes);
  }
}

function escapeHtml(value) {
  return String(value)
    .replaceAll("&", "&amp;")
    .replaceAll("<", "&lt;")
    .replaceAll(">", "&gt;")
    .replaceAll('"', "&quot;");
}

function serialize(node) {
  if (node.type === "text") return escapeHtml(node.value);
  if (node.type === "fragment") return node.children.map(serialize).join("");
  const attributes = new Map(node.attributes);
  if (node.className) attributes.set("class", node.className);
  if (node.href) attributes.set("href", node.href);
  if (node.target) attributes.set("target", node.target);
  if (node.rel) attributes.set("rel", node.rel);
  const serializedAttributes = [...attributes]
    .map(([name, value]) => `${escapeHtml(name)}="${escapeHtml(value)}"`)
    .join(" ");
  return `<${node.type}${serializedAttributes ? ` ${serializedAttributes}` : ""}>${node.children.map(serialize).join("")}</${node.type}>`;
}

const previousDocument = globalThis.document;
globalThis.document = {
  createElement: (name) => new TestNode(name),
  createTextNode: (value) => new TestNode("text", value),
  createDocumentFragment: () => new TestNode("fragment"),
};

test("Markdown 实际渲染会转义 HTML 并拒绝危险链接", () => {
  const container = new TestNode("div");
  renderMarkdown(
    container,
    [
      "# <script>alert(1)</script>",
      "",
      "[危险链接](javascript:alert(1))",
      "",
      "| 来源 | 状态 |",
      "| --- | --- |",
      "| Claude | 支持 |",
    ].join("\n")
  );

  const html = serialize(container);
  assert.match(html, /&lt;script&gt;alert\(1\)&lt;\/script&gt;/);
  assert.doesNotMatch(html, /javascript:/);
  assert.match(html, /<table>/);
  assert.match(html, /危险链接/);
});

test("代码块保留 C++、C# 语言名，同时过滤引号和标签符号", () => {
  const container = new TestNode("div");
  renderMarkdown(container, '```c++\na\n```\n```c#\nb\n```\n```js"><\nc\n```');
  const html = serialize(container);
  assert.match(html, /class="language-c\+\+"/);
  assert.match(html, /class="language-c#"/);
  assert.match(html, /class="language-js"/);
});

test.after(() => {
  globalThis.document = previousDocument;
});
