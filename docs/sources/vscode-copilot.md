# VS Code Copilot Chat 来源说明

只读接入 VS Code Copilot Chat 面板的本地会话记录。默认数据根为系统配置目录下的 `Code/User` 与 `Code - Insiders/User`（macOS `~/Library/Application Support/Code/User`，Windows `%APPDATA%\Code\User`，Linux `~/.config/Code/User`）；设置中的来源目录或 `VSCODE_COPILOT_SESSIONS_DIR`（路径列表）可覆盖，root 也可以直接指向 `workspaceStorage` 或某个 `chatSessions`/`emptyWindowChatSessions` 目录。

- 会话文件位于 `workspaceStorage/<hash>/chatSessions/<session-id>.json|.jsonl`（按工作区保存，同级 `workspace.json` 的 `folder`/`workspace` URI 给出项目目录）与 `globalStorage/emptyWindowChatSessions/<session-id>.json|.jsonl`（空窗口会话，无工作区映射）。
- `.json` 是 1.109 之前的平铺 JSON 文档（version 3）；`.jsonl` 是 1.109 起的追加日志（首条完整快照，之后为 set/push/delete 增量），同目录同名时以 `.jsonl` 为准。快照没有 `lastMessageDate`，改取各 request 的 `timestamp`/`responseTimestamp` 最大值。
- 空窗口和工作区中的同 ID 副本按会话活动时间择新，平局时再比较已保存的请求数和文件更新时间。会话变更和 `workspace.json` 更新会刷新结果，首选副本消失后可回退到其余副本。

## 不支持

永久删除原始数据，也不支持在系统终端恢复会话。
