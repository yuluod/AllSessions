# ZCode 来源

只读接入 ZCode CLI 的 SQLite 会话库。智谱和 Z.AI 共用默认路径 `~/.zcode/cli/db/db.sqlite`。路径按以下顺序解析。

1. AllSessions 来源设置中指定的数据库文件。
2. 新版 CLI 的 `ZCODE_SESSION_DB_PATH` 或 `ZCODE_SESSION_DB`。两者同时设置时按进程环境遍历顺序采用最后一个非空值。建议只设置其中一个，使用绝对路径或 `~/` 路径。相对路径以 AllSessions 进程工作目录为准，可能与 CLI 工作区不同。
3. 兼容变量 `ZCODE_DB`，相对路径仍按 `~/.zcode/cli/` 解析。
4. 默认路径。

已核对上游的[环境变量解析](https://github.com/zai-org/ZCode/blob/82a618d43999f50b22115cfba5d602ec2c6b9e8b/apps/zcode-cli/packages/adapters/src/config/env-config.adapter.ts)和[会话说明](https://github.com/zai-org/ZCode/blob/82a618d43999f50b22115cfba5d602ec2c6b9e8b/apps/zcode-cli/docs/usage/06-sessions.md)。仅在 ZCode 配置文件中改过数据库位置时，请在 AllSessions 中指定对应文件。

## 不支持

永久删除原始数据。恢复会话通过 `zcode --resume <id>` 在系统终端中执行；需要本机 ZCode 版本支持该参数。格式不兼容时记入来源诊断，不当作成功结果。
