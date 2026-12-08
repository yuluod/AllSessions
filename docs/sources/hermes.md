# Hermes Agent 来源说明

只读接入 Nous Research [Hermes Agent](https://hermes-agent.nousresearch.com/) 的本地会话记录。默认数据根：macOS/Linux 为 `~/.hermes`，Windows 为 `%LOCALAPPDATA%\hermes`（即 Hermes 官方的 `get_hermes_home()` 平台默认值）；设置中的来源目录或 `HERMES_SESSIONS_DIR` 可覆盖，`HERMES_HOME` 遵循 Hermes 自身的解析规则（官方变量，优先级高于平台默认）。

- 每个数据根解析为多个 `state.db` 聚合库：主库 `<root>/state.db`，命名 profile 各自的 `<root>/profiles/<name>/state.db`；root 也可以直接指向某个 `state.db` 文件。库文件不存在（如刚安装）时静默跳过。
- 适配 Hermes v0.23.6 的 schema 34 和旧库列集。同一会话中的活跃与压缩消息进入正文、搜索和导出。同一条消息在多个压缩代际中出现时只显示一份，即使副本的显示位置不同。最新副本已撤回时，旧副本也会隐藏。跨库及跨会话的压缩链仍按各条会话展示。

## 不支持

永久删除原始数据。恢复会话通过 `hermes --resume <session-id>` 在系统终端中执行。
