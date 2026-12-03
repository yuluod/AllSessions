# 来源架构

AllSessions 的运行时实现位于 `src-tauri/src`。前端只消费统一 JSON 契约，不判断来源文件格式。

## 模块边界

只读 IPC 的取消与详情锁外解析边界见 [性能约定](performance.md)；来源适配器仍负责原始格式解析，前端不接触原始文件。

- `sessions.rs`：统一契约与核心类型（`Source`/`SourceFormat`/`StoredSession`/`SessionStore` 生命周期）；扫描、解析、查询、删除等实现按 `sessions/` 下子模块组织，并经 `sessions.rs` 再导出保持 `super::` 引用路径稳定。
- `sessions/roots.rs`：来源根目录的配置/环境变量/默认值三级回退、路径发现与监听根计算。
- `sessions/parse.rs`：通用摘要/详情分发、`ParseState` 归约、消息构造、首尾截断与详情缓存。
- `sessions/claude_legacy.rs`：旧版 Claude `sessions/*.json` 与 `history.jsonl` 解析。
- `sessions/claude_cowork.rs`：Cowork 本地任务发现、Claude 转录复用及 Desktop 元数据关联；来源只读。
- `sessions/scan.rs`：全量/增量元数据刷新与搜索索引重建。
- `sessions/query.rs`：列表、搜索计划（锁外全文查询）、搜索上下文与详情读取。
- `sessions/attachment.rs`：按详情定位信息回读单张内嵌或本地图片，校验记录指纹、媒体类型与体积上限。
- `sessions/mutation.rs`：永久删除、原子写回与备份路径。
- `sessions/stats.rs`：筛选 facets 与按 Agent/日期/来源统计。
- `sessions/helpers.rs`：文本截断、筛选、分页、统计聚合等跨模块小工具。
- `sessions/gemini.rs`：Gemini 日志流式扫描、逐文件摘要缓存、跨文件会话合并和按需详情解析。
- `sessions/pi.rs`：Pi JSONL 树的活动分支重建，以及消息、工具与扩展上下文归一化；Oh My Pi 来源（`sessions/roots.rs` 中独立声明）复用同一解析器，仅来源标签与根目录不同。
- `sessions/grok.rs`：Grok Build ACP 展示日志的只读回放、流式内容与工具更新归约、回退过滤及摘要元数据关联。
- `sessions/kimi.rs`：Kimi 新旧布局发现、旧版 `wire.jsonl` 解析、工作目录/标题关联和子 Agent 识别；`sessions/kimi/modern.rs` 归约新版 Wire 的消息位置与撤回关系，再读取有效正文。
- `sessions/opencode.rs`：OpenCode 最新正式版 SQLite 数据库的只读聚合、按需详情解析和 WAL 刷新。
- `sessions/opencode.rs` 同时解析 Kilo 正式通道的兼容 SQLite 投影；Kilo 使用独立来源键与数据库路径。
- `sessions/zcode.rs`：ZCode CLI SQLite 数据库的只读聚合、按需详情解析和 WAL 刷新；排除 subagent_child 会话。
- `sessions/cursor.rs`：Cursor `state.vscdb` 元数据/正文引用与 `agent-transcripts` JSONL 的只读解析。
- `sessions/devin.rs`：Devin 桌面版 ACP 消息库与 CLI `sessions.db` 聚合库的只读聚合、按需详情解析与刷新；结合 `state.vscdb` 会话索引补充标题与时间戳。
- `sessions/copilot.rs`：GitHub Copilot `events.jsonl` 事件流与相邻 `workspace.yaml` 元数据的只读解析；toolRequests 与 execution_start 去重，execution_complete 经 toolCallId 映射回工具名。
- `sessions/hermes.rs`：Hermes Agent `state.db` 聚合库（主库与 `profiles/*` 命名库）的只读聚合与按需详情解析；按现存列自适应查询，过滤 active=0 压缩归档行并排除委托子代理会话。
- `sessions/vscode_copilot.rs`：VS Code Copilot Chat 会话文件（平铺 `.json` 与 1.109 起 `.jsonl` 追加日志）的只读解析；`.jsonl` 逐条回放 set/push/delete，同 id 并存时取代 `.json`；连续正文片段与内联文件引用合并，空占位会话不进列表。
- `sessions/deepseek.rs`：DeepSeek Harness（`dsh`）会话目录的只读回放；每个 `session-<id>` 目录只取最新一代 `session[.vN].jsonl[.zstd]`，按魔数识别多帧压缩或原始 JSONL；注入上下文按合成消息归约，空占位会话不进列表。
- `sessions/jetbrains_air.rs`：JetBrains Air（IDE 内 ACP 工作区）线程 `events.jsonl` 的只读回放；按产品目录枚举 `acp` 根，流式正文、工具更新与逐轮用量归约，相邻 `summary.json`/`store.json` 参与复合指纹；空线程不进列表。
- `sessions/workbuddy.rs`：WorkBuddy 桌面版 `projects/<工作区>/<会话>.jsonl` 事件流的只读回放；`<user_query>` 标签提取真实提问、`reasoning` 思考、`function_call` 工具与逐次 `rawUsage` 用量归约，图片从 `blobs/` 内容寻址副本按需回读；空占位会话不进列表。
- `sessions/antigravity.rs`：Antigravity 桌面版/IDE（`~/.gemini/antigravity`）与 CLI（`~/.gemini/antigravity-cli`）的只读聚合；新版优先流式解析 `brain/<id>/.system_generated/logs/transcript_full.jsonl`（回退 `transcript.jsonl`）提取 `<USER_REQUEST>`、思考、工具调用与模型 token 用量，并结合 `conversation_summaries.db` 补充标题、工作区与父子关系；历史无转录会话回退 `conversations_fts` / `preview`，不触碰加密 `.pb`；空占位会话不进列表。
- `cache.rs`：以路径、文件大小和修改时间为指纹的 SQLite 摘要/搜索缓存；负责导入旧版 JSON 索引。
- `search.rs`：全文搜索索引连接，在会话锁之外执行耗时的全文查询。
- `workspace.rs`：`workspace.sqlite` 中的收藏、标签、备注、自定义名称（`display_name`，空串回退原始标题）、归档与软移除等工作区状态。
- `deletion_backup.rs`：永久删除前的会话备份与备份清理。
- `resume.rs`：按来源白名单构造命令在系统终端恢复会话，不接受前端传入的任意命令。
- `updater.rs`：应用更新检查与安装。
- `config.rs`：设置对话框持久化的应用配置（`AllSessions/config.json`），按来源覆盖根目录列表，优先级高于环境变量。
- `watcher.rs`：监听来源目录，去抖后刷新索引并发送 Tauri 事件；设置保存后通过 `rewatch` 重挂监听。
- `backend.rs`：前端唯一 IPC 边界，将稳定的请求契约路由到 Rust 领域模块。
- `maintenance.rs`：隔离的 Codex Provider 预览、写入、备份和字段级回滚。

## 来源职责

### 派生用量账本

统计、会话列表与搜索可共享 `activity_from`／`activity_to` 本地日期边界（含首尾）。消息归一化时构建最多 4096 天的 `activity.by_date`，保存每日消息数及工具／命令调用次数与最近时间；Gemini 跨文件归并时同步归并活动。范围内用量按 `usage.by_date` 计算，无法归属日期的用量不加入所选范围。未记录活动日期的来源仅按会话最近日期确定列表归属，指标覆盖情况独立显示。列表／搜索响应省略活动账本。

调用定位的消息索引保存独立 `activity_date`，排行跳转后只匹配所选范围内的调用。事件总数没有完整的逐日契约，指定范围时显示未知状态。

`GET /api/stats/sessions` 使用相同的来源／项目／活动范围及工作区可见性条件，按 `sort=recent`、`sort=tokens` 或 `sort=cost` 排序，复用列表的 `limit`／`cursor` 分页。每条仅返回会话标识、项目、来源、最近活动、范围内用量、估算成本及用户整理摘要；未知用量与无法计价的会话保留 null 并排在排序末尾。前端在进入统计页时按需读取，范围变更取消旧请求，分页失败保留已加载结果并提供重试。

摘要的 `usage` 保存已知用量、缓存读取／写入、逐日小计、未分配日期的用量，以及 `by_model` 按模型拆分（总量 + 逐日）。成本由查询侧使用 `config.json` 的 `model_prices` 和内置价格表按模型估算，缓存只保存用量。用户配置优先于内置价格，每张表内匹配最长的归一化前缀。每日成本用 `null` 表示当日用量无法计价，用 `0` 表示已计价用量估算为零。配置示例见 [自定义模型价格](../README.zh-CN.md#自定义模型价格)。Codex 累计快照按差值归属事件日期，累计值回退时保留最新总量并将无法还原的历史归入未分配用量。Claude 按响应 ID 去重；DeepSeek、Pi／Oh My Pi、OpenCode／Kilo 与 Gemini chats 使用各自用量事件。ZCode 的轮次聚合保留缓存读写，当前未取得日期的部分归入未分配用量。

日期桶最多 4096 个，超过上限仍保留总量，增加部分归入未分配用量。未知用量不参与缓存命中率分母。列表／搜索响应省略账本，统计接口按需聚合，账本随派生索引版本升级重建。

工具／命令排行仅计调用，附带涉及会话数及已记录的最近执行时间。排行通过 `exact_tool`／`command` 结构化搜索定位调用消息，命令字段从已识别的 shell 工具参数提取程序首词，不执行命令。消息索引独立保存程序名与调用标记，升级时仅重建派生索引。

会话详情可包含 `usage_events` 和 `usage_event_count`。Codex、Claude、DeepSeek、Pi／Oh My Pi 与 Gemini chats 在读取详情时重建最多最近 300 条有日期的非零用量事件，界面展示最近 30 条；累计快照使用差值，事件不序列化进摘要缓存。来源未记录用量时不推测请求次数。

文件操作的 `file_activity` 仅从已识别 Read/read_file、Write/write_file、Edit/edit_file/MultiEdit、grep/glob/search_files 等调用的路径参数生成，单次最多 32 个路径，每条路径最多 2048 字节；不解析 shell 命令推断文件修改。详情按当前显示消息汇总，最多展示 64 项并保留消息定位。

Edit/MultiEdit/Write 类调用在 `file_activity` 之外额外生成 `file_edit`：`{path, create, truncated, edits:[{old,new,truncated}]}`，其中 `edits` 最多 16 段、单段文本最多 16K 字符，超出打 `truncated` 标记。前端据此渲染单条消息的行级/词级 diff，并在会话分析里按路径聚合展示每个文件的增删行数。

列表与详情摘要在构建时采集源文件的修改时间 `file_mtime_ms`，供 `sessions-changed` 后判断是否重载正文。独立会话文件另提供 `session_write_ms`，这些时间均不写入摘要缓存。共享数据库和聚合日志无法从文件修改时间推断单条会话的写入时间。列表的 `sort=last_write` 按 `session_write_ms` 降序再分页，未知时间排在末尾。界面显示相对写入时间，并为 90 秒内写入的会话标记「最近写入」。

OpenCode／Kilo 与 ZCode 的工具 part 同时包含调用输入和最终结果。归一化消息保留原有展示，并以 `includes_tool_call` 标记其包含一次调用；排行和消息索引据此计数，命令及文件定位字段从该 part 的结构化 input 提取。

详情的 `related_sessions` 依据来源内明确的 `parent_session_id` 关联父子会话，最多返回 32 条并保留完整计数，父会话优先显示。本地已移除会话不返回；子代理可通过显式关系访问，列表的隐藏偏好保持独立。

每个来源实现必须：

- 只在声明目录内发现和监听文件，且不跟随符号链接越界。
- 将数据归一化为 `summary`、`conversation_messages` 和 `raw_events`。
- 摘要使用流式解析，不能把完整大会话装入内存。
- 搜索文本、详情消息、原始事件和详情缓存都必须有明确上限。
- 单个损坏文件不能阻止其他来源启动。
- 使用 `${source_kind}:${id}` 组合键避免跨来源 ID 冲突。

Kimi 官方迁移副本有明确的旧会话 ID，沿用 `kimi:<旧 id>` 工作区键以保留整理状态，摘要 `id` 保持新版真实 ID 供恢复使用；默认新版根优先。新版目录与标题取自会话级 `state.json`，目录缺失时取 `session_index.jsonl`，这两种元数据变更均触发全量刷新。详见 [Kimi 来源说明](./sources/kimi-code-cli.md)。

Gemini 的会话可能跨多个 `tmp/*/logs.json`，因此按 `sessionId` 聚合。每个日志文件只缓存有界摘要贡献，完整消息和原始事件在用户打开会话时重新流式读取，并应用与其他来源相同的首尾窗口。Kimi 以 `wire.jsonl` 作为会话事件流，但工作目录和标题分别来自根目录 `kimi.json` 与相邻 `state.json`；这两个元数据文件变化时必须重新解析摘要，不能只依赖 `wire.jsonl` 指纹缓存。OpenCode 的一份 `opencode.db` 包含多条会话，摘要通过批量查询聚合，详情按会话 ID 查询；`opencode.db`、`-wal` 或 `-shm` 变化时均全量刷新该聚合来源。

Pi、Oh My Pi、Kimi Code CLI、OpenCode、Kilo、ZCode、Grok Build 与 Claude Cowork 当前按只读来源接入。它们支持 AllSessions 工作区内的收藏、标签、备注、归档和软移除，但不生成 `_delete_ref`，后端也拒绝永久删除其原始会话或消息。Cursor、Devin、GitHub Copilot、Hermes Agent、VS Code Copilot Chat、DeepSeek Harness、JetBrains Air、WorkBuddy 与 Antigravity 同为只读来源。

Devin 来源同时覆盖桌面版与 CLI 两种布局：桌面版按会话拆分 `acp-messages/<uuid>.db` 消息库，摘要逐库聚合，标题与时间戳优先取 `globalStorage/state.vscdb` 索引；CLI 的 `sessions.db` 是单库聚合，`sessions` 表提供元数据，`message_nodes` 的消息森林按 `main_chain_id` 所在链重建。桌面版镜像的 CLI 会话（`acp/devin-cli/<slug>`）与 CLI 库记录按 slug 去重，`devin:<slug>` 键冲突时保留 CLI 记录。任一消息库、索引库或 `sessions.db` 变化时全量刷新该聚合来源。详细边界见 [Devin 来源说明](./sources/devin.md)。

OpenCode 当前只兼容最新正式版的 SQLite 格式，不扫描旧版 JSON 存储，也不读取开发频道的带频道名数据库。详细边界见 [OpenCode 来源说明](./sources/opencode.md)。

来源列表会保留尚不存在的声明目录，以便后续刷新发现新创建的数据；监听器会回溯到最近的现有父目录，但不会监听用户主目录或文件系统根。设置对话框保存根目录后会重建来源并重挂监听，无需重启。每个 Claude 根目录会同时注册 `projects` 与 `sessions` 布局；旧版 `history.jsonl` 只会在解析对应旧版会话详情时作为补充数据读取，它本身不是独立监听目标。

同一类来源可声明多个根。根列表按 `config.json` 设置（设置对话框实时生效）→ `*_SESSIONS_DIR` 环境变量（启动时读取一次，路径列表，支持 `~` 展开）→ 系统默认路径的顺序解析，逐来源独立判定。多根按声明顺序去重：同一物理文件只索引一次（归属首个前缀匹配的根）；相同 `${source_kind}:${id}` 出现在多个根时保留首个根的记录，`_key` 格式保持稳定以兼容前端已保存状态。

## 图片附件

图片正文统一保留 `[image]` 占位，base64 不进入 `conversation_messages[].text`、搜索文本或详情缓存。详情消息可额外携带 `attachments`，每项只有 `kind` 与 `locator`（JSONL 类来源使用行号、记录指纹与记录内路径；DeepSeek 使用行号、事件序号与路径；ZCode 使用 part id；Devin 使用 position/node_id 与块或图片下标），不复制图片数据。

前端在附件进入视口时调用 `POST /api/sessions/attachment`。后端按来源回读：JSONL 只读取定位行并校验指纹；ZCode 只读 part 记录并从 artifacts 目录取副本，副本缺失时才回退到原始路径；Devin 只查对应消息并取出指定图片块。各来源都只允许 PNG/JPEG/WebP/GIF，解码后上限 8 MB，拒绝 SVG；只读取会话自身的附件副本或内嵌数据，不加载远程 URL。原文变化或文件缺失时返回明确错误，不回退到过期内容。

当前覆盖：通用 JSONL（Claude Code、Codex）、Pi/Oh My Pi、Kimi、ZCode、Devin 桌面/CLI、DeepSeek Harness、JetBrains Air、WorkBuddy。

- ZCode 优先读取 `~/.zcode/cli/artifacts/<session>/` 下的 artifact 副本（data URL 文本或二进制图片），再回退到 part 记录的原始路径。
- Devin 桌面版按消息 `position`、CLI 按 `node_id` 定位图片块；CLI 正文里的 `[Image N: path]` 对应同一条消息的 `images` 数组，优先读取其中的 `base64_data`，缺失时才回退到 `source_path`。
- DeepSeek 优先读取 `~/.dsh/attachments/v1/objects/<xx>/<attachmentId>` 原件；原件缺失时用 `llm-deepseek/files-v3.json` 把附件 ID 映射到 `cache/attachments/request-images` 中的处理后副本。
- JetBrains Air 按 `contextItems`/`explicitContextItems` 内的记录路径定位图片项，只读取复制到线程 `attachments/` 下的 `storagePath` 副本，原始路径与远程 URL 不外读。
- WorkBuddy 按 `image_blob_ref` 块定位图片，只读取声明根 `blobs/<id 前两位>/` 下的内容寻址副本；只用记录内 `blob_path` 的文件名部分并校验 blob_id 前缀，不信任绝对路径。

Cursor、GitHub Copilot、VS Code Copilot、Claude Cowork 的本机数据已检查，没有图片内容；Gemini、Grok、OpenCode/Kilo、Hermes 尚未接入图片读取，仍只显示占位。后续接入时复用同一 `attachments` 契约与按需接口，不在详情里内联图片。

## 来源文档

各来源的数据布局与边界详见：

- [Codex](./sources/codex.md)
- [Claude Code](./sources/claude-code.md)
- [Claude Cowork](./sources/claude-cowork.md)
- [Gemini CLI](./sources/gemini-cli.md)
- [Pi](./sources/pi.md)
- [Oh My Pi](./sources/oh-my-pi.md)
- [Grok Build](./sources/grok-build.md)
- [Kimi Code CLI](./sources/kimi-code-cli.md)
- [OpenCode](./sources/opencode.md)
- [Kilo](./sources/kilo.md)
- [ZCode](./sources/zcode.md)
- [Cursor](./sources/cursor.md)
- [Devin](./sources/devin.md)
- [GitHub Copilot](./sources/copilot.md)
- [Hermes Agent](./sources/hermes.md)
- [VS Code Copilot Chat](./sources/vscode-copilot.md)
- [DeepSeek Harness](./sources/deepseek-harness.md)
- [JetBrains Air](./sources/jetbrains-air.md)
- [WorkBuddy](./sources/workbuddy.md)
- [Antigravity](./sources/antigravity.md)

Codex 的压缩 rollout、归档和删除边界见 [Codex 来源说明](./sources/codex.md)；Codex Provider 维护能力见 README 的 Codex Provider 章节。

历史兼容性快照见 [2026-10 来源兼容性核对](./source-compatibility-2026-10.md)，其中只覆盖当时已接入的来源。

## 增加新来源

1. 在 `configured_sources` 声明根目录、显示名称和格式；根来自路径列表环境变量时经 `sources_from_paths` 展开。
2. 添加精确发现规则与解析分支，复用统一消息/摘要工具。
3. 为元数据、消息、工具调用、损坏输入、大文件截断和 ID 冲突添加脱敏 Rust 测试。
4. 确认文件变化会刷新缓存并通过 `sessions-changed` 通知前端。
5. 更新 README 支持矩阵与 `docs/sources` 中的来源边界。

前端来源筛选来自 `facets.sources`，新增来源不应增加前端固定数组。
