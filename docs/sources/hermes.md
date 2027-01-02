# Hermes Agent 来源说明

只读接入 Nous Research [Hermes Agent](https://hermes-agent.nousresearch.com/) 的本地会话记录。默认数据根：macOS/Linux 为 `~/.hermes`，Windows 为 `%LOCALAPPDATA%\hermes`（即 Hermes 官方的 `get_hermes_home()` 平台默认值）；设置中的来源目录或 `HERMES_SESSIONS_DIR` 可覆盖，`HERMES_HOME` 遵循 Hermes 自身的解析规则（官方变量，优先级高于平台默认）。

- 每个数据根解析为多个 `state.db` 聚合库：主库 `<root>/state.db`，命名 profile 各自的 `<root>/profiles/<name>/state.db`；root 也可以直接指向某个 `state.db` 文件。库文件不存在（如刚安装）时静默跳过。
- 适配 Hermes v0.23.6 的 schema 34、旧库列集与 v1.1.0 迁移后的 schema 35（该迁移无表结构变更，仅回填委托会话的 lineage 归属标记）。同一会话中的活跃与压缩消息进入正文、搜索和导出。同一条消息在多个压缩代际中出现时只显示一份，即使副本的显示位置不同。最新副本已撤回时，旧副本也会隐藏。跨库及跨会话的压缩链仍按各条会话展示。
- 命名 profile 是独立数据目录：会话列表携带来源 profile，profile 之间及与主库的同名会话 ID 相互独立。
- 按会话读取可选的输入、输出和缓存读写列，旧库缺列时不推测用量。会话合计没有逐次调用时间，计入未分配日期的用量。Unix 复制和启动恢复命令均显式设置 `HERMES_HOME`。

- 单条会话的用量字段为负数或类型错误时，仅跳过该会话的用量统计并报告诊断，正文和其他会话仍可读取。

## 不支持

永久删除原始数据。位于默认数据环境（`HERMES_HOME` 或平台默认目录）中的库可通过 `hermes -p default --resume <session-id>`（避免跟随 sticky active_profile） 恢复，命名 profile 会话使用官方 wrapper 参数 `hermes -p <profile> --resume <session-id>`；设置覆盖指向其他位置、root 直接指向库文件等非默认环境的库不提供终端恢复（CLI 会连接默认环境的另一套数据），界面上会说明原因。
