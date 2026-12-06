# JetBrains Air 来源说明

只读接入 JetBrains Air in IDEs（IDE 内置或插件安装的 Agent 工作区）持久化的 ACP 线程历史，不连接 IDE、不启动 agent 进程。同一来源目录可包含多个 ACP agent 的线程，来源统一归为 `jetbrains_air`，agent 身份经 `agentId` 解码后进入 `originator` 字段（如 `acp.dynamic.<hex>` → `acp.registry.devin`）。

## 数据布局

线程历史由 IDE 侧持久化，位于各产品的 IDE system/本地目录下：

- Windows：`%LOCALAPPDATA%\JetBrains\<产品版本>\acp`
- macOS：`~/Library/Caches/JetBrains/<产品版本>/acp`
- Linux：`~/.cache/JetBrains/<产品版本>/acp`

默认枚举同时覆盖数据目录侧（macOS `~/Library/Application Support`、Linux `~/.local/share`）的 `JetBrains/<产品版本>/acp`，兼容可能写在配置目录的布局。

每个 `acp` 目录即一个来源根，结构为：

```
acp/
└── projects/<projectHash>/
    ├── store.json              # {"projectDirectory": "..."}
    └── threads/<urlencode(threadId)>/
        ├── events.jsonl        # ACP 事件流（核心数据）
        ├── summary.json        # 线程级标题/运行时元数据
        └── attachments/        # 提示词附件副本（截图等）
```

默认根枚举 JetBrains 本地数据目录下已存在的 `<产品版本>/acp`，覆盖 IntelliJ IDEA 等全部产品；设置中的来源目录优先，其次为 `JETBRAINS_AIR_SESSIONS_DIR` 路径列表。精确发现 `projects/<hash>/threads/<id>/events.jsonl`，不跟随符号链接；`air/` 插件运行时目录不作为会话数据。

## 边界

支持收藏、标签、备注、本地归档/移除、搜索和导出。来源只读：不提供永久删除原始数据、会话恢复（IDE 内线程无外部恢复命令）、远程 URL 附件加载或写回。同一 Devin/CLI 会话可能同时以 agent 原生来源与 Air 线程出现，当前两版并存不做去重。Air 驱动多种 ACP agent，无法确定统一 Provider，摘要 `model_provider` 保持 `unknown`。

数据布局以本机 IntelliJ IDEA 2026.3 实际数据核对；协议行为见 [JetBrains ACP 文档](https://www.jetbrains.com/help/ai-assistant/acp.html) 与 [Air in IDEs 文档](https://www.jetbrains.com/help/air/air-in-ides-overview.html)。
