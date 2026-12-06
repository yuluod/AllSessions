# Hermes Agent 来源说明

只读接入 Nous Research [Hermes Agent](https://hermes-agent.nousresearch.com/) 的本地会话记录。默认数据根：macOS/Linux 为 `~/.hermes`，Windows 为 `%LOCALAPPDATA%\hermes`（即 Hermes 官方的 `get_hermes_home()` 平台默认值）；设置中的来源目录或 `HERMES_SESSIONS_DIR` 可覆盖，`HERMES_HOME` 遵循 Hermes 自身的解析规则（官方变量，优先级高于平台默认）。

- 每个数据根解析为多个 `state.db` 聚合库：主库 `<root>/state.db`，命名 profile 各自的 `<root>/profiles/<name>/state.db`；root 也可以直接指向某个 `state.db` 文件。库文件不存在（如刚安装）时静默跳过。
- 官方 schema_version 已到 30 且列集随版本增减，查询按 `pragma table_info` 现存列自适应，缺失列以 null 占位，旧库与新库共用同一解析路径。

## 不支持

永久删除原始数据。恢复会话通过 `hermes --resume <session-id>` 在系统终端中执行。
