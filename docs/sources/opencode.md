# OpenCode 来源

AllSessions 当前只读兼容实现时的 OpenCode 最新正式版 `v1.18.23` 所使用的 SQLite 会话格式。默认数据库为 `~/.local/share/opencode/opencode.db`，也会读取 OpenCode 官方的 `OPENCODE_DB` 环境变量。

## 支持范围

- 在系统终端通过 `opencode --session <id>` 恢复会话，参数依据 [官方 CLI 文档](https://opencode.ai/docs/cli/#tui)。
- 使用 `parent_id` 识别并默认隐藏 Task 子 Agent 会话；普通 fork 不会被误判为子 Agent。

## 不支持范围

- 不兼容 OpenCode 旧版 JSON 会话存储。
- 不兼容开发、预览频道生成的带频道名数据库。
- 不在 AllSessions 中永久删除 OpenCode 原始会话或消息；需要删除时请回到 OpenCode 操作。
