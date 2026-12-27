# Cline 来源说明

只读接入 Cline（IDE、CLI、SDK）本地会话，不连接云端或上游 API，不访问 provider settings 与 API keys。

- 默认根目录为 `~/.cline`，支持官方 `CLINE_DIR` 环境变量；设置中的来源目录优先，其次为 `CLINE_SESSIONS_DIR`。
- 白名单读取范围：
  - 现代会话库：`<root>/data/db/sessions.db` 或 `<root>/db/sessions.db`（只读 SQLite）
  - 现代会话文件：`<root>/data/sessions/*.json[l]` 或 `<root>/sessions/*.json[l]`
  - 旧代任务转录：`<root>/tasks/<id>/api_conversation_history.json`（及可选 `task_metadata.json`）
- 同一会话 ID 同时存在现代副本与旧代任务时按 `sessions.db > sessions/*.json[l] > tasks/<id>` 优先级去重，不重复计数。
- 支持浏览、详情、搜索、增量刷新、完整导出、工具调用与已知字段 Token 用量统计；扫描与详情读取均不跟随符号链接。
- 首版暂不开放终端恢复与原件删除。
