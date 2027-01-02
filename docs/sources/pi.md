# Pi 来源说明

只读接入 Pi 本地会话记录，根据官方 Session File Format 独立解析。默认根目录 `~/.pi/agent/sessions`；设置中的来源目录、`PI_SESSIONS_DIR` 或 Pi 官方的 `PI_CODING_AGENT_SESSION_DIR` / `PI_CODING_AGENT_DIR` 可覆盖。

- 会话文件为目录下 JSONL（v1-v3），条目以 `id`/`parentId` 成树；从最后活动叶节点回溯重建当前分支，废弃分支不展示。

## 不支持

永久删除原始数据。恢复会话使用 `pi --session <id>`；`--resume` 仅打开 Pi 的交互选择器，不接受目标会话 ID。自定义目录使用 `pi --session <绝对文件路径>`。用量按当前分支的助手消息、独立用量、压缩和分支摘要统计。

## Pi 1.0.0 兼容性核对与后续版本状态

- 依据官方 `v1.0.0` 标签核对：目录及 JSONL v3 的 `id` / `parentId` 树结构未变，无需迁移来源数据。
- 验证采用依据官方格式构造的合成 JSONL 与命令生成测试，未执行真实 Pi 终端恢复。
- `v1.11.0` 及后续版本的完整实机兼容状态待核实，如有新增事件类型或命令变更请通过 [Source compatibility 模板](../../.github/ISSUE_TEMPLATE/source_compatibility.yml) 提交脱敏样本。

版本固定参考：[1.0.0 发布说明](https://github.com/earendil-works/pi/releases/tag/v1.0.0)、[会话格式](https://github.com/earendil-works/pi/blob/v1.0.0/packages/coding-agent/docs/session-format.md)、[消息类型](https://github.com/earendil-works/pi/blob/v1.0.0/packages/coding-agent/docs/message-types.md)、[命令行参数](https://github.com/earendil-works/pi/blob/v1.0.0/packages/coding-agent/src/cli/args.ts)。

官方格式参考：<https://github.com/earendil-works/pi/blob/main/packages/coding-agent/docs/session-format.md>
