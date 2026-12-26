# Crush SQLite 来源说明

只读接入 Charmbracelet Crush 的本地 SQLite 会话数据库，不执行 `crushrc` 或任何配置脚本，不读取 API 密钥。

- 默认数据目录为 `$XDG_DATA_HOME/crush`（默认 `~/.local/share/crush`），支持 `CRUSH_DATA_DIR`；设置中的来源目录优先，其次为 `CRUSH_SESSIONS_DIR`。
- 可显式指定项目目录（自动查找 `<project>/.crush/crush.db`）、数据目录（`<data-dir>/crush.db`）或直接指定 SQLite 文件。
- 只读连接并监听 WAL 边车变化；解析 `sessions` 与 `messages` 表（含文本、思考、工具调用/状态与结果、秒/毫秒时间戳及 Token 用量），缺表时给出明确诊断。
- 首版保持只读，暂不开放终端恢复与原件删除（待确认 `--session` 与同项目/数据根映射后再评估开放）。
