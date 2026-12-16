<div align="center">

<img src="./public/assets/allsessions-icon-v3.png" alt="AllSessions 图标" width="112" height="112" />

# AllSessions

**一个本地优先的 AI 编码助手会话桌面工作台**

统一浏览、搜索、整理和管理多个 AI Coding Agent 的本地会话。

<p>
  <a href="./README.md">English</a>
  ·
  <a href="#功能">功能</a>
  ·
  <a href="#支持来源">支持来源</a>
  ·
  <a href="#安装与运行">安装</a>
  ·
  <a href="#开发">开发</a>
</p>

<p>
  <img alt="Tauri" src="https://img.shields.io/badge/Tauri-2-24C8DB?logo=tauri&logoColor=white" />
  <img alt="Rust" src="https://img.shields.io/badge/Rust-stable-000000?logo=rust&logoColor=white" />
  <img alt="许可证" src="https://img.shields.io/badge/License-Apache--2.0-blue.svg" />
  <img alt="多语言" src="https://img.shields.io/badge/i18n-ZH%20%7C%20EN-7B61FF" />
</p>

</div>

AllSessions 将 **Codex、Claude Code、Claude Cowork、Gemini CLI、Antigravity、Grok Build、Pi、Oh My Pi、Kimi Code CLI、MiniMax Code、OpenCode、Kilo、ZCode、Cursor、Devin、GitHub Copilot、Hermes Agent、VS Code Copilot Chat、DeepSeek Harness、JetBrains Air、WorkBuddy、CodeBuddy Code、Qoder IDE、Qoder Desktop 和 Qoder CLI** 的本地会话集中到一个桌面应用中。

无需在不同工具和目录之间来回查找历史记录，你可以在一个界面中浏览会话、全文搜索、查看工具调用、整理收藏与标签、统计使用情况，并按需导出会话。

AllSessions 基于 Tauri 2 构建。会话发现、解析、搜索、缓存、文件监听和维护操作均由 Rust 实现；前端 WebView 负责界面展示。应用不启动本地 HTTP 服务，也不需要捆绑 Node.js 运行时。

> [!NOTE]
> AllSessions 是独立的社区项目，与所支持 Agent 的维护者或厂商不存在隶属、赞助或官方认可关系。文中产品及公司名称仅用于说明兼容的本地会话来源。

## 功能

### 多 Agent 会话统一管理

- 在一个界面中浏览多个 AI Coding Agent 的本地会话
- 按来源、Provider、日期、项目和工作目录筛选
- 查看归一化后的对话、Thinking、工具调用和原始事件
- 合并展示工具调用与结果，查看 Edit/Write diff 和会话级文件变更
- 通过「会话分析」查看文件操作、父子 Agent 关联会话与用量趋势；通过「操作回顾」筛选工具操作并定位原始消息
- 会话图片按需加载，支持大图预览
- 默认隐藏标记为 subagent、sidechain 的会话，可通过筛选显示；详情默认显示注入的系统上下文，可单独切换，Thinking 随归一化消息展示
- 监听来源文件变化并自动刷新。会话列表可按「最近写入」排序并查看相对时间，无法确定单个会话写入时间的记录排在末尾。写入时间来自本地文件，可能受同步或压缩影响。已打开的详情页实时追加新消息。

### 全文搜索

- 同时搜索标题、路径、标签、备注和消息正文
- 支持空格分隔的多关键词匹配，所有关键词均需命中
- 一至两个字符的关键词按子串匹配，三个及以上字符使用本地 trigram 索引
- 搜索结果可按相关度或最近活动时间排序
- 按消息角色（用户 / 助手 / 工具）与工具名过滤命中
- 按会话活动日期范围收窄结果
- 正则模式：查询串整体作为正则匹配消息正文
- 点击搜索片段即可定位附近消息
- 支持会话内高亮以及上一处 / 下一处导航

全文搜索使用逐消息 SQLite 索引。索引完全保存在本地，不使用云端服务或模型；首次扫描可能需要额外时间和磁盘空间。

长会话采用首尾详情窗口和 64 MB LRU 缓存，搜索命中的消息可按需加载，不受概览窗口限制。

导出提供两种口径：概览导出使用已加载的会话内容，长会话可能省略中间消息、截断正文或原始事件；完整导出让后端重新解析原始会话，导出全部消息（不含已移除内容），原始事件仍保持有界口径。JSON 的 `export_info` 记录导出范围、消息数量和完整性，Markdown 也会注明部分导出。批量导出使用概览口径。搜索片段视图需要先返回会话概览才能导出。

### 整理与统计

- 收藏会话并添加标签、备注，还可自定义会话名称（列表与详情优先显示，原始标题作为兜底）
- 选择项目后打开“项目回顾”，按最近记录的活动时间浏览跨 Agent 会话时间线，也可用来源栏筛选。条目显示来源、收藏、标签和备注，可直接打开会话。每组默认展示 8 条，可逐步展开至最多 50 条。
- 统计页支持统一活动日期范围、会话／Token 热力图切换及日期点击筛选；相关会话可按最近活动或范围内用量排序、分页并打开详情。
- 查看缓存命中率与常用工具、命令排行，点击排行条目追溯对应调用
- 保存常用筛选
- 管理本地归档 / 移除状态
- 按 Agent 对比会话、消息、工具、活跃度、Provider 和工作目录统计
- 统计 Token 用量（输入 / 输出 / 缓存）；仅覆盖会记录用量的来源（Codex、Claude Code、ZCode、Pi、Oh My Pi、OpenCode、Kilo、DeepSeek Harness、JetBrains Air、WorkBuddy、Antigravity 新版转录、Gemini CLI 的 chats 会话）
- 按自定义和内置价格估算美元成本。统计页展示估算成本与成本热力图，相关会话支持按成本排序。没有匹配价格的模型用量计为未计价。
- 统计页可将当前范围和筛选下的统计导出为每日数据 CSV、分布数据 CSV 或汇总 JSON；不含会话正文，默认脱敏本地路径，未计价成本留空
- 批量选择当前已加载的会话并导出为 JSON 或 Markdown
- 完整导出走后端重新解析原始会话，输出全部消息与完整性口径
- 导出时可选择启用脱敏，默认关闭

### 桌面集成

- 在系统文件管理器中定位会话来源文件或项目目录
- 从会话工作目录打开系统终端
- 在支持的 Agent 中恢复会话；Claude Cowork、Kilo、Cursor、VS Code Copilot Chat、DeepSeek Harness、JetBrains Air 和 WorkBuddy 不支持恢复
- 托盘菜单提供收藏与最近会话，每条会话可展开「打开详情 / 恢复会话」子菜单
- 可选择终端应用或配置自定义可执行文件
- 可启用登录后自动启动并驻留托盘（默认关闭）
- macOS 上可在关闭窗口后隐藏程序坞图标，仅保留菜单栏图标，重新打开窗口后恢复（默认开启）
- 可启用在系统默认浏览器或邮件应用中打开会话里的 http、https 和 mailto 链接（默认关闭）
- 来源栏可收起为图标条，设置中可切换应用图标
- 提供六套界面主题：Standard、TUI、Greenbar、HD Web、Blind 和 Pixel
- 支持浅色、深色和跟随系统模式
- 支持键盘快捷键切换主视图、设置分区和浏览对话

### 本地优先

- 会话解析、搜索和缓存均在本地完成
- 使用 SQLite 增量索引缓存
- 首次升级时可导入旧版 `session-index.json`
- 配置损坏时使用安全默认值启动，并引导进入来源设置修复
- 可查看各来源扫描健康状态
- 可复制不包含会话内容和本地路径的脱敏诊断信息
- 永久删除原始记录前会先创建本地备份

## 支持来源

| 来源                     | 默认本地路径                                                                    | 支持范围                                                                                                                                                                                                                                                                                                                     |
| ------------------------ | ------------------------------------------------------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **Codex**                | `~/.codex/sessions`                                                             | 元数据、消息、工具调用、原始事件、搜索、实时刷新；支持 `.jsonl` 与 `.jsonl.zst`；[边界说明](./docs/sources/codex.md)                                                                                                                                                                                                         |
| **Codex 归档**           | `~/.codex/archived_sessions`                                                    | 浏览、搜索、永久删除归档会话；不移动文件或恢复归档状态；[边界说明](./docs/sources/codex.md)                                                                                                                                                                                                                                  |
| **Claude Code**          | `~/.claude/{projects,sessions}`                                                 | `projects/**/*.jsonl` 与旧版 `sessions/*.json`；对话、Thinking、工具调用/结果、搜索、实时刷新，并在可用时从 `history.jsonl` 补充旧版详情                                                                                                                                                                                     |
| **Claude Cowork**        | `~/Library/Application Support/Claude{,-3p}/local-agent-mode-sessions`（macOS） | 本地任务转录、Thinking、工具、任务标题与主机目录、搜索及刷新；来源只读；[边界说明](./docs/sources/claude-cowork.md)                                                                                                                                                                                                          |
| **Gemini CLI**           | `~/.gemini/tmp/*`                                                               | `logs.json` 与 v0.61+ `chats/session-*.json[l]` 完整会话（JSONL 回放、`$set`/`$rewindTo`/消息更新，chats 优先去重）；消息、Thinking、工具、Token 用量（chats）、原始事件、搜索、实时刷新；[边界说明](./docs/sources/gemini-cli.md)                                                                                           |
| **Grok Build**           | `~/.grok/sessions`                                                              | `updates.jsonl` 与 `summary.json`；流式正文、Thinking、工具、回退过滤、原始事件、搜索、刷新、恢复；来源只读；[边界说明](./docs/sources/grok-build.md)                                                                                                                                                                        |
| **Pi**                   | `~/.pi/agent/sessions`                                                          | 从 v1-v3 JSONL 树重建当前分支；消息、Thinking、工具、摘要、原始事件、搜索、实时刷新、恢复                                                                                                                                                                                                                                    |
| **Oh My Pi**             | `~/.omp/agent/sessions`                                                         | Oh My Pi（Pi fork）的 JSONL 会话，复用 Pi 解析；消息、Thinking、工具、原始事件、搜索、实时刷新、恢复；来源只读；[边界说明](./docs/sources/oh-my-pi.md)                                                                                                                                                                       |
| **Kimi Code CLI**        | `~/.kimi-code/sessions`、`~/.kimi/sessions`                                     | `wire.jsonl`、工作目录、自定义标题、流式内容、子 Agent、工具、原始事件、搜索、实时刷新、恢复                                                                                                                                                                                                                                 |
| **OpenCode**             | `~/.local/share/opencode/opencode.db`                                           | SQLite v1/v2；消息、Thinking、工具、子 Agent、原始事件、搜索、WAL 实时刷新、恢复；来源只读                                                                                                                                                                                                                                   |
| **Kilo**                 | `~/.local/share/kilo/kilo.db`                                                   | SQLite；消息、Thinking、工具、子 Agent、原始事件、搜索、WAL 实时刷新；来源只读                                                                                                                                                                                                                                               |
| **ZCode**                | `~/.zcode/cli/db/db.sqlite`                                                     | SQLite；消息、Thinking、工具、压缩标记、原始事件、搜索、WAL 实时刷新、恢复；排除子 Agent 会话；来源只读                                                                                                                                                                                                                      |
| **Cursor**               | 系统配置目录下的 `Cursor/User`                                                  | IDE conversation 与 agent-transcripts；浏览、搜索、统计、导出、本地移除；来源只读                                                                                                                                                                                                                                            |
| **Devin**                | 系统配置目录下的 `Devin/User` 与 `~/.local/share/devin/cli`                     | 桌面版 `acp-messages`/`state.vscdb` 与 CLI `sessions.db`；浏览、搜索、统计、导出、本地移除、CLI 会话恢复；来源只读；[边界说明](./docs/sources/devin.md)                                                                                                                                                                      |
| **GitHub Copilot**       | `~/.copilot/session-state`                                                      | 每会话 `events.jsonl` 与相邻 `workspace.yaml` 元数据；消息、Thinking、工具、原始事件、搜索、实时刷新、恢复；来源只读                                                                                                                                                                                                         |
| **Hermes Agent**         | macOS/Linux `~/.hermes`、Windows `%LOCALAPPDATA%\hermes`                        | SQLite `state.db`（含 `profiles/<name>` 命名库）；消息、Thinking、工具、压缩历史、撤回过滤、子代理排除、原始事件、搜索、WAL 实时刷新、恢复；来源只读                                                                                                                                                                         |
| **MiniMax Code**         | `~/.minimax/v2/sqlite/runtime-state.sqlite`                                     | 原生 `mcode` V2 会话、正文、思考、工具调用和结果、搜索、导出、WAL 刷新和终端恢复。来源只读。[兼容边界](./docs/sources/minimax-code.md)                                                                                                                                                                                       |
| **VS Code Copilot Chat** | 系统配置目录下的 `Code/User` 与 `Code - Insiders/User`                          | 面板会话（`workspaceStorage`/`globalStorage` 下平铺 `.json` 与 1.109 起 `.jsonl` 追加日志）；消息、Thinking、工具、文件编辑、自定义标题、搜索、实时刷新、迁移副本去重；排除空占位会话；来源只读                                                                                                                              |
| **DeepSeek Harness**     | `~/.dsh/sessions`                                                               | 每会话 `session[.vN].jsonl[.zstd]` 多帧事件日志，每个目录只读最新一代；消息、Thinking、工具、标题、Token 用量、原始事件、搜索、实时刷新；排除空占位会话；来源只读；[边界说明](./docs/sources/deepseek-harness.md)                                                                                                            |
| **JetBrains Air**        | 系统本地数据目录与缓存目录下的 `JetBrains/<产品版本>/acp`                       | 每线程 `events.jsonl` 与 `summary.json`/`attachments/`；ACP 事件回放：消息、Thinking、工具、标题、逐轮 Token 用量、原始事件、图片附件、搜索、实时刷新；排除空线程；来源只读；[边界说明](./docs/sources/jetbrains-air.md)                                                                                                     |
| **CodeBuddy Code**       | `~/.codebuddy`                                                                  | 只读项目日志，支持终端恢复。[兼容范围](./docs/sources/codebuddy-qoder.md)                                                                                                                                                                                                                                                    |
| **Qoder IDE / Desktop**  | 应用数据目录下的 `local.db`、`main.sqlite`                                      | 只读本地会话库，与 CLI 共用侧栏。[兼容范围](./docs/sources/codebuddy-qoder.md)                                                                                                                                                                                                                                               |
| **Qoder CLI**            | `~/.qoder`、`~/.qoder-cn`                                                       | 国际版和国内版分开读取，侧栏合并，支持终端恢复。[兼容范围](./docs/sources/codebuddy-qoder.md)                                                                                                                                                                                                                                |
| **WorkBuddy**            | `~/.workbuddy`、`~/.workbuddy-ai`                                               | `projects/<工作区>/<会话>.jsonl` 事件回放：消息、Thinking、工具、AI 标题、逐次 Token 用量、图片附件（`blobs/` 内容寻址副本）、搜索、实时刷新；排除空占位会话；来源只读；[边界说明](./docs/sources/workbuddy.md)                                                                                                              |
| **Antigravity**          | `~/.gemini/antigravity`、`~/.gemini/antigravity-cli`                            | 优先流式解析 `brain/<id>/.system_generated/logs/transcript_full.jsonl`（回退 `transcript.jsonl`）提取消息、Thinking、工具与 Token 用量，结合 `conversation_summaries.db` 补充标题、工作区与父子关系；历史无转录会话回退 `conversations_fts`/`preview`；不读取加密 `.pb`；来源只读；[边界说明](./docs/sources/antigravity.md) |

JetBrains Air 会枚举本地数据目录与缓存目录下已存在的 `acp` 目录，包括 macOS 的 `~/Library/Caches/JetBrains/<产品版本>/acp` 和 Linux 的 `~/.cache/JetBrains/<产品版本>/acp`。

对于只读来源，AllSessions 不会修改 Agent 的原始数据。你仍然可以在 AllSessions 中执行本地移除；如需删除原始记录，需要在对应 Agent 中操作。

## 安装与运行

从 GitHub Releases 下载当前平台对应的安装包即可。

普通用户**无需安装 Node.js、pnpm 或 Rust**。

| 平台                      | 发布文件                  |
| ------------------------- | ------------------------- |
| Windows x64               | `*-windows-x64-setup.exe` |
| macOS ARM64 / x64         | `*-mac-<arch>.dmg`        |
| Debian / Ubuntu Linux x64 | `*-linux-x64.deb`         |

Windows、macOS 和 Linux 共用 Tauri 2 应用壳、系统托盘和签名更新流程。

> [!NOTE]
> 部分 GNOME 桌面环境需要 AppIndicator/KStatusNotifierItem 扩展。
>
> 安装包目前尚未使用 Developer ID 签名或公证（后续会提供已签名 / 已公证版本）：
>
> - **macOS**：安装包仅为 ad-hoc 签名，首次打开会被 Gatekeeper 拦截。把应用拷贝到「应用程序」后，在「系统设置」→「隐私与安全性」中选择「仍要打开」，或在终端执行 `xattr -dr com.apple.quarantine /Applications/AllSessions.app`，再正常打开。
> - **Windows**：SmartScreen 可能提示“无法识别的应用”，选择「更多信息」→「仍要运行」即可。
>
> 每个 Release 附带 `SHA256SUMS`，可在安装前核对下载文件：在下载目录执行 `shasum -a 256 -c SHA256SUMS --ignore-missing`（macOS）、`sha256sum -c SHA256SUMS --ignore-missing`（Linux），或在 PowerShell 中用 `Get-FileHash <文件名> -Algorithm SHA256` 与清单比对（Windows）。已安装的应用通过 minisign 签名的更新通道升级，不受上述提示影响。

## 配置

点击顶栏的「设置」按钮即可：

- 默认跟随系统语言（中文或英文），也可手动选择语言和外观
- 按来源编辑会话路径
- 查看来源健康状态
- 复制脱敏诊断信息
- 查看并清除索引缓存
- 查看永久删除备份的位置、数量和占用空间
- 手动删除单个备份，或选择保留 1 到 100 个备份后清理旧备份

来源路径支持 `~` 展开。

配置保存在系统用户配置目录下的：

```text
AllSessions/config.json
```

也可以通过 `ALLSESSIONS_CONFIG_PATH` 指定其他位置。

在设置中保存来源路径后立即生效。为某个来源显式配置路径后，该来源不再读取对应环境变量；选择「恢复默认」后，则重新使用环境变量或系统默认路径。

如果配置文件损坏，AllSessions 会使用安全默认值启动并自动打开来源设置，无需手动编辑配置文件。

### 自定义模型价格

在统计页点击「设置未计价模型的单价」，从当前结果选择模型并填写四项单价。保存后立即重算统计。

完全退出 AllSessions 后，将 `model_prices` 添加到 `config.json` 顶层，保留已有字段，然后重新启动应用。

```json
{
  "model_prices": {
    "custom-local": {
      "input": 1.5,
      "output": 6,
      "cache_read": 0.15,
      "cache_write": 0
    }
  }
}
```

每项填写输入、输出、缓存读、缓存写四个单价，单位为美元／百万 Token，每项单价可填 0 到 1,000,000。最多配置 128 个模型前缀。模型名按内置规则归一化后匹配完整名称或以 `-` 分隔的后缀。优先取最长的自定义前缀，未命中时再查内置价格。统计按当前价格重新估算已有会话的用量，实际账单以服务商为准。

### 环境变量

环境变量需要在启动桌面应用之前设置，应用在启动时读取一次。

| 变量                                        | 说明                                        | 默认值                                                    |
| ------------------------------------------- | ------------------------------------------- | --------------------------------------------------------- |
| `CODEX_HOME`                                | Codex 数据根目录（单路径）                  | `~/.codex`                                                |
| `CODEX_SESSIONS_DIR`                        | Codex 会话根目录（路径列表）                | `$CODEX_HOME/sessions`                                    |
| `CODEX_ARCHIVED_SESSIONS_DIR`               | Codex 归档根目录（路径列表）                | `$CODEX_HOME/archived_sessions`                           |
| `CLAUDE_SESSIONS_DIR`                       | Claude Code 根目录（路径列表）              | `$CLAUDE_CONFIG_DIR` 或 `~/.claude`                       |
| `GEMINI_SESSIONS_DIR`                       | Gemini CLI 根目录（路径列表）               | `$GEMINI_CLI_HOME/.gemini` 或 `~/.gemini`                 |
| `CLAUDE_COWORK_SESSIONS_DIR`                | Claude Cowork 本地任务根目录（路径列表）    | Claude Desktop 数据目录下的 `local-agent-mode-sessions`   |
| `GROK_SESSIONS_DIR`                         | Grok Build 会话根目录（路径列表）           | `$GROK_HOME/sessions`                                     |
| `GROK_HOME`                                 | Grok 官方数据根目录（单路径）               | `~/.grok`                                                 |
| `PI_SESSIONS_DIR`                           | Pi 会话根目录（路径列表）                   | `~/.pi/agent/sessions`                                    |
| `PI_CODING_AGENT_SESSION_DIR`               | Pi 官方会话目录                             | —                                                         |
| `PI_CODING_AGENT_DIR`                       | Pi 官方数据目录                             | `~/.pi/agent`                                             |
| `OMP_SESSIONS_DIR`                          | Oh My Pi 会话根目录（路径列表）             | `~/.omp/agent/sessions`                                   |
| `OMP_AGENT_DIR`                             | Oh My Pi 数据目录（单路径）                 | `~/.omp/agent`                                            |
| `KIMI_SESSIONS_DIR`                         | Kimi Code CLI 数据根目录（路径列表）        | `~/.kimi-code`、`~/.kimi`                                 |
| `KIMI_CODE_HOME`                            | Kimi Code CLI 数据根目录（单路径）          | `~/.kimi-code`                                            |
| `KIMI_SHARE_DIR`                            | Kimi Code CLI 官方数据目录                  | `~/.kimi`                                                 |
| `OPENCODE_DB`                               | OpenCode 官方 SQLite 数据库路径             | `~/.local/share/opencode/opencode.db`                     |
| `KILO_DB`                                   | Kilo SQLite 数据库路径                      | `~/.local/share/kilo/kilo.db`                             |
| `ZCODE_SESSION_DB_PATH`、`ZCODE_SESSION_DB` | ZCode 会话数据库文件                        | `~/.zcode/cli/db/db.sqlite`                               |
| `ZCODE_DB`                                  | ZCode 兼容变量，优先级低于新版变量          | 相对路径基于 `~/.zcode/cli/`                              |
| `DEVIN_SESSIONS_DIR`                        | Devin 数据根目录（路径列表）                | `Devin/User` 与 `~/.local/share/devin/cli`                |
| `COPILOT_SESSIONS_DIR`                      | GitHub Copilot 会话根目录（路径列表）       | `~/.copilot/session-state`                                |
| `HERMES_SESSIONS_DIR`                       | Hermes Agent 数据根目录（路径列表）         | `%LOCALAPPDATA%\hermes`（Windows）或 `~/.hermes`          |
| `HERMES_HOME`                               | Hermes 官方数据根目录（单路径）             | 同上                                                      |
| `MINIMAX_CODE_SESSIONS_DIR`                 | MiniMax Code 会话根（路径列表）             | `~/.minimax`                                              |
| `MINIMAX_DATA_DIR`                          | MiniMax Code 数据目录（单路径）             | `~/.minimax`                                              |
| `MAVIS_DATA_DIR`                            | `MINIMAX_DATA_DIR` 的回退值                 | 未设置                                                    |
| `MINIMAX_PROFILE`                           | MiniMax Code profile                        | `default`                                                 |
| `VSCODE_COPILOT_SESSIONS_DIR`               | VS Code Copilot Chat 数据根目录（路径列表） | 系统配置目录下的 `Code/User` 与 `Code - Insiders/User`    |
| `DSH_SESSIONS_DIR`                          | DeepSeek Harness 数据根目录（路径列表）     | `$DSH_HOME` 或 `~/.dsh`                                   |
| `DSH_HOME`                                  | DeepSeek Harness 官方数据根目录（单路径）   | `~/.dsh`                                                  |
| `JETBRAINS_AIR_SESSIONS_DIR`                | JetBrains Air `acp` 根目录（路径列表）      | 系统本地数据目录与缓存目录下的 `JetBrains/<产品版本>/acp` |
| `WORKBUDDY_SESSIONS_DIR`                    | WorkBuddy 数据根目录列表，覆盖单路径变量    | `~/.workbuddy`、`~/.workbuddy-ai`                         |
| `WORKBUDDY_CONFIG_DIR`、`WORKBUDDY_HOME`    | WorkBuddy 单个数据根，前者优先              | 未设置时扫描两个版本                                      |
| `CODEBUDDY_SESSIONS_DIR`                    | CodeBuddy Code 会话根目录列表               | `~/.codebuddy`                                            |
| `CODEBUDDY_CONFIG_DIR`、`CODEBUDDY_HOME`    | CodeBuddy Code 数据根，前者优先             | `~/.codebuddy`                                            |
| `QODER_SESSIONS_DIR`                        | Qoder CLI 国际版会话根目录列表              | `~/.qoder`                                                |
| `QODER_CONFIG_DIR`                          | Qoder CLI 国际版数据根，优先于目录名        | `~/.qoder`                                                |
| `QODER_CONFIG_DIR_NAME`                     | Qoder CLI 国际版数据目录名                  | `.qoder`                                                  |
| `QODER_CLI_HOME`                            | Qoder CLI 国际版数据目录的父目录            | `~`                                                       |
| `QODERCN_SESSIONS_DIR`                      | Qoder CLI 国内版会话根目录列表              | `~/.qoder-cn`                                             |
| `QODERCN_CONFIG_DIR`                        | Qoder CLI 国内版数据根，优先于目录名        | `~/.qoder-cn`                                             |
| `QODERCN_CONFIG_DIR_NAME`                   | Qoder CLI 国内版数据目录名                  | `.qoder-cn`                                               |
| `QODERCN_CLI_HOME`                          | Qoder CLI 国内版数据目录的父目录            | `~`                                                       |
| `ANTIGRAVITY_SESSIONS_DIR`                  | Antigravity 数据根目录（路径列表）          | `~/.gemini/antigravity`、`~/.gemini/antigravity-cli`      |
| `SESSION_VIEWER_CACHE_DIR`                  | Rust SQLite 索引缓存目录                    | 系统用户缓存目录下的 `AllSessions`                        |
| `SESSION_VIEWER_DISABLE_CACHE`              | 设为 `1` 时禁用持久缓存                     | 未设置                                                    |
| `ALLSESSIONS_WORKSPACE_DB`                  | AllSessions 用户数据 SQLite 路径            | 系统应用数据目录                                          |

`*_SESSIONS_DIR` 变量支持配置多个路径，使用系统路径分隔符分隔：

- macOS / Linux：`:`
- Windows：`;`

例如：

```bash
CODEX_SESSIONS_DIR=~/.codex/sessions:~/backups/codex/sessions
```

路径支持将开头的 `~` 展开为用户主目录，从 Finder / Dock 启动应用、没有 shell 参与路径展开时同样有效。

未设置 AllSessions 专用变量时，Pi 和 Kimi 会继续使用各自的官方变量。

`XDG_DATA_HOME` 会影响 OpenCode、Kilo 的默认数据目录，非 Windows 平台的 Devin CLI 数据目录，以及 Linux 和 macOS 上迁移后的 Oh My Pi 数据目录。

`OPENCODE_DB` 遵循 OpenCode 自身的路径规则：绝对路径直接使用，相对路径基于 OpenCode 数据目录解析。

`KILO_DB` 同样支持绝对路径；相对路径基于 Kilo 数据目录解析。默认扫描正式通道的 `kilo.db`。

不存在的来源根目录会被自动跳过。同一类来源的多个根目录中如果出现相同会话 ID，只保留列表中靠前的记录，因此备份副本不会重复显示。

> [!NOTE]
> Codex Provider 可见性修复工具仅覆盖主 `CODEX_HOME` 下的会话目录，不包含额外配置的根目录。

## 隐私与安全

AllSessions 处理的是本地 AI 会话数据，其中可能包含：

- 提示词与回复
- 工具输出
- 源代码
- 工作目录
- Provider 标识
- 其他会话上下文

普通浏览、搜索和导出操作不会修改 Agent 的来源数据。

显式确认永久删除后，AllSessions 会先创建本地备份，再修改 Codex、Claude Code 或 Gemini CLI 的原始记录。

删除备份属于显式用户操作。新备份默认不加密。可在「设置 → 存储」开启「为新备份启用口令加密」，此后每次永久删除时需输入并确认本次备份口令。请妥善保管口令，忘记后将无法恢复该备份。

恢复时，在加密条目旁选择「解密归档」，选定保存目录并输入原口令。应用会输出校验通过的 TAR 归档。请在私有目录解包，参照 `manifest.json` 核对原始位置后手动恢复。解密后的归档与旧的未加密备份均包含敏感原始记录。

Codex Provider 维护工具同样只有在用户主动启用维护模式并确认执行后才会修改 Codex 数据。

Claude Cowork、Grok Build、Pi、Oh My Pi、Kimi Code CLI、MiniMax Code、OpenCode、Kilo、ZCode、Cursor、Devin、GitHub Copilot、Hermes Agent、VS Code Copilot Chat、DeepSeek Harness、JetBrains Air、WorkBuddy、CodeBuddy Code、Qoder IDE、Qoder Desktop、Qoder CLI 和 Antigravity 当前保持只读。它们的会话可以从 AllSessions 中本地移除，但删除原始记录需要在对应 Agent 中完成。

自定义名称、收藏、标签、备注、常用筛选以及本地归档 / 移除状态属于 AllSessions 自身的用户数据，独立保存在 `workspace.sqlite` 中。它们不会修改 Agent 的原始记录，也不会随着可重建的索引缓存一起清除。

在「设置 → 存储」可以导出或导入最多 16 MB 的工作台 JSON。迁移时请先配置来源并完成扫描。导入优先匹配完整会话键。会话键变化后，Codex 可按 UUID 匹配活动和归档会话，JetBrains Air 可按线程 ID 匹配不同项目目录下的会话。如果有多个候选，或 Air 使用短线程 ID，需要手动确认。预览会列出找不到对应会话的条目，导入时跳过这些条目。导入预览会显示有冲突的会话和筛选，可逐项保留本地或以导入为准。仅包含消息移除标记的条目只覆盖这些标记。跨键匹配时保留本地消息移除标记。导出文件中的备注、标识及筛选条件可能包含敏感内容或本地路径，请妥善保管。

实际导入前，应用会在工作台数据库所在目录创建一份 SQLite 备份，并在完成后显示路径。需要还原时，先完全退出应用（包括托盘进程），将当前数据库及同名 `-wal`、`-shm` 文件（如存在）一并移到安全位置，再复制备份到原数据库路径并启动应用。

### 导出与本地数据

导出脱敏功能默认关闭。

启用后，AllSessions 会移除已知的会话标识和常见本地路径模式，但自动脱敏不能保证覆盖所有敏感信息。

导出会话 JSON 或 Markdown 时，可以分页查看将要下载的文件，并切换脱敏检查路径和会话标识的处理结果。应用在本机检查常见凭据格式，列出命中的类型和行号。选择位置可跳到预览中的对应内容。请检查后再下载和分享。

在「设置 → 常规 → 自定义导出脱敏」中可逐行填写 Rust 正则表达式，保存前可用示例文本测试。启用后，规则按填写顺序将导出字符串中的非空匹配替换为 `[redacted]`，适用于已加载、完整和批量会话的 JSON 与 Markdown 导出。路径与会话标识的脱敏仍可在导出预览中切换。测试文本仅在内存中处理，编辑窗口关闭时清空。

> [!WARNING]
>
> - 分享导出文件、日志、截图或 issue 前，请人工检查并脱敏。
> - `workspace.sqlite`、索引缓存、删除备份和维护备份都应视为敏感本地数据。
> - 删除备份包含原始记录。未开启口令加密时，备份以明文保存。
> - 不要公开真实会话、数据库、缓存、备份、凭据或未经脱敏的本地路径。

AllSessions 不监听本地 HTTP 端口，前后端仅通过 Tauri IPC 和事件通信。

漏洞报告方式见 [SECURITY.md](./SECURITY.md)。

第三方 Rust 依赖及许可证信息见 [THIRD_PARTY_NOTICES.md](./THIRD_PARTY_NOTICES.md)。

## Codex Provider 维护

AllSessions 提供一个**默认关闭**的 Codex Provider 维护工具，用于预览第三方 Provider 历史的重新归属计划。

进入「工具」并开启维护模式后，可以先预览计划，再决定是否执行。

执行和回滚时：

- 检查 Codex App 是否已经退出
- 数据发生变化后使旧计划失效
- 写入前创建备份
- 回滚仅恢复 `model_provider` 字段，保留之后新增的数据

该功能不会修改 `config.toml`，也不会修改其他 Agent 的数据。

完整边界说明见 [Codex Provider 可见性修复](./docs/codex-provider-repair.zh-CN.md)。

## 开发

### 环境要求

- Node.js 26
- pnpm 12
- Rust stable
- 当前平台对应的 [Tauri 2 前置依赖](https://v2.tauri.app/start/prerequisites/)

Node.js 仅用于前端构建和发布脚本，不会进入安装包运行时。

### 启动开发环境

```bash
pnpm install
pnpm desktop:dev
```

桌面开发（`pnpm dev` / `pnpm desktop:dev`）通过 Vite 开发服务器加载界面。前端修改支持热更新，无需重启应用。

如果只需要在浏览器中预览界面：

```bash
pnpm web:dev
```

桌面 API 和本地会话加载仍然只能在 Tauri 应用中使用。

### 验证与构建

```bash
pnpm test
pnpm lint
pnpm build
cargo test --manifest-path src-tauri/Cargo.toml
pnpm licenses:check
pnpm release:build
```

### 项目结构

来源存储与统一契约：

```text
src-tauri/src/sessions.rs
```

各来源格式适配器：

```text
src-tauri/src/sessions/
```

其他核心模块：

```text
cache.rs        # 缓存
backend.rs      # Tauri 边界
maintenance.rs  # 维护操作
```

各来源的数据布局与可用操作见[会话来源兼容性](./docs/source-adapters.md)。

## 许可证

[Apache-2.0](./LICENSE)
