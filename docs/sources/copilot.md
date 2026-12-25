# GitHub Copilot 来源说明

只读接入 GitHub Copilot CLI 本地会话记录。默认根目录 `~/.copilot/session-state`；优先级为 设置中的来源目录 > `COPILOT_SESSIONS_DIR` > `COPILOT_HOME/session-state`（官方 `COPILOT_HOME` 搬移整个配置目录）> 默认。

恢复会话时，macOS/Linux 从所选记录的 `<Home>/session-state/<session-id>/events.jsonl` 路径推导 Home，并显式执行 `env COPILOT_HOME='<Home>' copilot --resume <session-id>`，不依赖终端继承应用环境。这也适用于指向真实自定义 Home 的来源目录。Windows 暂仅保留默认 `~/.copilot/session-state` 的 `copilot --resume <session-id>` 恢复方式，且终端不能另行设置 `COPILOT_HOME`；自定义 Home 需在终端自行设置后手动恢复。无法确认标准目录结构、ID 不匹配或不支持的路径时仍可浏览，但不提供一键恢复和复制恢复命令。

- 每个会话一个目录 `<session-id>/`，内含 `events.jsonl` 事件流与 `workspace.yaml` 元数据；发现规则只匹配会话目录下的 `events.jsonl`，`checkpoints/` 等子目录不算。

## 不支持

永久删除原始数据。
