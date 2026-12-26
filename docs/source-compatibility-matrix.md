# 会话来源兼容性矩阵（27 类来源）

本文统一登记 `public/source-descriptors.js` 与 `src-tauri/src/config.rs` 中的 **27 个来源类型 / 22 个侧栏分组**，明确已验证版本与日期、默认根目录/Schema、能力边界、合成测试夹具位置以及待核实项。

> **口径说明**
> - 全部测试均基于脱敏合成夹具（synthetic fixtures）；未公开或未取得稳定契约的私有数据库不标记为“完全兼容”。
> - `docs/source-compatibility-2026-10.md` 仅为历史快照，不作为最新版覆盖证明。
> - 列中图例：`✓` 支持 / `△` 部分支持或受限于本地契约 / `✗` 不支持（只读来源的删除仅限应用内工作区移除）。

| 来源 ID | 显示名 | 侧栏分组 | 默认根目录 / Schema | 浏览/搜索 | 图片 | 统计 | 恢复 | 原件删除 | 已验证版本 / 核对日期 | 合成夹具 / 测试模块 | 证据边界与待核实项 |
| --- | --- | --- | --- | :---: | :---: | :---: | :---: | :---: | --- | --- | --- |
| `codex` | Codex | `codex` | `~/.codex/sessions`（JSONL / `.jsonl.zst` rollout） | ✓ | ✓ | ✓ | ✓ (`codex resume`) | ✓ | CLI 0.161.0 历史类型 · 2026-12 | `src-tauri/src/sessions/tests.rs` | 已覆盖 `.jsonl.zst`；fork / subagent 新型历史引用需随上游版本持续核实 |
| `codex_archived` | Codex Archived | `codex` | `~/.codex/archived_sessions`（JSONL / `.jsonl.zst`） | ✓ | ✓ | ✓ | ✓ (`codex resume`) | ✓ | 同 Codex · 2026-12 | `src-tauri/src/sessions/tests.rs` | 与主 Codex 共享解析器；归档目录结构按已验证布局 |
| `claude` (`claude_code`) | Claude Code | `claude` | `~/.claude/projects`（JSONL 转录） | ✓ | ✓ | ✓ | ✓ (`claude --resume` UUID / 自定义根绝对路径) | ✓ | CLI 2.1.285 文档核对 · 2026-12 | `src-tauri/src/sessions/tests.rs` / `resume.rs` | 自定义根支持绝对 `.jsonl` 路径恢复；新版全部新增事件类型待持续跟进 |
| `claude_cowork` | Claude Cowork | `claude_cowork` | 桌面本地 Cowork 目录（JSON/JSONL） | ✓ | △ | △ | ✗ | ✗ | 本地布局合成核对 · 2026-12 | `src-tauri/src/sessions/claude_cowork.rs` | 仅限本地落地会话；云端同步与未落地会话不在兼容范围内，私有变更待核实 |
| `gemini` | Gemini CLI | `gemini` | `~/.gemini/tmp/<hash>/chats/session-*.json[l]` 与 `logs.json` | ✓ | △ | ✓ | ✓ (`gemini --resume`) | ✗ | v0.61.0 `chatRecordingService.ts` · 2026-12 | `src-tauri/src/sessions/gemini.rs` | 已支持 `$set`/`$rewindTo` 回放与 chats 优先去重 |
| `antigravity` | Antigravity | `antigravity` | `~/.gemini/antigravity`、`~/.gemini/antigravity-cli`（`transcript*.jsonl` + `conversation_summaries.db`） | ✓ | ✓ | ✓ | △ (`agy --conversation` / 兼容旧 `--resume`) | ✗ | CLI 1.5.25 文档核对 · 2026-12 | `src-tauri/src/sessions/antigravity.rs` / `resume.rs` | 区分桌面 Import（不可恢复）与 CLI；加密 `.pb` 与内部二进制 `.db` 不解析 |
| `grok` | Grok Build | `grok` | Grok 本地会话目录（JSONL） | ✓ | △ | △ | ✓ (`grok --resume`) | ✗ | 合成夹具核对 · 2026-12 | `src-tauri/src/sessions/grok.rs` | 以上游公开格式与合成样本为准 |
| `pi` | Pi | `pi` | `~/.pi/agent/sessions`（JSONL v1–v3 树） | ✓ | △ | △ | ✓ (`pi --session`) | ✗ | v1.0.0 已核对；v1.11.0 兼容边界待实机复核 · 2026-12 | `src-tauri/src/sessions/pi.rs` | 树形 `id`/`parentId` 回溯；v1.11.0 若有新增消息块类型以合成回归为准 |
| `omp` | Oh My Pi | `omp` | `~/.omp/agent/sessions`（JSONL） | ✓ | △ | △ | ✓ (`omp --resume` / 自定义根 `--session-dir`) | ✗ | CLI 文档核对 · 2026-12 | `src-tauri/src/sessions/pi.rs` / `resume.rs` | 自定义根自动附加 `--session-dir`；profile 高级用法待进一步实机核实 |
| `kimi` | Kimi Code CLI | `kimi` | Kimi Wire 1.0–1.5 + 旧版存储 | ✓ | △ | ✓ | ✓ (`kimi --resume`) | ✗ | Wire 1.0–1.5 契约 · 2026-12 | `src-tauri/src/sessions/kimi.rs` | 支持迁移去重与回退；后续 Wire 升级按合成夹具跟进 |
| `opencode` | OpenCode | `opencode` | `~/.local/share/opencode/opencode.db`（`session/message/part` + `session_v2/session_message/session_part`） | ✓ | ✓ | ✓ | ✓ (`opencode --session`) | ✗ | v2.4.5 SQL Schema · 2026-12 | `src-tauri/src/sessions/opencode.rs` | 不兼容旧版 JSON 存储与开发频道库 |
| `kilo` | Kilo | `kilo` | `~/.local/share/kilo/kilo.db`（`session/message/part` + `session_message/session_part`） | ✓ | ✓ | ✓ | ✓ (`kilo --session` + `KILO_DB`) | ✗ | v7.11.3 `store.ts` 合成核对 · 2026-12 | `src-tauri/src/sessions/opencode.rs` / `resume.rs` | 支持双表并存去重与缺表诊断；不扫描旧 VS Code 扩展存储或开发频道库 |
| `zcode` | ZCode | `zcode` | `~/.zcode/cli`（SQLite 三表） | ✓ | △ | △ | ✓ (`zcode --resume`) | ✗ | 既有三表合成核对 · 2026-12 | `src-tauri/src/sessions/zcode.rs` | 公开 CLI 源码与发行版契约对应关系仍待核实 |
| `cursor` | Cursor | `cursor` | Cursor 本地 `state.vscdb`（SQLite） | ✓ | △ | △ | ✗ | ✗ | 桌面既有布局合成核对 · 2026-12 | `src-tauri/src/sessions/cursor.rs` | 官方未公开桌面数据库稳定契约，私有字段变更标记为待核实，不按 SDK NDJSON 扩大范围 |
| `devin` | Devin | `devin` | Devin CLI / 桌面本地数据库 | ✓ | △ | △ | △ (`devin --resume` 仅 CLI) | ✗ | CLI 3000.11.3 帮助核对 · 2026-12 | `src-tauri/src/sessions/devin.rs` | 桌面与 CLI 会话分开标识；私有桌面库结构演进待核实 |
| `copilot` | GitHub Copilot | `copilot` | `~/.copilot/session-state/<id>/events.jsonl` | ✓ | △ | △ | ✓ (`COPILOT_HOME` + `copilot --resume`) | ✗ | 官方 CLI 配置参考 · 2026-12 | `src-tauri/src/sessions/copilot.rs` / `resume.rs` | 仅标准 `session-state/<id>/events.jsonl` 开放恢复 |
| `hermes` | Hermes Agent | `hermes` | `~/.hermes/state.db` 与 `profiles/<name>/state.db` | ✓ | △ | ✓ | ✓ (`hermes -p <profile> --resume`) | ✗ | v1.1.0 profile 规则核对 · 2026-12 | `src-tauri/src/sessions/hermes.rs` / `resume.rs` | 显式 `-p default` 防 sticky profile 串库；非默认环境只读不可恢复 |
| `minimax_code` | MiniMax Code | `minimax_code` | `~/.minimax/v2/sqlite/runtime-state.sqlite` | ✓ | ✓ | ✗ | ✓ (`mcode --session`) | ✗ | `@minimax-ai/code@0.8.5` 合成核对；npm 后续版待复核 · 2026-12 | `src-tauri/src/sessions/minimax_code.rs` | 仅 V2 本地展示库；旧版存储、云端与 Token 用量未纳入 |
| `factory_droid` | Factory Droid | `factory_droid` | `~/.factory/sessions/<project>/<session-id>.jsonl` | ✓ | ✗ | ✗ | △ (`droid --resume` 仅本地有转录会话) | ✗ | 合成夹具首版 · 2026-12 | `src-tauri/src/sessions/factory_droid.rs` / `resume.rs` | 白名单字段隔离认证 settings；远端/云端无本地转录会话不支持恢复，local-first 无网络 |
| `vscode_copilot` | VS Code Copilot Chat | `copilot` | VS Code `chatSessions` / `emptyWindowChatSessions`（JSON/JSONL 操作日志） | ✓ | △ | △ | ✗ | ✗ | VS Code 主分支 `chatSessionStore.ts` · 2026-12 | `src-tauri/src/sessions/vscode_copilot.rs` | 内部操作日志新增响应类型随 VS Code 演进待持续核实 |
| `deepseek` | DeepSeek Harness | `deepseek` | `~/.dsh/sessions/<ws>/<id>/session[.vN].jsonl[.zstd]` | ✓ | ✓ | ✓ | △ (`dsh tui --resume` + `DSH_HOME`) | ✗ | `dsh` 0.2.2-rc.5 + 新版 `developer/message` & `surfaceOp` 合成核对 · 2026-12 | `src-tauri/src/sessions/deepseek.rs` / `resume.rs` | 开发者预览协议；未知事件保留在原始事件流，恢复需本机安装 `dsh` 且存在 `tui` profile |
| `jetbrains_air` | JetBrains Air | `jetbrains_air` | `<JetBrains>/<产品>/acp` | ✓ | △ | △ | ✗ | ✗ | 本地 ACP 布局合成核对 · 2026-12 | `src-tauri/src/sessions/jetbrains_air.rs` | 私有 IDE 内部契约未公开，后续版本变更标记为待核实 |
| `workbuddy` | WorkBuddy | `workbuddy` | WorkBuddy 本地会话目录 | ✓ | △ | △ | ✗ | ✗ | 本地布局合成核对 · 2026-12 | `src-tauri/src/sessions/workbuddy.rs` | 含 `workbuddy` / `workbuddy_ai`；私有桌面格式变更待核实 |
| `codebuddy` | CodeBuddy Code | `codebuddy` | CodeBuddy CLI 本地目录 | ✓ | △ | △ | ✓ (`codebuddy --resume`) | ✗ | CLI 合成核对 · 2026-12 | `src-tauri/src/sessions/workbuddy.rs` / `resume.rs` | 仅限已验证 CLI 布局；CodeBuddy native/GUI 私有库未获契约，标记为待核实 |
| `qoder` | Qoder CLI | `qoder` | `~/.qoder/projects/<slug>/<id>.jsonl` | ✓ | △ | △ | ✓ (`qoder --config-dir ... --resume`) | ✗ | CLI 合成核对 · 2026-12 | `src-tauri/src/resume.rs` / `sessions/roots.rs` | 新版 `qoder` 自动带 `--config-dir`，旧别名 `qodercli` 仅默认根兜底 |
| `qoder_cn` | Qoder CLI CN | `qoder` | `~/.qoder-cn/projects/<slug>/<id>.jsonl` | ✓ | △ | △ | ✓ (`qoder --config-dir` / `qoderclicn --resume`) | ✗ | CLI CN 合成核对 · 2026-12 | `src-tauri/src/resume.rs` / `sessions/roots.rs` | 同 Qoder CLI 契约 |
| `qoder_ide` | Qoder IDE | `qoder` | Qoder IDE 本地数据库 | ✓ | △ | △ | ✗ | ✗ | 本地布局合成核对 · 2026-12 | `src-tauri/src/sessions/qoder_db.rs` | GUI 私有数据库无公开契约，升级兼容性待核实 |
| `qoder_desktop` | Qoder Desktop | `qoder` | Qoder Desktop 本地数据库 | ✓ | △ | △ | ✗ | ✗ | 本地布局合成核对 · 2026-12 | `src-tauri/src/sessions/qoder_db.rs` | GUI 私有数据库无公开契约，升级兼容性待核实 |
