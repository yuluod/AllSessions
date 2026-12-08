# OpenCode 来源

AllSessions 只读支持 OpenCode v1 的 `session/message/part` 与 OpenCode v2.4.5 的 `session_v2/session_message/session_part`。混合库内同一会话优先读取 v2，仅存在于旧表的会话仍可查看。默认数据库为 `~/.local/share/opencode/opencode.db`，也会读取 OpenCode 官方的 `OPENCODE_DB` 环境变量。

## 支持范围

- 在系统终端通过 `opencode --session <id>` 恢复会话，参数依据 [官方 CLI 文档](https://opencode.ai/docs/cli/#tui)。
- 使用 `parent_id` 识别并默认隐藏 Task 子 Agent 会话；普通 fork 不会被误判为子 Agent。
- v2 会话按消息序号和片段顺序回放，支持用户正文、文件占位、助手回复、工具输入与结果以及 shell 记录。消息同时含独立片段和内嵌内容时，先显示独立片段，再接上内嵌内容。v2 的推理 Token 与输出 Token 共同计入输出用量。

## 不支持范围

- 不兼容 OpenCode 旧版 JSON 会话存储。
- 不兼容开发、预览频道生成的带频道名数据库。
- 不在 AllSessions 中永久删除 OpenCode 原始会话或消息；需要删除时请回到 OpenCode 操作。

核对依据：[OpenCode v2.4.5 存储表](https://github.com/anomalyco/opencode/blob/v2.4.5/packages/core/src/session/sql.ts)、[消息格式](https://github.com/anomalyco/opencode/blob/v2.4.5/packages/schema/src/session-message.ts)。
