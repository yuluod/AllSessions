# Kilo 来源

AllSessions 只读扫描 Kilo 正式通道的 SQLite 会话数据库，默认路径为 `~/.local/share/kilo/kilo.db`。可在来源设置中指定数据库，也可通过 `KILO_DB` 指定路径；相对路径基于 Kilo 数据目录解析。

默认不扫描 Kilo 旧版 VS Code 扩展任务存储或开发频道数据库。数据库结构发生不兼容变化时，来源诊断会报告读取错误。
