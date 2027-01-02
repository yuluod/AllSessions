<div align="center">

<img src="./public/assets/allsessions-icon-v3.png" alt="AllSessions icon" width="112" height="112" />

# AllSessions

**A local-first desktop workspace for AI coding-agent sessions**

Browse, search, organize, and manage local sessions from multiple AI coding agents in one place.

<p>
  <a href="./README.zh-CN.md">简体中文</a>
  ·
  <a href="#features">Features</a>
  ·
  <a href="#supported-sources">Supported sources</a>
  ·
  <a href="#install-and-run">Install</a>
  ·
  <a href="#development">Development</a>
</p>

<p>
  <img alt="Tauri" src="https://img.shields.io/badge/Tauri-2-24C8DB?logo=tauri&logoColor=white" />
  <img alt="Rust" src="https://img.shields.io/badge/Rust-stable-000000?logo=rust&logoColor=white" />
  <img alt="License" src="https://img.shields.io/badge/License-Apache--2.0-blue.svg" />
  <img alt="i18n" src="https://img.shields.io/badge/i18n-ZH%20%7C%20EN-7B61FF" />
</p>

</div>

AllSessions brings local sessions from **Codex, Claude Code, Claude Cowork, Gemini CLI, Antigravity, Grok Build, Pi, Oh My Pi, Kimi Code CLI, MiniMax Code, OpenCode, Kilo, ZCode, Cursor, Devin, GitHub Copilot, Hermes Agent, VS Code Copilot Chat, DeepSeek Harness, JetBrains Air, WorkBuddy, CodeBuddy Code, Qoder IDE, Qoder Desktop, and Qoder CLI** into a single desktop app.

Instead of hunting through different tools and directories for past history, you can browse sessions, run full-text search, inspect tool calls, organize favorites and tags, review usage statistics, and export sessions — all in one interface.

AllSessions is built on Tauri 2. Rust handles session discovery, parsing, search, caching, file watching, and maintenance. The WebView renders the UI. The app runs without a local HTTP server by default and bundles no Node.js runtime.

> [!NOTE]
> AllSessions is an independent community project. It is not affiliated with, sponsored by, or endorsed by the maintainers or vendors of the supported agents. Product and company names are used only to identify compatible local data sources.

## Features

### Unified multi-agent sessions

- Browse local sessions from multiple AI coding agents in one interface
- Filter by source, provider, date, project, and working directory
- Inspect normalized conversations, thinking, tool calls, and raw events
- View tool calls together with their results, Edit/Write diffs, and session-level file changes
- Use Session insights for file operations, related parent/subagent sessions, and usage trends; review and filter tool operations and jump to the original messages
- Load session images on demand and open larger previews
- Hide sessions marked as subagents or sidechains by default, with a filter to show them; injected context is shown by default in session details and can be toggled, while thinking appears within normalized messages
- Watch source files and refresh automatically. Sort the session list by Recent writes to see relative file write times, with unavailable times at the end. Syncing or compression can affect these times. Open session details append new messages live.

### Full-text search

- Search titles, paths, tags, notes, and message text together
- Whitespace-separated multi-term matching; every term must hit
- One- and two-character terms use substring matching; longer terms use a local trigram index
- Order results by relevance or recent activity
- Filter hits by message role (user / assistant / tool) and tool name
- Narrow results to a session activity date range
- Regex mode: match the whole query as a regular expression
- Click a match snippet to jump to the surrounding messages
- In-session highlighting with previous/next navigation

Full-text search uses a per-message SQLite index. The index lives entirely on your machine — no cloud services or models — though the first scan takes extra time and disk space.

Long sessions keep bounded head/tail detail windows and a 64 MB LRU cache; matched messages load on demand beyond the overview window.

Exports come in two scopes: overview exports contain the loaded session overview, so long sessions may omit middle messages or truncate text and raw events; full exports re-parse the raw session on the backend and include every message (excluding removed ones), while raw events stay bounded. JSON includes `export_info` with the scope, message count, and partial status; Markdown also labels partial exports. Bulk exports use the overview scope. Return from a search context to the session overview before exporting.

### Organize and statistics

- Favorite sessions, attach tags and notes, and rename sessions with a custom display name shown across lists and details (the original title stays as fallback)
- Select a project and open Project review for a cross-agent timeline ordered by last recorded activity. Use the source rail to filter, and open sessions directly from the timeline. Entries show their source, favorites, tags, and notes. Each group shows 8 sessions by default and can expand to 50.
- Statistics share an activity date range. Switch the heatmap between sessions and tokens, select a day to filter, and browse related sessions by recent activity or in-range usage with pagination and detail links.
- Export the stats for the current range and filters as daily CSV, breakdown CSV, or summary JSON. Exports exclude session content, redact local paths by default, and leave unpriced cost empty.
- View cache hit rate and rankings of frequently used tools and commands; click a ranking entry to find the corresponding calls
- Save reusable filters
- Manage local archive/removal state
- Compare session, message, tool, activity, provider, and working-directory statistics by agent
- Token usage statistics include input, output and cache counts when available. See the [coverage matrix](./docs/source-compatibility-matrix.md) for per-agent limits.
- Estimated USD cost from custom and built-in prices, with a cost card, heatmap, and related-session sorting. Usage without a matching price counts as unpriced.
- Batch-select loaded sessions and export as JSON or Markdown
- Full exports re-parse the raw session on the backend, producing every message with integrity metadata
- Optional export redaction, off by default

### Desktop integration

- Reveal a session source file or project directory in the system file manager
- Open a system terminal in the session's working directory
- Resume supported sessions in the terminal. Kilo and DeepSeek Harness require a compatible CLI and data directory. Claude Cowork, Cursor, VS Code Copilot Chat, JetBrains Air, WorkBuddy, Qoder IDE and Qoder Desktop have no terminal resume action.
- Open favorite or recent sessions from the system tray menu, with per-session actions to open details or resume
- Pick a terminal app or configure a custom executable
- Optionally launch at login and stay in the system tray (off by default)
- On macOS, the Dock icon hides while the window is closed, keeping only the menu bar icon; the icon returns when the window reopens (on by default)
- Optionally open http, https, and mailto links from session messages in your default browser or mail app (off by default)
- Collapse the source sidebar to an icon strip and choose an application icon in settings
- Six visual themes: Standard, TUI, Greenbar, HD Web, Blind, and Pixel
- Light, dark, and system color schemes
- Keyboard shortcuts for primary views, settings sections, and conversations

### Local-first

- Parsing, search, and caching all happen locally
- Incremental SQLite index cache
- Imports the legacy `session-index.json` on first upgrade
- Starts with safe defaults when the configuration is damaged and guides you to repair source settings
- Per-source scan health status
- Copyable sanitized diagnostics without session content or local paths
- Local backup before permanently deleting original records

## Supported sources

| Source                   | Default path                                                                   | Coverage                                                                                                                                                                                                                                                                                                                                                                                                          |
| ------------------------ | ------------------------------------------------------------------------------ | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **Codex**                | `~/.codex/sessions`                                                            | Metadata, messages, tools, raw events, search, live refresh; supports `.jsonl` and `.jsonl.zst`; [boundary notes](./docs/sources/codex.md)                                                                                                                                                                                                                                                                        |
| **Codex Archived**       | `~/.codex/archived_sessions`                                                   | Browse, search, permanently delete archived sessions; files are not moved and archive state is not restored; [boundary notes](./docs/sources/codex.md)                                                                                                                                                                                                                                                            |
| **Claude Code**          | `~/.claude/{projects,sessions}`                                                | `projects/**/*.jsonl` and legacy `sessions/*.json`; conversations, thinking, tools/results, search, live refresh, with `history.jsonl` enrichment for legacy details when available                                                                                                                                                                                                                               |
| **Claude Cowork**        | `~/Library/Application Support/Claude{,-3p}/local-agent-mode-sessions` (macOS) | Local task transcripts, thinking, tools, titles, host folders, search, refresh; read-only; [support boundaries](./docs/sources/claude-cowork.md)                                                                                                                                                                                                                                                                  |
| **Gemini CLI**           | `~/.gemini/tmp/*`                                                              | `logs.json` plus v0.61+ `chats/session-*.json[l]` full sessions (JSONL replay with `$set`/`$rewindTo`/message updates, chats-wins dedup); messages, thinking, tools, token usage (chats), raw events, search, live refresh; [boundary notes](./docs/sources/gemini-cli.md)                                                                                                                                        |
| **Grok Build**           | `~/.grok/sessions`                                                             | `updates.jsonl`, `summary.json` and optional `usage.json`; streamed text, thinking, tools, rewind filtering, raw events, search, refresh, resume; read-only source; [support boundaries](./docs/sources/grok-build.md)                                                                                                                                                                                            |
| **Pi**                   | `~/.pi/agent/sessions`                                                         | Rebuilds the current branch from v1-v3 JSONL trees; messages, thinking, tools, summaries, raw events, search, live refresh, resume                                                                                                                                                                                                                                                                                |
| **Oh My Pi**             | `~/.omp/agent/sessions`                                                        | Oh My Pi (Pi fork) JSONL sessions, parsed via the Pi adapter; messages, thinking, tools, raw events, search, live refresh, resume; read-only source; [support boundaries](./docs/sources/oh-my-pi.md)                                                                                                                                                                                                             |
| **Kimi Code CLI**        | `~/.kimi-code/sessions`, `~/.kimi/sessions`                                    | `wire.jsonl`, `usage.record` totals, working directories, custom titles, streamed content, subagents, tools, raw events, search, live refresh, resume                                                                                                                                                                                                                                                             |
| **OpenCode**             | `~/.local/share/opencode/opencode.db`                                          | SQLite v1/v2; messages, thinking, tools, subagents, raw events, search, WAL live refresh, resume; read-only source                                                                                                                                                                                                                                                                                                |
| **Kilo**                 | `~/.local/share/kilo/kilo.db`                                                  | SQLite; messages, thinking, tools, subagents, raw events, search, WAL live refresh; read-only source                                                                                                                                                                                                                                                                                                              |
| **ZCode**                | `~/.zcode/cli/db/db.sqlite`                                                    | SQLite; messages, thinking, tools, compaction markers, raw events, search, WAL live refresh, resume; subagent sessions excluded; read-only source                                                                                                                                                                                                                                                                 |
| **Cursor**               | `Cursor/User` under the OS config dir                                          | IDE `conversation` records and agent transcripts; browsing, search, statistics, export, local removal; read-only source                                                                                                                                                                                                                                                                                           |
| **Devin**                | `Devin/User` under the OS config dir and `~/.local/share/devin/cli`            | Desktop `acp-messages`/`state.vscdb` and CLI `sessions.db`; browsing, search, statistics, export, local removal, CLI session resume; read-only source; [support boundaries](./docs/sources/devin.md)                                                                                                                                                                                                              |
| **GitHub Copilot**       | `~/.copilot/session-state`                                                     | Per-session `events.jsonl` plus `workspace.yaml` metadata; messages, thinking, tools, raw events, search, live refresh, resume; read-only source                                                                                                                                                                                                                                                                  |
| **Hermes Agent**         | `~/.hermes` (macOS/Linux) or `%LOCALAPPDATA%\hermes` (Windows)                 | SQLite `state.db` including `profiles/<name>` databases and optional token totals; messages, thinking, tools, compacted history, rewind filtering, subagent exclusion, raw events, search, WAL live refresh, resume; read-only source                                                                                                                                                                             |
| **MiniMax Code**         | `~/.minimax/v2/sqlite/runtime-state.sqlite`                                    | Native `mcode` V2 sessions, messages, thinking, tool calls and results, search, export, WAL refresh, and terminal resume. Read-only. [Support boundaries](./docs/sources/minimax-code.md)                                                                                                                                                                                                                         |
| **VS Code Copilot Chat** | `Code/User` and `Code - Insiders/User` under the OS config dir                 | Panel chat sessions (`workspaceStorage`/`globalStorage`, flat `.json` and 1.109+ `.jsonl` append logs); messages, thinking, tools, file edits, custom titles, search, live refresh, migration-copy deduplication; empty placeholder sessions excluded; read-only source                                                                                                                                           |
| **DeepSeek Harness**     | `~/.dsh/sessions`                                                              | Per-session `session[.vN].jsonl[.zstd]` multi-frame event logs, newest generation per directory; messages, thinking, tools, titles, token usage, raw events, search, live refresh; empty placeholder sessions excluded; read-only source; [support boundaries](./docs/sources/deepseek-harness.md)                                                                                                                |
| **JetBrains Air**        | `JetBrains/<product>/acp` under the OS local data and cache directories        | Per-thread `events.jsonl` plus `summary.json`/`attachments/`; ACP event replay with messages, thinking, tools, titles, per-turn token usage, raw events, image attachments, search, live refresh; empty threads excluded; read-only source; [support boundaries](./docs/sources/jetbrains-air.md)                                                                                                                 |
| **CodeBuddy Code**       | `~/.codebuddy`                                                                 | Read-only project logs and terminal resume. [Scope](./docs/sources/codebuddy-qoder.md)                                                                                                                                                                                                                                                                                                                            |
| **Qoder IDE / Desktop**  | `local.db` and `main.sqlite` under application data                            | Read-only local databases with a shared Qoder sidebar entry and limited inline image support. [Scope](./docs/sources/codebuddy-qoder.md)                                                                                                                                                                                                                                                                          |
| **Qoder CLI**            | `~/.qoder`, `~/.qoder-cn`                                                      | Separate global and CN logs with a shared sidebar entry and terminal resume. [Scope](./docs/sources/codebuddy-qoder.md)                                                                                                                                                                                                                                                                                           |
| **WorkBuddy**            | `~/.workbuddy`, `~/.workbuddy-ai`                                              | `projects/<workspace>/<session>.jsonl` event replay with messages, thinking, tools, AI titles, per-call token usage, image attachments from the `blobs/` content-addressed store, search, live refresh; empty placeholder sessions excluded; read-only source; [support boundaries](./docs/sources/workbuddy.md)                                                                                                  |
| **Antigravity**          | `~/.gemini/antigravity`, `~/.gemini/antigravity-cli`                           | Prefers streaming `brain/<id>/.system_generated/logs/transcript_full.jsonl` (falling back to `transcript.jsonl`) for messages, thinking, tools, and token usage, enriched with `conversation_summaries.db` titles, workspaces, and parent links; legacy sessions fall back to `conversations_fts`/`preview`; encrypted `.pb` files skipped; read-only source; [support boundaries](./docs/sources/antigravity.md) |

JetBrains Air discovery includes existing `acp` directories under both local data and cache roots, including `~/Library/Caches/JetBrains/<product>/acp` on macOS and `~/.cache/JetBrains/<product>/acp` on Linux.

For read-only sources, AllSessions never modifies the agent's original data. You can still remove records locally inside AllSessions; deleting the original records must be done in the corresponding agent.

## Install and run

Download the installer for your platform from GitHub Releases.

End users **do not need Node.js, pnpm, or Rust**.

| Platform                  | Release file              |
| ------------------------- | ------------------------- |
| Windows x64               | `*-windows-x64-setup.exe` |
| macOS ARM64 / x64         | `*-mac-<arch>.dmg`        |
| Debian / Ubuntu Linux x64 | `*-linux-x64.deb`         |

Windows, macOS, and Linux share the same Tauri 2 app shell, system tray, and signed update flow.

> [!NOTE]
> Some GNOME desktops require an AppIndicator/KStatusNotifierItem extension.
>
> Release installers are not Developer ID signed or notarized yet; signed and notarized builds are planned:
>
> - **macOS**: builds are ad-hoc signed, so Gatekeeper blocks the first launch. After
>   copying the app to Applications, choose **Open Anyway** in System Settings →
>   Privacy & Security, or run `xattr -dr com.apple.quarantine /Applications/AllSessions.app`
>   in Terminal, then open it normally.
> - **Windows**: SmartScreen may flag the setup as unrecognized. Choose
>   **More info** → **Run anyway**.
>
> Each release ships a `SHA256SUMS` file for verifying downloads before installing. In the
> download folder, run `shasum -a 256 -c SHA256SUMS --ignore-missing` (macOS),
> `sha256sum -c SHA256SUMS --ignore-missing` (Linux), or compare
> `Get-FileHash <file> -Algorithm SHA256` against the list in PowerShell (Windows).
> Installed apps upgrade through the minisign-signed update channel and are not affected by
> these prompts.

## Configuration

Click **Settings** in the toolbar to:

- Follow the system language (Chinese or English), or choose a language and appearance manually
- Edit per-source session paths
- Inspect source health status
- Copy sanitized diagnostics
- View and clear the index cache
- Review permanent-deletion backup location, count, and storage usage
- Delete an individual backup or clean up older backups with a selectable retention count from 1 to 100

Source paths support `~` expansion.

Configuration is stored at the following location under the user config directory:

```text
AllSessions/config.json
```

You can also point `ALLSESSIONS_CONFIG_PATH` elsewhere.

Source paths saved in Settings take effect immediately. An explicit path takes precedence over its environment variable. Choosing "Restore default" falls back to the environment variable or the system default path.

If the configuration file is damaged, AllSessions starts with safe defaults and opens Source Settings automatically — no manual file editing required.

### Custom model prices

In Statistics, choose **Set prices for unpriced models**, select a model from the current results, and enter its four unit prices. Saving recalculates the statistics immediately.

Quit AllSessions, add `model_prices` at the top level of `config.json` alongside any existing fields, then relaunch the app.

```json
{
  "model_prices": {
    "custom-local": {
      "input": 1.5,
      "output": 6,
      "cache_read": 0.15,
      "cache_write": 0
    }
  }
}
```

Supply all four rates in USD per million tokens, with each rate between 0 and 1,000,000. The configuration accepts up to 128 model prefixes. After normalization, a prefix matches the full model name or a name with an additional `-`-separated suffix. The longest matching custom prefix takes priority, followed by the built-in price table. Statistics apply the current rates to existing session usage. Check your provider's invoice for actual charges.

### Environment variables

Set environment variables before starting the desktop app; they are read once at startup.

| Variable                                    | Purpose                                               | Default                                                                 |
| ------------------------------------------- | ----------------------------------------------------- | ----------------------------------------------------------------------- |
| `CODEX_HOME`                                | Codex data root (single path)                         | `~/.codex`                                                              |
| `CODEX_SESSIONS_DIR`                        | Codex session roots (path list)                       | `$CODEX_HOME/sessions`                                                  |
| `CODEX_ARCHIVED_SESSIONS_DIR`               | Archived Codex session roots (path list)              | `$CODEX_HOME/archived_sessions`                                         |
| `CLAUDE_SESSIONS_DIR`                       | Claude Code roots (path list)                         | `$CLAUDE_CONFIG_DIR` or `~/.claude`                                     |
| `GEMINI_SESSIONS_DIR`                       | Gemini CLI roots (path list)                          | `$GEMINI_CLI_HOME/.gemini` or `~/.gemini`                               |
| `CLAUDE_COWORK_SESSIONS_DIR`                | Claude Cowork local task roots (path list)            | `local-agent-mode-sessions` under Claude Desktop data directories       |
| `GROK_SESSIONS_DIR`                         | Grok Build session roots (path list)                  | `$GROK_HOME/sessions`                                                   |
| `GROK_HOME`                                 | Grok official data root (single path)                 | `~/.grok`                                                               |
| `PI_SESSIONS_DIR`                           | Pi session roots (path list)                          | `~/.pi/agent/sessions`                                                  |
| `PI_CODING_AGENT_SESSION_DIR`               | Pi's official session directory                       | —                                                                       |
| `PI_CODING_AGENT_DIR`                       | Pi's official data directory                          | `~/.pi/agent`                                                           |
| `OMP_SESSIONS_DIR`                          | Oh My Pi session roots (path list)                    | `~/.omp/agent/sessions`                                                 |
| `OMP_AGENT_DIR`                             | Oh My Pi data directory (single path)                 | `~/.omp/agent`                                                          |
| `KIMI_SESSIONS_DIR`                         | Kimi Code CLI data roots (path list)                  | `~/.kimi-code`, `~/.kimi`                                               |
| `KIMI_CODE_HOME`                            | Kimi Code CLI data root (single path)                 | `~/.kimi-code`                                                          |
| `KIMI_SHARE_DIR`                            | Kimi Code CLI's official data directory               | `~/.kimi`                                                               |
| `OPENCODE_DB`                               | OpenCode's official SQLite database path              | `~/.local/share/opencode/opencode.db`                                   |
| `KILO_DB`                                   | Kilo's SQLite database path                           | `~/.local/share/kilo/kilo.db`                                           |
| `ZCODE_SESSION_DB_PATH`, `ZCODE_SESSION_DB` | ZCode session database file                           | `~/.zcode/cli/db/db.sqlite`                                             |
| `ZCODE_DB`                                  | Legacy fallback for ZCode                             | Relative to `~/.zcode/cli/`                                             |
| `DEVIN_SESSIONS_DIR`                        | Devin data roots (path list)                          | `Devin/User` and `~/.local/share/devin/cli`                             |
| `COPILOT_SESSIONS_DIR`                      | GitHub Copilot session roots (path list)              | `~/.copilot/session-state`                                              |
| `HERMES_SESSIONS_DIR`                       | Hermes Agent data roots (path list)                   | `%LOCALAPPDATA%\hermes` (Windows) or `~/.hermes`                        |
| `HERMES_HOME`                               | Hermes' official data root (single path)              | same as above                                                           |
| `MINIMAX_CODE_SESSIONS_DIR`                 | MiniMax Code roots or SQLite files (path list)        | `~/.minimax`                                                            |
| `MINIMAX_DATA_DIR`                          | MiniMax Code data root (single path)                  | `~/.minimax`                                                            |
| `MAVIS_DATA_DIR`                            | Fallback for `MINIMAX_DATA_DIR`                       | unset                                                                   |
| `MINIMAX_PROFILE`                           | MiniMax Code profile override                         | `default`                                                               |
| `VSCODE_COPILOT_SESSIONS_DIR`               | VS Code Copilot Chat data roots (path list)           | `Code/User` and `Code - Insiders/User` under the OS config dir          |
| `DSH_SESSIONS_DIR`                          | DeepSeek Harness data roots (path list)               | `$DSH_HOME` or `~/.dsh`                                                 |
| `DSH_HOME`                                  | DeepSeek Harness' official data root (single path)    | `~/.dsh`                                                                |
| `JETBRAINS_AIR_SESSIONS_DIR`                | JetBrains Air `acp` roots (path list)                 | `JetBrains/<product>/acp` under the OS local data and cache directories |
| `WORKBUDDY_SESSIONS_DIR`                    | WorkBuddy data roots overriding single-path variables | `~/.workbuddy`, `~/.workbuddy-ai`                                       |
| `WORKBUDDY_CONFIG_DIR`, `WORKBUDDY_HOME`    | Single WorkBuddy root, first takes precedence         | Both editions by default                                                |
| `CODEBUDDY_SESSIONS_DIR`                    | CodeBuddy Code session roots                          | `~/.codebuddy`                                                          |
| `CODEBUDDY_CONFIG_DIR`, `CODEBUDDY_HOME`    | CodeBuddy Code root in priority order                 | `~/.codebuddy`                                                          |
| `QODER_SESSIONS_DIR`                        | Qoder CLI global session roots                        | `~/.qoder`                                                              |
| `QODER_CONFIG_DIR`                          | Qoder CLI global root overriding the directory name   | `~/.qoder`                                                              |
| `QODER_CONFIG_DIR_NAME`                     | Qoder CLI global directory name                       | `.qoder`                                                                |
| `QODER_CLI_HOME`                            | Qoder CLI global parent directory                     | `~`                                                                     |
| `QODERCN_SESSIONS_DIR`                      | Qoder CLI CN session roots                            | `~/.qoder-cn`                                                           |
| `QODERCN_CONFIG_DIR`                        | Qoder CLI CN root overriding the directory name       | `~/.qoder-cn`                                                           |
| `QODERCN_CONFIG_DIR_NAME`                   | Qoder CLI CN directory name                           | `.qoder-cn`                                                             |
| `QODERCN_CLI_HOME`                          | Qoder CLI CN parent directory                         | `~`                                                                     |
| `ANTIGRAVITY_SESSIONS_DIR`                  | Antigravity data roots (path list)                    | `~/.gemini/antigravity`, `~/.gemini/antigravity-cli`                    |
| `SESSION_VIEWER_CACHE_DIR`                  | Rust SQLite index directory                           | Platform cache directory under `AllSessions`                            |
| `SESSION_VIEWER_DISABLE_CACHE`              | Set to `1` to disable persistent caching              | unset                                                                   |
| `ALLSESSIONS_WORKSPACE_DB`                  | AllSessions user-data SQLite path                     | Platform app-data directory                                             |

The `*_SESSIONS_DIR` variables accept multiple paths separated by the OS path separator:

- macOS / Linux: `:`
- Windows: `;`

For example:

```bash
CODEX_SESSIONS_DIR=~/.codex/sessions:~/backups/codex/sessions
```

A leading `~` expands to the home directory, which also works when the app is launched from Finder/Dock without a shell to expand it.

When the AllSessions-specific variable is unset, Pi and Kimi keep using their official variables.

`XDG_DATA_HOME` changes the default OpenCode and Kilo data directories, the Devin CLI data directory on non-Windows platforms, and the migrated Oh My Pi data directories on Linux and macOS.

`OPENCODE_DB` follows OpenCode's own path rules: an absolute path is used directly, while a relative path resolves under OpenCode's data directory.

`KILO_DB` accepts absolute paths and resolves relative paths under Kilo's data directory. By default, the stable-channel `kilo.db` is scanned.

Non-existent source roots are skipped automatically. If the same session ID appears in several roots of one kind, only the first-listed root is kept, so a backup copy is shown once.

> [!NOTE]
> The Codex provider visibility repair tool only covers session directories under the primary `CODEX_HOME`, not additionally listed roots.

## Privacy and security

AllSessions works with local AI session data, which may contain:

- Prompts and responses
- Tool output
- Source code
- Working directories
- Provider identifiers
- Other session context

Normal browsing, search, and export never modify agent source data.

After explicit confirmation of permanent deletion, AllSessions creates a local backup before modifying the original Codex, Claude Code, or Gemini CLI records.

Deleting backups is always explicit. New backups are unencrypted by default. Enable **Settings → Storage → Encrypt new backups with a passphrase** to encrypt future backups. Enter a passphrase twice at each permanent deletion. Keep that passphrase somewhere safe, since it is required to recover the backup.

Choose **Decrypt archive** next to an encrypted backup, select a folder, and enter the original passphrase. AllSessions writes a verified TAR archive. Extract it in a private location and use `manifest.json` to identify where the files came from before restoring them manually. The archive and previously created unencrypted backups contain sensitive original records.

The Codex provider maintenance tool likewise only modifies Codex data after you enable maintenance mode and confirm execution.

Claude Cowork, Grok Build, Pi, Oh My Pi, Kimi Code CLI, MiniMax Code, OpenCode, Kilo, ZCode, Cursor, Devin, GitHub Copilot, Hermes Agent, VS Code Copilot Chat, DeepSeek Harness, JetBrains Air, WorkBuddy, CodeBuddy Code, Qoder IDE, Qoder Desktop, Qoder CLI, and Antigravity are currently read-only. Their sessions can be removed locally from AllSessions, but deleting the original records must be done in the corresponding agent.

Display names, favorites, tags, notes, saved filters, and local archive/removal state are AllSessions user data stored separately in `workspace.sqlite`. They never modify agent source records and are not cleared along with the rebuildable index cache.

Use **Settings → Storage** to export or import a workspace JSON file up to 16 MB. Configure your sources and complete a scan before importing. A full session key takes precedence. When the key has changed, import can match a Codex session across active and archived sources by UUID, or a JetBrains Air session across project directories by thread ID. Review multiple candidates and short Air thread IDs before importing. The preview lists unmatched entries, which are skipped. Review each session or saved filter conflict and choose whether to keep the local data or use the imported version. Entries containing only message removal markers replace only those markers. When session keys differ, local message removal markers are preserved. Keep the file private because notes, identifiers, and saved filters may contain sensitive content or local paths.

Before writing, AllSessions creates a SQLite backup beside the workspace database and displays its path after import. To restore it, fully quit AllSessions, including the tray process. Move the current database and any matching `-wal` and `-shm` files to a safe location, then copy the backup to the original database path and restart the app.

### Export and local data

Export redaction is off by default.

When enabled, AllSessions removes known session identifiers and common local-path patterns — but automatic redaction cannot cover every kind of sensitive information.

Session JSON and Markdown exports open a paginated preview of the generated file. Toggle redaction in the preview to see the effect on paths and session identifiers. AllSessions checks the file locally for common credential patterns and lists their types and line numbers. Select a location to jump to it in the preview. Review the contents before downloading and sharing.

In **Settings → General → Custom export redaction**, enter one Rust regular expression per line and test the rules with sample text before saving. When enabled, the rules replace non-empty matches in exported string values with `[redacted]` in the order listed. They apply to loaded, full and batch session exports in both formats. The path and session identifier toggle remains available in the preview. Sample text stays in memory and is cleared when the editor closes.

> [!WARNING]
>
> - Review and sanitize export files, logs, screenshots, and issues before sharing.
> - Treat `workspace.sqlite`, index caches, deletion backups, and maintenance backups as sensitive local data.
> - Backups contain original records and are not encrypted.
> - Never publish real sessions, databases, caches, backups, credentials, or unsanitized local paths.

The desktop UI communicates with the backend through Tauri IPC and events. When you start the optional MCP service, it listens on `127.0.0.1` for HTTP requests from local MCP clients. Stopping the service releases the port.

See [SECURITY.md](./SECURITY.md) for vulnerability reporting.

See [THIRD_PARTY_NOTICES.md](./THIRD_PARTY_NOTICES.md) for Rust dependency licenses.

## Codex provider maintenance

AllSessions ships an **off-by-default** Codex provider maintenance tool for previewing a third-party provider rebucket plan.

Open **Tools** and enable maintenance mode to preview the plan before deciding whether to apply it.

On apply and rollback:

- Verify Codex App has exited
- Invalidate stale plans after data changes
- Create a backup before writing
- Restore only `model_provider` fields, preserving newer data

The tool modifies neither `config.toml` nor other agents' data.

See [Codex provider visibility repair](./docs/codex-provider-repair.zh-CN.md) (Chinese) for the full boundary.

## Development

### Requirements

- Node.js 26
- pnpm 12
- Rust stable
- [Tauri 2 prerequisites](https://v2.tauri.app/start/prerequisites/) for your platform

Node.js is used only for frontend builds and release scripts; it is not part of the packaged runtime.

### Start development

```bash
pnpm install
pnpm desktop:dev
```

Desktop development (`pnpm dev` / `pnpm desktop:dev`) loads the UI through the Vite dev server. Frontend changes hot-reload without restarting the app.

To preview the UI in a browser only:

```bash
pnpm web:dev
```

Desktop APIs and local session loading remain available only inside the Tauri app.

### Verify and build

```bash
pnpm test
pnpm lint
pnpm build
cargo test --manifest-path src-tauri/Cargo.toml
pnpm licenses:check
pnpm release:build
```

### Project structure

Session store and normalized contract:

```text
src-tauri/src/sessions.rs
```

Per-source format adapters:

```text
src-tauri/src/sessions/
```

Other core modules:

```text
cache.rs        # caching
backend.rs      # Tauri boundary
maintenance.rs  # maintenance operations
```

See [source compatibility](./docs/source-adapters.md) for data layouts and supported operations.

## License

[Apache-2.0](./LICENSE)
