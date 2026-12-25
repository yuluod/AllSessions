# Antigravity 来源说明

只读接入 Google Antigravity 桌面版 / IDE 与 Antigravity CLI（`agy`）的本地会话，不连接语言服务或云端 API，不解密或逆向内部加密轨迹文件。

- 默认根目录为 `~/.gemini/antigravity` 与 `~/.gemini/antigravity-cli`；设置中的来源目录优先，其次为 `ANTIGRAVITY_SESSIONS_DIR` 路径列表。同一会话 ID 跨多个根出现时，优先保留包含完整转录 JSONL 的记录，其次按根声明顺序保留首个根的记录。
- 两级只读数据源：
  - **新版完整转录（优先）**：`brain/<conversation-id>/.system_generated/logs/transcript_full.jsonl`（缺失时回退同目录 `transcript.jsonl`）。逐行流式解析 `USER_INPUT`（提取 `<USER_REQUEST>` 标签内的真实提问，纯系统注入块归入合成上下文）、`PLANNER_RESPONSE`（思考过程、回复正文、工具调用及模型 token 用量）与 `GENERIC`（按顺序配对工具调用结果），并解包 `tool_calls[].args` 中的嵌套 JSON 字符串以便识别文件路径与命令。
  - **索引库元数据与历史回退**：只读打开 `conversation_summaries.db`（WAL 模式）。新版会话复用其中的标题、工作区 URI（解码 `file://` 为本地路径）、时间戳与 `parent_conversation_id` / `nesting_depth`（识别子代理并支持父子会话关联）；没有 `transcript*.jsonl` 的历史会话从 `conversations_fts` 分块还原基础问答正文，无 FTS 表时（如部分 CLI 库）若有 `preview` 则保留摘要消息。
- 加密的 `conversations/*.pb` 与内部二进制 `conversations/<id>.db` 不参与解析；既无转录又无 FTS 正文与预览的空占位会话不进入列表。
- 文件监听覆盖 `conversation_summaries.db`（及 `-wal`，刻意排除 `-shm` 避免只读连接触发自我刷新）与 `brain/<id>/.system_generated/logs/transcript*.jsonl`，变更后触发刷新并通知前端；扫描与读取均不跟随符号链接。
- 新版转录中 `USER_INPUT.media` 引用的本地图片可在会话详情中预览，包括只有图片的消息。图片须仍保存在对应的 `brain/<conversation-id>` 目录内，每条消息最多显示 8 张，单张上限 8 MiB。远程图片只保留消息记录。仅有索引库正文的历史会话无法还原图片。
- 支持收藏、标签、备注、本地归档/移除、搜索、用量统计（新版转录）、导出与终端恢复。Antigravity CLI（`agy`）当前官方推荐 `agy --conversation <conversation_id>`（旧版 `--resume` 在探测到仅支持旧参数时自动兼容），桌面导入记录（Import）不支持 CLI 恢复。当前不提供永久删除原始数据。
