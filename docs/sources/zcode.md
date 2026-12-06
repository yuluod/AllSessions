# ZCode 来源

只读接入 ZCode CLI 的 SQLite 聚合会话库。默认 `~/.zcode/cli/db/db.sqlite`；`ZCODE_DB` 环境变量（相对路径按 `~/.zcode/cli/` 解析）或设置中的来源目录可覆盖。

## 不支持

永久删除原始数据。恢复会话通过 `zcode --resume <id>` 在系统终端中执行；需要本机 ZCode 版本支持该参数。格式不兼容时记入来源诊断，不当作成功结果。
