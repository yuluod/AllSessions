# Contributing

This document covers the AllSessions development setup, hands-on verification, and pull request process.

## Communication

- Please write discussion, commit messages, and new code comments in Chinese; keep identifiers and existing terms as they are.
- In issues and pull requests, describe the goal, the scope of the change, and the verification you actually performed. State explicitly what was not verified.

## Development setup

- Node and pnpm: versions follow `.nvmrc` and `package.json`; install dependencies with `pnpm install --frozen-lockfile`.
- Rust: version follows `rust-toolchain.toml`.
- For optional cleanup, run `cargo install cargo-sweep --locked`. Preview build artifacts older than 14 days with `pnpm desktop:clean --dry-run` before running `pnpm desktop:clean`.
- Linux additionally needs WebKitGTK and related system libraries; see the [Tauri 2 prerequisites](https://tauri.app/start/prerequisites/).

```bash
pnpm install --frozen-lockfile # Install dependencies
pnpm desktop:dev               # Desktop development (real data and system integration)
pnpm web:dev                   # Frontend only, backed by test stubs
```

## Verification before submitting

See the [CI workflow](.github/workflows/ci.yml) for automated checks. For visual changes, verify the affected light and dark themes and window sizes. Shared component changes cover all six themes, with attention to long labels, keyboard focus, clipped menus, and contrast on destructive actions. Preserve each theme's visual character. Verify terminal, file, and native interactions in Tauri.

## Conventions

- Do not relax CSP, path constraints, or command allowlists. Tests use sanitized synthetic data and never touch real sessions, source databases, or backups.
- Keep `docs/` and both READMEs in sync with behavior changes. Release preparation and publishing are handled by the maintainer.

## Submitting a pull request

1. Fork the repository and create a branch from `main`.
2. Fill in the pull request template with the checks you ran and any remaining verification gaps.
3. Update to the latest `main` before merging, pass CI on Windows, macOS, and Linux, and obtain at least one maintainer approval. New commits dismiss previous approvals, and all review conversations must be resolved. Repository administrators retain an exception for solo maintenance.

CI checks Prettier formatting for changed files and Rust formatting. Changes to Rust sources, packaging configuration, build scripts, dependencies, or workflows also build installers on all three platforms. These checks use no release secrets, generate no updater signatures, and publish no installers. Installation and first launch require separate manual verification.

Pull requests use a GitHub-hosted Intel Mac. Pushes to `main` use the ARM64 runner labeled `macmini`. Select `local_arm64` when manually releasing an existing tag from `main` to use the same Mac. The runner needs pnpm, stable Rust, Clippy, and rustfmt.
