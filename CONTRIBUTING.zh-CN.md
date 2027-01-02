# 参与贡献

本文说明 AllSessions 的开发环境、实机验证和提交约定。

## 沟通

- 交流、提交说明与新增代码注释使用中文；标识符与既有术语保持原样。
- Issue 与 PR 请写清改动目的、影响范围和实际做过的验证；未验证的部分请明确说明。

## 开发环境

- Node 与 pnpm：版本以 `.nvmrc` 和 `package.json` 为准；安装依赖用 `pnpm install --frozen-lockfile`。
- Rust：版本以 `rust-toolchain.toml` 为准。
- 可选的 `pnpm desktop:clean` 依赖 `cargo install cargo-sweep --locked`。先运行 `pnpm desktop:clean --dry-run` 预览超过 14 天的构建产物。
- Linux 另需 WebKitGTK 等系统依赖，参见 [Tauri 2 先决条件](https://tauri.app/start/prerequisites/)。

```bash
pnpm install --frozen-lockfile # 安装依赖
pnpm desktop:dev               # 桌面端开发（真实数据与系统集成）
pnpm web:dev                   # 仅前端界面，数据走测试桩
```

## 提交前验证

自动检查见 [CI 工作流](.github/workflows/ci.yml)。视觉改动请按影响面检查主题的明暗模式和窗口缩放。共享组件需要覆盖六种主题，重点检查长文案、键盘焦点、菜单遮挡和危险操作的对比度。保留各主题的辨识特征。涉及终端、文件或真实桌面交互的验证需要在 Tauri 中完成。

## 约定要点

- 不放宽 CSP、路径约束或命令白名单；测试使用脱敏合成数据，不改动真实会话、来源数据库或备份。
- 行为变化同步更新 `docs/` 与双语 README；版本准备与发布由维护者统一处理。

## 提交 PR

1. Fork 仓库并从 `main` 拉出分支。
2. 在 PR 模板中记录实际做过的验证和未验证部分。
3. 合并前更新到最新 `main`，通过 Windows、macOS、Linux 三平台 CI，并获得维护者至少一次批准；新增提交后需重新批准，审查讨论需全部解决。仓库管理员保留单人维护例外。

CI 会检查变更文件的 Prettier 格式和 Rust 格式。涉及 Rust 源码、打包配置、构建脚本、依赖或工作流的改动，还会实际构建三平台安装包。此检查不使用发布密钥、不生成更新签名产物、不发布安装包。安装及首次启动需另行实测。

macOS 检查在 PR 中使用 GitHub 托管的 Intel 机器，在 `main` 推送时使用标签为 `macmini` 的 ARM64 运行器。从 `main` 手动发布已有标签时，勾选 `local_arm64` 可使用同一台 Mac。运行器需预装 pnpm、Rust stable、Clippy 和 rustfmt。
