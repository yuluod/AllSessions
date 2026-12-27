# Kiro CLI / IDE 来源说明

只读接入 Kiro CLI 本地数据库、V2/V3 JSON 导出与 Kiro IDE 便携 ZIP 导出，不假设同 schema 或云端记录落地。

- 默认根目录为 `~/.kiro`，支持 `KIRO_HOME`；设置中的来源目录优先，其次为 `KIRO_SESSIONS_DIR`。
- 分开处理三类只读来源：
  - **Kiro CLI 本地数据库**：`data.sqlite3` / `sessions.db` / `kiro.db`（只读 SQLite，未知表给出清晰诊断）
  - **CLI 导出 JSON**：`exports/*.json` 或显式 JSON 文件
  - **CLI / IDE 便携 ZIP 导出**：纯内存只读白名单读取旧式 `.json` 条目，以及 [官方 IDE 导出](https://kiro.dev/docs/ide/chat/chat-export/) 中同一会话目录的 `<id>/session.json` 和 `messages.jsonl`。逐行读取主会话正文；`sub-executions/*.jsonl` 暂不导入，避免推断子代理关联和时序。限制文件体积（32 MiB）、条目数（64）与解压体积，拒绝路径穿越、重复条目，绝不盲解压到磁盘。当前 ZIP 读取仅支持 Stored 条目，不支持的压缩方法会明确报错；逐条消息兼容性尚待实际 IDE 导出验证
- 同一会话 ID 按 `CLI 本地库 > 导出 JSON > ZIP 导出` 优先级去重；空会话过滤；支持分支回溯、工具调用与完整导出。
- 仅对经校验的 Kiro CLI 本地数据库会话开放 `kiro-cli chat --resume-id <id>` 终端恢复（非默认 `KIRO_HOME` 在 Unix 下通过环境变量对齐）；IDE 与静态导出不支持终端恢复。
