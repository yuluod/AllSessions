# Kilo 来源

AllSessions 只读扫描 Kilo 正式通道的 SQLite 会话数据库，默认路径为 `~/.local/share/kilo/kilo.db`。可在来源设置中指定数据库，也可通过 `KILO_DB` 指定路径；相对路径基于 Kilo 数据目录解析。

## 支持范围

- 同时兼容 legacy `session/message/part` 表与当前 `session_message/session_part`（含 `session_v2` 或 `session` 主表）结构；双表并存时同一会话优先读取新表且不重复计数。
- 支持通过官方 CLI `kilo --session <id>` 在系统终端恢复会话（自定义数据库路径在 Unix 下通过 `KILO_DB` 与扫描数据库对齐）。
- 缺表或未知结构时，来源诊断会返回明确的缺表错误说明。

## 不支持范围

- 默认不扫描 Kilo 旧版 VS Code 扩展任务存储或开发频道数据库。
- 不在 AllSessions 中永久删除 Kilo 原始会话或消息。
