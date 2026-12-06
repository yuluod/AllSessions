# WorkBuddy 来源说明

只读接入腾讯 WorkBuddy 桌面版（AI 办公智能体，与 CodeBuddy 同底座）的本地会话，不连接云端 API，不启动 WorkBuddy 进程。

- 默认根为 `~/.workbuddy`；官方 `WORKBUDDY_HOME` 替换数据根。设置中的来源目录优先，其次为 `WORKBUDDY_SESSIONS_DIR` 路径列表。显式根可指向 `~/.workbuddy` 或其 `projects` 子目录，扫描和监听限定在 `projects` 内。
- 会话布局为 `projects/<工作区 slug>/<会话 id>.jsonl`，会话 ID 即文件名。精确发现两层结构，不跟随符号链接；相邻的 `<会话 id>.file-rollback.ndjson`（文件快照引用）、`traces/` 下的 OTel 追踪日志以及 `workbuddy.db` 索引库都不是会话事件流，不参与解析。正文 JSONL 自足，不读取 `workbuddy.db`（该库是客户端索引层，社区报告过索引缺失但正文存在的"孤儿会话"；以正文为准可避免漏扫）。
- 图片不写入事件行：正文块 `image_blob_ref` 携带 `blob_id`（sha256）与 `blob_path`，正文保留 `[image]` 占位。按需回读时按行号与记录指纹校验后，只取 `blob_path` 的文件名部分并以 blob_id 前缀约束，从声明根的 `blobs/<id 前两位>/<sha256>.<扩展名>` 内容寻址副本读取；不信任记录中的绝对路径，副本缺失或指纹变化时返回明确错误。

WorkBuddy 为桌面应用，没有命令行恢复入口，本来源不提供恢复命令。

不提供永久删除来源数据、读取 `workbuddy.db` 的用户自定义标题（`custom_title`）、`traces/` 追踪数据或云端会话。WorkBuddy 处于快速迭代阶段，事件格式可能随版本调整；无法识别的行保留在原始事件中，不影响已知事件的归一化。
