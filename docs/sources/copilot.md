# GitHub Copilot 来源说明

只读接入 GitHub Copilot CLI 本地会话记录。默认根目录 `~/.copilot/session-state`；设置中的来源目录或 `COPILOT_SESSIONS_DIR` 可覆盖。

- 每个会话一个目录 `<session-id>/`，内含 `events.jsonl` 事件流与 `workspace.yaml` 元数据；发现规则只匹配会话目录下的 `events.jsonl`，`checkpoints/` 等子目录不算。

## 不支持

永久删除原始数据。恢复会话通过 `copilot --resume <session-id>` 在系统终端中执行。
