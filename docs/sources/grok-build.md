# Grok Build 来源说明

只读接入 xAI 官方 Grok Build 的本地会话，不连接云端 API，不启动 Grok 进程扫描。

- 默认根为 `~/.grok/sessions`；官方 `GROK_HOME` 替换 `.grok` 数据根。设置中的来源目录优先，其次为 `GROK_SESSIONS_DIR` 路径列表。显式根可指向 `.grok` 或其 `sessions`，扫描和监听限定在 `sessions` 内。
- 精确发现 `<编码后的工作目录>/<会话 id>/updates.jsonl`，不跟随符号链接。`chat_history.jsonl`、检查点和其他日志不作为重复会话。
- 读取 ACP `session/update` 和 xAI `_x.ai/session/update` 封装，兼容旧版未封装的 ACP 通知。展示历史以 `updates.jsonl` 为准，不用可能因压缩丢失历史的模型上下文。
- 按官方用户轮次规则处理 `rewind_marker`，撤回分支不进入正文和搜索；原始事件仍保留撤回记录。压缩检查点保留在原始事件中，不加载外置检查点正文。
- ACP 消息和工具结果中的内嵌图片可按需预览。图片地址指向会话目录内的本地文件时，也可直接预览。

恢复命令为 `grok --resume <id>`，在会话工作目录打开系统终端。自定义数据根需同时配置给 Grok；未执行真实终端恢复。

从同目录的 [usage.json](https://github.com/xai-org/grok-build/blob/main/crates/codegen/xai-grok-shell/src/session/usage_file.rs) 读取用量。逐轮明细与合计不一致时只保留会话合计，不分摊到具体日期。费用按模型单价估算，内置价格使用[短上下文价格](https://docs.x.ai/developers/pricing)，测试版采用优惠价，缓存写入按普通输入估算。长上下文、工具费用和账户折扣可能导致估算与账单不同。

不提供永久删除来源数据、云端会话下载、远程图片与外置终端日志加载。Grok 支持自定义模型和本地推理，因此仅有模型名称时 Provider 保持 `unknown`。

验证使用人工构造的官方格式样本，覆盖回放、工具失败、回退、搜索、元数据刷新、旧封装、子代理、只读限制与长会话截断。

核对版本固定为官方源码提交 `2bdd1d6a6369de0e8c68132ea4539e9abd9e14a8`：[会话指南](https://github.com/xai-org/grok-build/blob/2bdd1d6a6369de0e8c68132ea4539e9abd9e14a8/crates/codegen/xai-grok-pager/docs/user-guide/17-sessions.md)、[封装与回退规则](https://github.com/xai-org/grok-build/blob/2bdd1d6a6369de0e8c68132ea4539e9abd9e14a8/crates/codegen/xai-grok-shell/src/session/storage/mod.rs)、[工具回放](https://github.com/xai-org/grok-build/blob/2bdd1d6a6369de0e8c68132ea4539e9abd9e14a8/crates/codegen/xai-grok-shell/src/session/storage/replay.rs)、[摘要与可见性](https://github.com/xai-org/grok-build/blob/2bdd1d6a6369de0e8c68132ea4539e9abd9e14a8/crates/codegen/xai-grok-shell/src/session/persistence.rs)。
