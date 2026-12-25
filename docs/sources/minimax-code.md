# MiniMax Code

AllSessions 读取 MiniMax Code CLI（`mcode`）的 V2 本地展示消息库。默认数据库为 `~/.minimax/v2/sqlite/runtime-state.sqlite`。

- 路径优先使用来源设置，其次是 `MINIMAX_CODE_SESSIONS_DIR`。两处都可指定多个数据目录或直接指定 SQLite 文件。
- 未配置 AllSessions 专用路径时，依次使用 `MINIMAX_DATA_DIR` 和 `MAVIS_DATA_DIR`。两者均未设置时，`MINIMAX_PROFILE` 可选择 `~/.minimax-<profile>`，默认 profile 使用 `~/.minimax`。通过 `mcode --profile` 启动其他 profile 时，可在 AllSessions 单独添加对应目录。
- 支持标题、工作目录、时间、正文、思考、工具调用与结果，以及详情、搜索、导出和本地移除。刷新监听 SQLite 主库与 WAL。CLI 撤回已经从展示库删除的消息后，AllSessions 刷新时同步移除。隐藏会话、委托子会话与空记录不进入列表。
- 使用 `mcode --session <id>` 在终端恢复。自定义数据目录或 profile 需要在终端使用相同配置。只读连接不修改 MiniMax Code 的会话记录。
- 图片可在会话详情中按需预览。支持 V2 消息内嵌图片、`v2/assets` 下的本地资产和项目内仍存在的原图。
- 本次核对 npm `@minimax-ai/code@0.8.5` 的发行包和 V2 源码，并使用合成 SQLite 验证；后续 npm 新版本的 Schema 变更状态待实机复核。旧版会话存储、桌面与云端客户端和 Token 用量未纳入该适配范围。

[MiniMax Code 文档](https://platform.minimax.io/docs/m-plan/minimax-code.md) · [安装和数据目录](https://github.com/MiniMax-AI/minimax-code/blob/8928e540d8533886f13cb78687616591cc50fe4c/docs/installation.md#accounts-and-data) · [0.8.5 npm 发行包](https://www.npmjs.com/package/@minimax-ai/code/v/0.8.5)
