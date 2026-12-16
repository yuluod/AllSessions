# AllSessions MCP 试版

本机 Agent 可以通过 MCP 搜索 AllSessions 已收录的历史会话，再按引用取回原文。

## 从桌面应用接入

在 AllSessions 侧边栏打开「MCP」，点击「启动服务」即可复用桌面端的会话索引。桌面服务覆盖所有已收录的项目，默认检索包含今天在内的最近 7 天。也可以选择最近 30 天，或指定开始和结束日期（含首尾）。按本机日期筛选会话活动和消息，引用回读也遵守所选范围。

在下方选择 Agent，默认使用它支持的用户级配置。切换到「指定项目」后，选择要写入 Agent 配置的目录。探测到会话数据或用户级配置的 Agent 可以选择。所选项目中已经启用 AllSessions 的 Agent 也可以管理。其余 Agent 会显示为不可选，悬停可查看原因。未探测到任何 Agent 时，所有 Agent 均可选择。

Agent 名称旁的复选框显示当前范围的配置状态。勾选会添加服务器，取消勾选会移除对应的条目。点击名称可查看配置和接入说明。标记为「手动」的 Agent 按页面提示接入。修改后，在 Agent 里刷新 MCP 或重新打开会话。

「全部勾选」和「取消全部勾选」只作用于当前范围内可选且可自动写入配置的 Agent，实际写入范围与界面计数一致。指定项目时，只处理所选目录。遇到冲突或不可写的配置会列出对应的 Agent，其他配置仍会处理。

新增的用户级直写使用 Claude Code 的 `~/.claude.json`、Grok Build 的 `~/.grok/config.toml`、Oh My Pi 的 `~/.omp/agent/mcp.json`、Kilo CLI 的 `~/.config/kilo/kilo.json`、Devin CLI 的 `~/.config/devin/mcp_config.json` 和 GitHub Copilot CLI 的 `~/.copilot/mcp-config.json`。启用项目级配置后，Agent 仍会按自身规则要求项目或 MCP 服务器信任。

Antigravity CLI 支持从用户配置 `~/.gemini/config/mcp_config.json` 和项目配置 `.agents/mcp_config.json` 勾选或移除服务。ZCode 分别写入 `~/.zcode/cli/config.json` 和项目 `.zcode/config.json`。如果当前范围正在使用已有的 `.agents/mcp.json` 兼容配置，AllSessions 会沿用该文件，保留其他服务器。

以下客户端使用 `mcpServers.allsessions`，传输类型为 `http`。表中列出默认路径，项目路径相对于所选目录。

| 客户端                   | 用户配置                    | 项目配置          |
| ------------------------ | --------------------------- | ----------------- |
| CodeBuddy Code           | `~/.codebuddy/.mcp.json`    | `.mcp.json`       |
| Qoder CLI、Qoder Desktop | `~/.qoder/settings.json`    | `.mcp.json`       |
| Qoder CLI CN             | `~/.qoder-cn/settings.json` | `.mcp.json`       |
| Qoder IDE                | `~/.qoder/mcp.json`         | `.qoder/mcp.json` |
| WorkBuddy                | `~/.workbuddy/mcp.json`     | 仅用户级          |
| WorkBuddy AI             | `~/.workbuddy-ai/mcp.json`  | 仅用户级          |

CodeBuddy Code 优先使用已有的 `.mcp.json`，其次使用同目录的 `mcp.json`，用户级还会查找旧版 `~/.codebuddy.json`。其他客户端创建项目根目录的 `.mcp.json` 后，CodeBuddy 也会优先读取它。请留意共享提示，移除同一个条目会影响所有读取该文件的客户端。

[Qoder CLI 的作用域说明](https://docs.qoder.com/cli/mcp-servers)还列出了本地私有项目配置。AllSessions 仅提供用户和共享项目两种范围。上述新增客户端依据公开发行包和合成文件验证，未实机连接。

DeepSeek Harness 的全局勾选更新 `$DSH_HOME/cordis.patch.yml`，默认是 `~/.dsh/cordis.patch.yml`。该配置需要 `dsh-mcp-client` 插件。指定项目可使用下方的 `--patch` 示例。

自动写入 JSON 配置时会重新排版并按键名排序。需要保留原有排版和键序时，可以复制页面提供的配置并手动合并。

所有客户端共用一个本机地址。修改检索时间需要先停止服务，选好范围后重新启动。退出 AllSessions 时服务停止。桌面端的 stdio 桥接使用应用可执行文件与 `--mcp-connect 41738`，页面会生成当前安装对应的配置。

## 从命令行试用

```sh
cargo build --manifest-path src-tauri/Cargo.toml --locked --features mcp-prototype --example allsessions-mcp
```

启动一次服务，为这次试用指定要检索的项目目录。保持这个进程运行，由各 Agent 连接同一个地址。

```sh
./src-tauri/target/debug/examples/allsessions-mcp --project /绝对路径/要检索的项目
```

在支持 Streamable HTTP 的 MCP 客户端中填写 `http://127.0.0.1:41738/mcp`。下面列出各客户端的配置入口，路径相对于使用该 Agent 的项目。命令和配置字段按文档或本机命令帮助核对，实际工具调用的测试范围见下文。

| 客户端               | 填写同一个 HTTP 地址的方式                                                                                                                                                                                                                                                              |
| -------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Codex CLI            | `codex mcp add allsessions --url <URL>`                                                                                                                                                                                                                                                 |
| Claude Code          | `claude mcp add --transport http allsessions <URL>`                                                                                                                                                                                                                                     |
| Gemini CLI           | `gemini mcp add --transport http allsessions <URL>`。[文档](https://github.com/google-gemini/gemini-cli/blob/main/docs/tools/mcp-server.md)                                                                                                                                             |
| Antigravity CLI      | `agy mcp add --type http allsessions <URL>`                                                                                                                                                                                                                                             |
| Grok Build           | `grok mcp add --transport http allsessions <URL>`。[文档](https://github.com/xai-org/grok-build/blob/main/crates/codegen/xai-grok-pager/docs/user-guide/07-mcp-servers.md)                                                                                                              |
| Pi                   | 支持内置 MCP 的版本执行 `pi mcp add allsessions --url <URL>`，加 `--local` 写入当前项目的 `.pi/mcp.json`。Pi 只读取受信任项目的 MCP 配置。[文档](https://github.com/earendil-works/pi/blob/main/packages/coding-agent/docs/mcp.md)                                                      |
| Oh My Pi             | `.omp/mcp.json` 使用下方 `mcpServers` 示例。[文档](https://omp.sh/docs/mcp)                                                                                                                                                                                                             |
| Kimi Code CLI        | 在 `/mcp-config` 添加 HTTP 服务器，或在 `.kimi-code/mcp.json` 的 `mcpServers.allsessions` 填写 `url`。[文档](https://moonshotai.github.io/kimi-code/en/customization/mcp.html)                                                                                                          |
| MiniMax Code         | 用户级写入 profile 的 `mcp.json`，默认位于 `~/.minimax/mcp.json`。项目级使用主工作目录的 `.mcp.json`。两者都可用下方 `mcpServers` 示例，并通过 `/mcp` 查看。[文档](https://github.com/MiniMax-AI/minimax-code/blob/main/docs/examples.md#5-connect-an-authenticated-project-mcp-server) |
| OpenCode             | `opencode.json` 使用下方 `mcp` 示例。[文档](https://opencode.ai/docs/mcp-servers/)                                                                                                                                                                                                      |
| Kilo                 | `kilo.json` 使用下方 `mcp` 示例。[文档](https://kilo.ai/docs/automate/mcp/using-in-cli)                                                                                                                                                                                                 |
| ZCode                | 可在 MCP 设置添加 HTTP 服务器，或在对应作用域的 ZCode 配置文件下填写 `mcp.servers.allsessions`。[文档](https://zcode.z.ai/docs/mcp-services)                                                                                                                                            |
| Cursor               | `.cursor/mcp.json` 的 `mcpServers.allsessions` 填写 `url`，可用 `cursor-agent mcp list` 查看。[文档](https://cursor.com/docs/context/mcp)                                                                                                                                               |
| Devin CLI            | `devin mcp add --transport http allsessions <URL>`，适用于运行在本机的 Devin CLI。                                                                                                                                                                                                      |
| GitHub Copilot CLI   | `copilot mcp add --transport http allsessions <URL>`。[文档](https://docs.github.com/en/copilot/how-tos/copilot-cli/customize-copilot/add-mcp-servers)                                                                                                                                  |
| Hermes Agent         | `hermes mcp add allsessions --url <URL>`。[文档](https://hermes-agent.nousresearch.com/docs/user-guide/features/mcp)                                                                                                                                                                    |
| VS Code Copilot Chat | 用 `MCP: Add Server` 选择 HTTP，也可在 `.vscode/mcp.json` 的 `servers.allsessions` 填写 `type: "http"` 和 `url`。[文档](https://code.visualstudio.com/docs/copilot/customization/mcp-servers)                                                                                           |
| DeepSeek Harness     | 使用官方 `dsh-mcp-client` 插件，在 Cordis overlay 中填写 HTTP 地址，配置见下方。[文档](https://deepseek-harness.github.io/deepseek-harness/guide/mcp-memory.html)                                                                                                                       |
| JetBrains Air        | 本机 IDE 的 `AI → Air → MCP Servers → Edit MCPs` 打开 `mcp.json`，在 `mcpServers.allsessions` 填写 `url`。是否能调用取决于所选 Agent 支持的传输。[文档](https://www.jetbrains.com/help/air/air-in-ides-extend-agent-capabilities.html)                                                  |

Oh My Pi 和 MiniMax Code 可使用下方 `mcpServers` 示例：

```json
{
  "mcpServers": {
    "allsessions": { "type": "http", "url": "http://127.0.0.1:41738/mcp" }
  }
}
```

OpenCode／Kilo 的 `mcp` 示例：

```json
{
  "mcp": {
    "allsessions": { "type": "remote", "url": "http://127.0.0.1:41738/mcp" }
  }
}
```

DeepSeek Harness 的 Cordis overlay 示例，可保存为 `allsessions.cordis.yml` 并通过 `dsh web --patch ./allsessions.cordis.yml` 加载：

```yaml
- insert:
    - id: allsessions-mcp
      name: "@deepseek-ai/dsh-mcp-client"
      config:
        serverName: allsessions
        transport: streamable-http
        url: http://127.0.0.1:41738/mcp
```

| 其他会话来源  | 客户端接入情况                                                                          |
| ------------- | --------------------------------------------------------------------------------------- |
| Codex 归档    | 与 Codex 共用客户端配置。                                                               |
| Claude Cowork | 待验证 Cowork 模式能否连接本机地址。云端执行环境中的 `127.0.0.1` 指向云端进程所在机器。 |

仅支持 `stdio` 的本机客户端可以使用桥接。把构建产物的绝对路径设为启动命令，参数填 `--connect 41738`。桥接进程将请求发给已启动的 HTTP 服务，共用现有索引。服务暂时不可用时，当次调用会报错，服务恢复后可继续使用同一个桥接进程。例如，客户端使用 `mcpServers` 格式时：

```json
{
  "mcpServers": {
    "allsessions": {
      "command": "/绝对路径/AllSessions/src-tauri/target/debug/examples/allsessions-mcp",
      "args": ["--connect", "41738"]
    }
  }
}
```

## 检索和索引

连接成功后可以问：「用 AllSessions 找一下这个项目的 Claude Code 会话里如何处理过登录超时，读取命中消息附近的内容，并给出原文引用。」

- `list_sessions` 返回最近可见会话。
- `search_sessions` 在用户和助手消息中做关键词搜索，返回片段和引用。可指定 `source`，例如 `codex`、`claude_code` 或 `minimax_code`。
- `get_session_context` 接收搜索返回的完整 `citation`，包括消息内的命中位置。长消息会围绕命中位置截取，同时返回附近最多四条可见消息。索引更新后，失效引用需重新搜索。

工具响应的 `scanning` 为 `true` 时，索引尚在扫描或构建，结果可能不完整。等索引完成后可重试。桌面索引构建失败时，工具会返回错误，具体原因可在 AllSessions 中查看。

服务只监听 `127.0.0.1`。端口冲突时可加 `--port <端口>`，并同步更新客户端地址和桥接端口。单进程的独立 `stdio` 模式仍可通过 `--project <项目绝对路径> --stdio` 启动，适用于单独试用。

如果收到 HTTP 403，请检查客户端地址是否使用 `http://127.0.0.1:<端口>/mcp`。服务严格校验 HTTP `Host`，使用 `localhost` 会被拒绝。

Streamable HTTP 采用无状态模式。客户端通常先发送 `initialize` 协商版本，服务可独立处理每条请求并读取其 `MCP-Protocol-Version` 头，缺省采用 `2025-03-26`。独立 `stdio` 模式要求先初始化。协议版本 `2025-06-18` 及更新版本会公布工具的 `outputSchema`，成功响应同时提供结构化结果和文本。

`--project` 匹配会话记录的工作目录，支持该目录的符号链接，子目录或 Git worktree 需单独配置。来源沿用桌面配置。原始会话和工作台数据库按只读方式访问，已隐藏、归档或移除的会话按桌面默认规则过滤。

独立命令行服务的客户端共用该进程持有的项目索引。索引在 AllSessions 缓存的 `mcp-prototype` 子目录下，独立于桌面索引。来源扫描仍会读取配置范围内的会话摘要，逐消息全文索引只覆盖指定项目。首次工具调用更新索引，之后每隔至少 30 秒在下一次工具调用时增量刷新。终端日志会记录扫描耗时、索引耗时和是否更新索引。同一项目同时只能启动一个试版进程。

试版服务不要求客户端认证。服务运行期间，本机能访问该端口的进程都可以在设定范围内查询。返回的标题、片段和正文会按常见凭据与路径格式做脱敏，并应用已启用的自定义规则。桌面端保存新的脱敏设置后，后续工具调用会立即使用新规则。索引保留原始文本以支持搜索，查询者仍可能通过关键词命中推断某个词是否存在。客户端也可能把检索结果送给其模型服务。

## 实测范围

使用合成 Codex 会话，两个并行 HTTP 客户端和一个 `stdio` 桥接客户端取得相同搜索结果，服务日志仅刷新一次索引。验证了工具发现、搜索、按引用读上下文、项目隔离、脱敏，以及拒绝异常来源、重复协议头和过大请求。也验证了 HTTP 服务停止时桥接返回错误，重启后原桥接进程继续搜索。各品牌客户端的模型调用与真实会话尚未逐一端到端验证。

首轮通过标准输入输出测量索引性能，使用 macOS 调试构建和合成 Codex／Claude Code 转录。扫描到 364 个会话，指定项目内的 123 个会话共写入 2,887 条消息。首次工具请求约 656 ms，重启后复用索引约 55 ms。三组查询各测 36 次，P95 约 3–16 ms。复测确认索引刷新后，Codex 撤回的消息消失，旧引用失效。
