# GitHub Copilot 来源说明

只读接入 GitHub Copilot CLI 本地会话记录。默认根目录 `~/.copilot/session-state`；优先级为 设置中的来源目录 > `COPILOT_SESSIONS_DIR` > `COPILOT_HOME/session-state`（官方 `COPILOT_HOME` 搬移整个配置目录）> 默认。

恢复会话通过 `copilot --resume <session-id>` 在系统终端中执行；恢复终端继承应用的环境变量，因此经 `COPILOT_HOME` 发现的会话会命中同一数据根。若改用设置中的来源目录指向自定义 Home 的 session-state，而启动应用的环境没有对应 `COPILOT_HOME`，请在恢复终端自行设置相同的 `COPILOT_HOME`，否则 CLI 将读取默认目录。

- 每个会话一个目录 `<session-id>/`，内含 `events.jsonl` 事件流与 `workspace.yaml` 元数据；发现规则只匹配会话目录下的 `events.jsonl`，`checkpoints/` 等子目录不算。

## 不支持

永久删除原始数据。恢复会话通过 `copilot --resume <session-id>` 在系统终端中执行。
