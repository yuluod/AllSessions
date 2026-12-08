# Codex 来源说明

接入 Codex 本地 rollout 会话。默认根目录为 `~/.codex/sessions`，归档来源为 `~/.codex/archived_sessions`；`CODEX_HOME`、`CODEX_SESSIONS_DIR`（路径列表）和 `CODEX_ARCHIVED_SESSIONS_DIR`（路径列表）可覆盖。

- 会话文件为按日期分层的 `rollout-*.jsonl`。历史转录的 `.jsonl.zst` 副本按 zstd 流式读取，同名时优先未压缩文件。同一来源根中带独立 rollout ID 的后续转录按文件时间戳选取。
- 旧转录的 `thread_rolled_back` 会从会话正文、搜索和会话导出中移除已回退的轮次。原始事件仍可查看，用量继续按已执行的请求统计。新版转录读取 `item_completed` 中的用户消息、助手消息、计划和推理摘要，以及 `token_usage_record` 的累计用量。
- 分页转录按 `session_meta.history_base` 指定的 rollout、解压后字节边界和排他序号重建保留的前缀，再读取当前转录。前缀可能位于归档目录。前缀文件缺失或边界校验失败时，详情会提示，并显示仍可读取的记录。
- 归档来源使用独立的 `codex_archived` 标识，支持浏览、搜索和永久删除归档会话；不会移动文件或恢复归档状态。普通与归档来源都支持实时刷新、全文搜索、图片附件和终端恢复 `codex resume <id>`。
- 永久删除会话前会备份对应 rollout，以及同一来源根内经过会话 ID 校验的后续转录和压缩副本。其他会话仍引用其中的历史前缀时，永久删除会被拦截。分页转录、包含回退记录的会话和压缩会话仅支持从 AllSessions 本地移除单条消息。

核对依据：[Codex 0.174.0 回退边界](https://github.com/openai/codex/blob/rust-v0.174.0/codex-rs/thread-store/src/local/rollout_migration/rollback.rs)、[转录协议](https://github.com/openai/codex/blob/rust-v0.174.0/codex-rs/protocol/src/protocol.rs)。
