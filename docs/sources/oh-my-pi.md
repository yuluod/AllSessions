# Oh My Pi 来源说明

只读接入 Oh My Pi（`omp`，[can1357/oh-my-pi](https://github.com/can1357/oh-my-pi)）的本地会话。Oh My Pi 是 Pi 的 fork，会话仍为 Pi 的 JSONL 树格式，因此解析复用 `sessions/pi.rs`，仅来源标签（`omp` / "Oh My Pi"）、默认根目录与恢复命令不同。默认根目录 `~/.omp/agent/sessions`；设置中的来源目录、`OMP_SESSIONS_DIR` 或 `OMP_AGENT_DIR`（取其 `sessions` 子目录）可覆盖。

- 会话文件为按工作目录分层的 JSONL（`<时间戳>_<sessionId>.jsonl`），条目以 `id`/`parentId` 成树；从最后活动叶节点回溯重建当前分支，废弃分支不展示。

## 边界

- 恢复会话使用 `omp --resume <id>`（依据上游 CLI Args 定义；未在真实安装上验证）。`--resume` 不带参数时打开 omp 的交互选择器，AllSessions 不使用该形态。
- 自动发现 `~/.omp/profiles/<name>/agent/sessions`。`PI_CONFIG_DIR` 可指定 home 下的 Oh My Pi 配置目录名。在 Linux 与 macOS 上同时检查 `$XDG_DATA_HOME/omp/sessions` 和 `$XDG_DATA_HOME/omp/profiles/<name>/sessions`。`PI_CODING_AGENT_DIR` 指向 `.omp`、`PI_CONFIG_DIR` 所指定的配置目录之下，或目录中有 OMP 的 `agent.db` 时，会自动归入 Oh My Pi。其他自定义的 Oh My Pi 目录可用 `OMP_AGENT_DIR` 明确指定。恢复命名配置时使用 `omp --profile <name> --session-dir <目录> --resume <id>`。无法确定配置的自定义目录不提供自动恢复。

## 兼容性注意事项

- 默认配置保留 `omp:<id>`，命名配置使用 `omp:<profile>:<id>`，恢复时仍向 CLI 传入原始 ID。旧键未记录配置归属，历史收藏、备注和隐藏状态不会自动转移到命名配置。

- Oh My Pi 对会话头有扩展字段（如 `parentSession`、`providerPromptCacheKey`），子代理记录存放在会话旁的 artifacts 目录；这些属于 Pi 格式的超集，未知字段与条目类型由解析器兜底保留在原始事件中，子代理会话文件本身不会被单独索引。
- 解析基于合成 JSONL 与 Pi 既有测试覆盖，未针对真实 omp 会话执行端到端验证；格式出现不兼容时以解析失败明确呈现，不静默丢弃。

官方会话格式参考：<https://github.com/can1357/oh-my-pi/blob/main/docs/session-operations-export-share-fork-resume.md>
