# CodeBuddy Code 与 Qoder

## 命令行

只读扫描数据根下的 `projects/<项目>/<会话 ID>.jsonl`。设置中可指定数据根或其 `projects` 子目录。设置优先于路径列表变量，随后按表中顺序查找数据根变量，最后使用默认目录。

| 来源           | 默认目录       | 路径列表                 | 数据根变量                               | 恢复命令                                       |
| -------------- | -------------- | ------------------------ | ---------------------------------------- | ---------------------------------------------- |
| CodeBuddy Code | `~/.codebuddy` | `CODEBUDDY_SESSIONS_DIR` | `CODEBUDDY_CONFIG_DIR`、`CODEBUDDY_HOME` | `codebuddy --resume <ID>`                      |
| Qoder CLI      | `~/.qoder`     | `QODER_SESSIONS_DIR`     | `QODER_CONFIG_DIR`                       | `qoder --resume <ID>`（旧别名 `qodercli` 兜底） |
| Qoder CLI CN   | `~/.qoder-cn`  | `QODERCN_SESSIONS_DIR`   | `QODERCN_CONFIG_DIR`                     | `qoderclicn --resume <ID>`（新版 `qoder` 接管） |

国际版可设置 `QODER_CONFIG_DIR_NAME`，国内版可设置 `QODERCN_CONFIG_DIR_NAME`，只接受单层目录名。完整的 `*_CONFIG_DIR` 优先。未指定完整路径时，在 `QODER_CLI_HOME` 或 `QODERCN_CLI_HOME`（默认用户主目录）下拼接目录名。会话读取该目录下的 `projects`，MCP 用户配置使用同目录的 `settings.json`。设置页会话路径和 `*_SESSIONS_DIR` 只覆盖扫描位置。

Qoder CLI 两个版本在侧栏合并，设置与会话标识独立。恢复命令按当前机器安装的可执行文件构造：新版 `qoder`（[官方 CLI 参考](https://docs.qoder.com/cli/cli-reference)）始终显式携带 `--config-dir <数据根>` 对齐扫描根；旧别名 `qodercli` 仅在数据根为默认 `~/.qoder` 时兜底，`qoderclicn` 仅在数据根为默认 `~/.qoder-cn` 时兜底，否则拒绝恢复以免连到另一套数据。IDE/Desktop 来源仍只读，不提供终端恢复。

CodeBuddy 读取 `message`、`reasoning`、工具调用和标题等事件，兼容带 `<user_query>` 的提问及普通文本。Qoder 读取 `user`、`assistant` 记录中的 `message.content`。不扫描回滚文件、嵌套的状态文件或子代理目录。

CodeBuddy IDE 中与 CLI 共用上述日志的会话可以显示。其他独立插件历史库和云端记录不在扫描范围内。请避免将同一目录同时配置给多个来源。

依据为 [CodeBuddy 历史说明](https://www.codebuddy.ai/docs/ide/User-guide/History)、[Qoder 会话说明](https://docs.qoder.com/cli/sessions)、`@tencent-ai/codebuddy-code` 2.191.3 与 `@qoder-ai/qodercli` 1.1.113 公开发布包。国内版目录与命令来自 Qoder 包内的品牌配置。验证使用合成数据，未实际启动客户端恢复会话。

## Qoder IDE 和 Qoder Desktop

两个客户端各有独立的只读数据库入口。设置里可直接选择数据库文件。默认路径相对于 macOS 的 `~/Library/Application Support`、Windows 的 `%APPDATA%` 或 Linux 的 `$XDG_CONFIG_HOME`（默认 `~/.config`）。

- Qoder IDE 1.44.1 读取 `Qoder/SharedClientCache/cache/db/local.db`。按会话、请求和角色合并消息，优先保留 `chat_message` 明文，缺失时使用 `chat_record` 问答。疑似编码密文的长字符串会被过滤，可能误判纯字母数字长文本。
- Qoder Desktop 0.6.9 读取 `com.qoder.app.stable/main.sqlite`。按序展示本地标准会话中的文本，支持旧版消息和第二版文本片段，包括明确标为 `tool` 的文本消息。空值、损坏的 JSON 和未知版本显示为 `[正文不可用]`，不影响其他消息。跳过已删除记录、注册占位和旁支。桌面版不重复扫描 CLI 日志。[导入的副本](https://docs.qoder.com/qoder/data-import)和原会话可以分别续写，因此保留各自的记录。

四个来源合并在 Qoder 侧栏下，独立配置和计数。仅 CLI 入口支持终端恢复。数据库入口暂不解析附件、工具明细和用量，不解密正文。以上路径及字段来自国际版 Linux 公开发行包，使用合成数据库验证。尚未核实 IDE 和桌面版的国内版路径。
