# Factory Droid CLI 来源说明

只读接入 Factory Droid CLI（`droid`）本地会话记录，保持 local-first / no-network，不启动 agent 或自动下载云端记录。

- 默认会话目录为 `~/.factory/sessions`，支持 `FACTORY_HOME`（读取 `$FACTORY_HOME/sessions`）；设置中的来源目录优先，其次为 `FACTORY_DROID_SESSIONS_DIR`。
- 精确扫描 `<sessions>/<project>/<session-id>.jsonl`（不跟随符号链接）；仅提取会话白名单字段（`sessionId`/`id`、`cwd`、`title`、`model`、消息与工具），绝不解析或泄漏认证 `settings.json` 中的凭据。
- 对明确存在本地转录的会话支持通过 `droid --resume <id>` 终端恢复（执行前校验本机已安装 `droid`）；仅远端/云端引用或缺少本地转录的会话明确标记为不支持恢复。
- 不提供永久删除原始会话文件。
