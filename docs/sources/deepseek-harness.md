# DeepSeek Harness 来源说明

只读接入 DeepSeek 官方 Harness（`dsh`）的本地会话，不连接云端 API，不启动 dsh 进程。

- 默认根为 `~/.dsh`；官方 `DSH_HOME` 替换数据根。设置中的来源目录优先，其次为 `DSH_SESSIONS_DIR` 路径列表。显式根可指向 `.dsh` 或其 `sessions`，扫描和监听限定在 `sessions` 内。
- 会话布局为 `sessions/<编码后的工作目录>/session-<id>/session[.vN].jsonl[.zstd]`，会话目录名必须带 `session-` 前缀。精确发现三层结构，不跟随符号链接；`session.lock` 与导出的 ZIP 不作为会话。
- 同一目录可能并存多代日志（dsh 打开旧会话时写出新一代并保留旧文件）；只读代际编号最大的文件，同代并存时以 `.zstd` 为准。
- 事件文件是追加写入的 JSONL，默认多帧 zstd 压缩（每次追加一个独立 frame）；按魔数识别压缩格式，未压缩的原始 `.jsonl` 同样可读。逐行流式解析，不把完整会话装入内存。进程崩溃留下的撕裂尾部 frame 会保留已解码部分并记录 `read_error` 事件；首个字节就无法解码的整体损坏文件才按错误计入诊断。

- 事件投影已支持新版 `developer/message` 与 `surfaceOp`（替换/编辑、压缩、回退、清空）归一化：详情、搜索、导出统一基于当前有效上下文，原始历史事件与未知事件完整保留在原始事件流中，不修改源文件。

`dsh` 0.2.2-rc.5 提供 `dsh tui --resume <session>`。AllSessions 已支持按扫描路径反推 `DSH_HOME` 的可选终端恢复（自定义根在 Unix 下显式传入 `DSH_HOME`，执行前校验本机已安装 `dsh`；在隔离的 `DSH_HOME` 中仍要求存在 `tui` profile）。

不提供永久删除来源数据、云端会话下载、跨 ZIP 导入或费用估算。DeepSeek Harness 处于开发者预览阶段，事件格式可能随版本调整；无法识别的事件保留在原始事件中，不影响已知事件的归一化。
