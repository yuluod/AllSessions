//! 在系统终端中恢复 Agent 会话。
//!
//! 前端只传 sessionKey，恢复命令由后端按 source_kind 白名单构造，
//! 不接受前端传入的任意命令字符串。

use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::error::ApiError;

/// 统一的类型化恢复命令契约：可执行文件名必须来自静态白名单，
/// 参数区分字面量、校验后的会话 ID 与绝对路径，避免任意命令注入。
#[derive(Clone, Debug, PartialEq, Eq)]
struct ResumeSpec {
    executable: &'static str,
    env: Vec<(&'static str, String)>,
    args: Vec<ResumeArg>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum ResumeArg {
    Literal(&'static str),
    SafeId(String),
    Path(PathBuf),
}

impl ResumeSpec {
    fn new(executable: &'static str) -> Self {
        Self {
            executable,
            env: Vec::new(),
            args: Vec::new(),
        }
    }

    fn with_env(mut self, key: &'static str, value: impl Into<String>) -> Self {
        self.env.push((key, value.into()));
        self
    }

    fn arg(mut self, literal: &'static str) -> Self {
        self.args.push(ResumeArg::Literal(literal));
        self
    }

    fn safe_id(mut self, id: impl Into<String>) -> Self {
        self.args.push(ResumeArg::SafeId(id.into()));
        self
    }

    fn path(mut self, path: PathBuf) -> Self {
        self.args.push(ResumeArg::Path(path));
        self
    }

    fn format_command(&self) -> Result<String, String> {
        let mut parts = Vec::with_capacity(self.env.len() + self.args.len() + 2);
        if !self.env.is_empty() {
            #[cfg(unix)]
            {
                parts.push("env".to_string());
                for (key, value) in &self.env {
                    if value.chars().any(char::is_control) {
                        return Err("恢复环境变量包含非法控制字符".to_string());
                    }
                    parts.push(format!("{key}={}", shell_quote(value)));
                }
            }
            #[cfg(target_os = "windows")]
            {
                return Err("Windows 终端暂不支持自定义数据根环境变量注入".to_string());
            }
        }
        parts.push(self.executable.to_string());
        for arg in &self.args {
            match arg {
                ResumeArg::Literal(text) => parts.push((*text).to_string()),
                ResumeArg::SafeId(id) => {
                    if !is_safe_session_id(id) {
                        return Err("会话 ID 包含无法安全传递的字符".to_string());
                    }
                    parts.push(id.clone());
                }
                ResumeArg::Path(path) => {
                    if !is_safe_absolute_path(path) {
                        return Err("恢复路径必须是无控制字符的绝对路径".to_string());
                    }
                    parts.push(quote_terminal_path(path));
                }
            }
        }
        Ok(parts.join(" "))
    }
}

fn is_safe_absolute_path(path: &Path) -> bool {
    path.is_absolute()
        && !path
            .components()
            .any(|component| matches!(component, std::path::Component::ParentDir))
        && path
            .to_str()
            .is_some_and(|text| !text.is_empty() && !text.chars().any(char::is_control))
}

/// Windows `cmd /k` 的双引号无法阻止 `%VAR%` 与延迟展开 `!VAR!`；
/// 路径含这些字符或双引号时保守拒绝，避免命令参数被环境变量意外展开。
fn is_safe_windows_cmd_path(path: &Path) -> bool {
    is_safe_absolute_path(path)
        && path
            .to_str()
            .is_some_and(|text| !text.contains('%') && !text.contains('!') && !text.contains('"'))
}

/// 与前端 `resumeCommandForSession` 保持一致的恢复命令模板。
fn resume_template(kind: &str) -> Option<&'static str> {
    Some(match kind {
        "claude_code" => "claude --resume",
        "codex" | "codex_archived" => "codex resume",
        "gemini" => "gemini --resume",
        "grok" => "grok --resume",
        "pi" => "pi --session",
        // Oh My Pi 的 CLI 为 omp；默认根使用 `omp --resume <id>`，自定义根附加 `--session-dir`。
        "omp" => "omp --resume",
        "kimi" => "kimi --resume",
        "kiro" => "kiro-cli chat --resume-id",
        "minimax_code" => "mcode --session",
        "opencode" => "opencode --session",
        "kilo" => "kilo --session",
        "zcode" => "zcode --resume",
        // Devin CLI 的会话 id 即 `devin --resume <slug>` 所需的标识。
        "devin" => "devin --resume",
        "copilot" => "copilot --resume",
        "hermes" => "hermes -p default --resume",
        "deepseek" => "dsh tui --resume",
        "codebuddy" => "codebuddy --resume",
        // Qoder 展示口径用官方命令；实际命令由 qoder_resume_command 按安装的
        // 可执行文件与数据根构造（新版 qoder 支持 --config-dir，旧别名仅兜底默认根）。
        "qoder" => "qoder --resume",
        "qoder_cn" => "qoderclicn --resume",
        // Antigravity CLI（agy）官方推荐 `--conversation <id>`（区分桌面导入记录）。
        "antigravity" => "agy --conversation",
        _ => return None,
    })
}

fn resume_target(summary: &Value) -> Result<(&'static str, &str), &'static str> {
    let kind = summary["source_kind"].as_str().unwrap_or_default();
    let id = summary["id"].as_str().unwrap_or_default();
    if !is_safe_session_id(id) {
        return Err("会话 ID 包含无法安全传递的字符");
    }
    if summary["resume_supported"] == false {
        return Err("该会话不支持终端恢复");
    }
    let template = resume_template(kind)
        .filter(|_| {
            !matches!(
                kind,
                "devin" | "hermes" | "copilot" | "kilo" | "deepseek" | "kiro"
            ) || summary["resume_supported"] == true
        })
        .ok_or("该会话不支持终端恢复")?;
    Ok((template, id))
}

/// 托盘菜单和终端入口用同一条件判断会话是否可恢复。
pub(crate) fn session_resume_supported(summary: &Value) -> bool {
    match summary["source_kind"].as_str().unwrap_or_default() {
        "copilot" => resume_command(summary).is_ok(),
        "kilo" => {
            summary["resume_supported"] == true
                && kilo_resume_command(
                    Path::new(summary["file_path"].as_str().unwrap_or_default()),
                    summary["id"].as_str().unwrap_or_default(),
                )
                .is_some()
        }
        "deepseek" => {
            summary["resume_supported"] == true
                && deepseek_resume_command(
                    Path::new(summary["file_path"].as_str().unwrap_or_default()),
                    summary["id"].as_str().unwrap_or_default(),
                )
                .is_some()
        }
        "kiro" => {
            summary["resume_supported"] == true
                && summary["kiro_variant"].as_str() == Some("cli_local")
                && kiro_resume_command(
                    Path::new(summary["file_path"].as_str().unwrap_or_default()),
                    summary["id"].as_str().unwrap_or_default(),
                )
                .is_some()
        }
        "antigravity" => {
            summary["resume_supported"] != false
                && summary["antigravity_import"] != true
                && resume_target(summary).is_ok()
        }
        _ => resume_target(summary).is_ok(),
    }
}

/// Kilo 官方 CLI 支持 `kilo --session <id>`；非默认数据库路径在 Unix 下通过
/// `KILO_DB` 与扫描数据库对齐，避免恢复到其他频道或另一套数据库。
pub(crate) fn kilo_resume_command(path: &Path, id: &str) -> Option<String> {
    let default_db = default_kilo_db();
    kilo_resume_command_with_default(path, id, default_db.as_deref())
}

fn default_kilo_db() -> Option<PathBuf> {
    let kilo_data = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| dirs::home_dir().map(|home| home.join(".local").join("share")))?
        .join("kilo");
    if let Some(value) = std::env::var_os("KILO_DB") {
        let custom = PathBuf::from(value);
        return Some(if custom.is_absolute() {
            custom
        } else {
            kilo_data.join(custom)
        });
    }
    Some(kilo_data.join("kilo.db"))
}

fn kilo_resume_command_with_default(
    path: &Path,
    id: &str,
    default_db: Option<&Path>,
) -> Option<String> {
    if !is_safe_session_id(id) || !is_safe_absolute_path(path) {
        return None;
    }
    let file_name = path.file_name()?.to_str()?;
    if !file_name.ends_with(".db") && !file_name.ends_with(".sqlite") {
        return None;
    }
    let spec = if default_db.is_some_and(|default| path == default) {
        ResumeSpec::new("kilo").arg("--session").safe_id(id)
    } else {
        ResumeSpec::new("kilo")
            .with_env("KILO_DB", path.to_string_lossy().into_owned())
            .arg("--session")
            .safe_id(id)
    };
    spec.format_command().ok()
}

/// Kiro CLI 本地数据库会话支持 `kiro-cli chat --resume-id <id>`；
/// 仅接受确认的本地数据库路径，非默认 `KIRO_HOME` 在 Unix 下通过环境变量对齐。
pub(crate) fn kiro_resume_command(path: &Path, id: &str) -> Option<String> {
    let default_home = std::env::var_os("KIRO_HOME")
        .map(PathBuf::from)
        .or_else(|| dirs::home_dir().map(|home| home.join(".kiro")));
    kiro_resume_command_with_default(path, id, default_home.as_deref())
}

fn kiro_resume_command_with_default(
    path: &Path,
    id: &str,
    default_home: Option<&Path>,
) -> Option<String> {
    if !is_safe_session_id(id) || !is_safe_absolute_path(path) {
        return None;
    }
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default();
    if !matches!(ext, "sqlite3" | "db" | "sqlite") {
        return None;
    }
    let home_dir = path.parent()?;
    if !is_safe_absolute_path(home_dir) {
        return None;
    }
    let spec = if default_home.is_some_and(|default| home_dir == default) {
        ResumeSpec::new("kiro-cli")
            .arg("chat")
            .arg("--resume-id")
            .safe_id(id)
    } else {
        ResumeSpec::new("kiro-cli")
            .with_env("KIRO_HOME", home_dir.to_string_lossy().into_owned())
            .arg("chat")
            .arg("--resume-id")
            .safe_id(id)
    };
    spec.format_command().ok()
}

/// DeepSeek Harness 官方命令为 `dsh tui --resume <id>`；从会话文件路径
/// `<DSH_HOME>/sessions/<workspace>/<id>/session.v*.jsonl*` 反推 `DSH_HOME`。
pub(crate) fn deepseek_resume_command(path: &Path, id: &str) -> Option<String> {
    let default_home = default_dsh_home();
    deepseek_resume_command_with_default(path, id, default_home.as_deref())
}

fn default_dsh_home() -> Option<PathBuf> {
    std::env::var_os("DSH_HOME")
        .map(PathBuf::from)
        .or_else(|| dirs::home_dir().map(|home| home.join(".dsh")))
}

fn deepseek_home_from_path(path: &Path, id: &str) -> Option<PathBuf> {
    if !is_safe_absolute_path(path) {
        return None;
    }
    let session_dir = path.parent()?;
    if session_dir.file_name()?.to_str()? != id {
        return None;
    }
    let workspace_dir = session_dir.parent()?;
    let sessions_dir = workspace_dir.parent()?;
    if sessions_dir.file_name()?.to_str()? != "sessions" {
        return None;
    }
    let dsh_home = sessions_dir.parent()?;
    is_safe_absolute_path(dsh_home).then(|| dsh_home.to_path_buf())
}

fn deepseek_resume_command_with_default(
    path: &Path,
    id: &str,
    default_home: Option<&Path>,
) -> Option<String> {
    if !is_safe_session_id(id) {
        return None;
    }
    let dsh_home = deepseek_home_from_path(path, id)?;
    let spec = if default_home.is_some_and(|default| dsh_home == default) {
        ResumeSpec::new("dsh")
            .arg("tui")
            .arg("--resume")
            .safe_id(id)
    } else {
        ResumeSpec::new("dsh")
            .with_env("DSH_HOME", dsh_home.to_string_lossy().into_owned())
            .arg("tui")
            .arg("--resume")
            .safe_id(id)
    };
    spec.format_command().ok()
}

/// Pi v1.12.0 CLI 支持 `--session <path|id>`；
/// 自定义根下的 `.jsonl` 传已验证的绝对文件路径，防止找不到或选错同 ID 会话。
fn pi_resume_command(
    summary: &Value,
    id: &str,
    default_root: Option<&Path>,
) -> Result<String, String> {
    let file_path = summary["file_path"].as_str().unwrap_or_default();
    let path = Path::new(file_path);
    if is_safe_absolute_path(path)
        && path.extension().and_then(|ext| ext.to_str()) == Some("jsonl")
        && default_root.is_none_or(|root| !path.starts_with(root))
    {
        #[cfg(target_os = "windows")]
        if !is_safe_windows_cmd_path(path) {
            return Err(
                "Pi 自定义路径包含 Windows 终端不安全字符，请复制会话 ID 后手动恢复".to_string(),
            );
        }
        return ResumeSpec::new("pi")
            .arg("--session")
            .path(path.to_path_buf())
            .format_command();
    }
    ResumeSpec::new("pi")
        .arg("--session")
        .safe_id(id)
        .format_command()
}

/// Oh My Pi CLI 命名 profile 拥有独立设置与认证；
/// 仅默认根直接 `--resume <id>`，自定义目录仅当有明确 profile 证据时才传参，
/// 否则提示手动恢复，不自行推测。
fn omp_resume_command(
    summary: &Value,
    id: &str,
    default_root: Option<&Path>,
) -> Result<String, String> {
    let file_path = summary["file_path"].as_str().unwrap_or_default();
    let path = Path::new(file_path);
    if let Some(session_dir) = path.parent().filter(|dir| is_safe_absolute_path(dir)) {
        let in_default = default_root.is_some_and(|root| session_dir.starts_with(root));
        if !in_default {
            let profile = summary["profile"]
                .as_str()
                .or_else(|| summary["omp_profile"].as_str())
                .map(str::trim)
                .filter(|value| !value.is_empty());
            let Some(profile) = profile else {
                return Err(
                    "自定义 Oh My Pi 目录缺少明确的 profile 信息，为避免丢失专属设置与认证，请复制会话 ID 后手动恢复"
                        .to_string(),
                );
            };
            if !is_safe_profile_name(profile) {
                return Err("Oh My Pi profile 名称包含无法安全传递的字符，请手动恢复".to_string());
            }
            return ResumeSpec::new("omp")
                .arg("--profile")
                .safe_id(profile)
                .arg("--session-dir")
                .path(session_dir.to_path_buf())
                .arg("--resume")
                .safe_id(id)
                .format_command();
        }
    }
    ResumeSpec::new("omp")
        .arg("--resume")
        .safe_id(id)
        .format_command()
}

/// Claude Code 支持 UUID 或绝对转录路径；自定义目录的 `.jsonl` 传绝对路径以避免跨根丢失。
fn claude_resume_command(
    summary: &Value,
    id: &str,
    default_root: Option<&Path>,
) -> Result<String, String> {
    let file_path = summary["file_path"].as_str().unwrap_or_default();
    let path = Path::new(file_path);
    if is_safe_absolute_path(path)
        && path.extension().and_then(|ext| ext.to_str()) == Some("jsonl")
        && default_root.is_none_or(|root| !path.starts_with(root))
    {
        return ResumeSpec::new("claude")
            .arg("--resume")
            .path(path.to_path_buf())
            .format_command();
    }
    ResumeSpec::new("claude")
        .arg("--resume")
        .safe_id(id)
        .format_command()
}

/// Antigravity CLI 优先使用官方当前推荐的 `agy --conversation <id>`；
/// 桌面 Import 来源标记为不可恢复；若探测到仅支持旧版 `--resume` 则回退旧参数。
fn antigravity_resume_command(
    summary: &Value,
    id: &str,
    supports_conversation_flag: &dyn Fn() -> bool,
) -> Result<String, String> {
    if summary["antigravity_import"] == true || summary["resume_supported"] == false {
        return Err("Antigravity 桌面导入会话不支持 CLI 恢复".to_string());
    }
    let flag = if supports_conversation_flag() {
        "--conversation"
    } else {
        "--resume"
    };
    ResumeSpec::new("agy")
        .arg(flag)
        .safe_id(id)
        .format_command()
}

fn agy_supports_conversation_flag() -> bool {
    static SUPPORTS: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *SUPPORTS.get_or_init(|| {
        let Ok(output) = Command::new("agy").arg("--help").output() else {
            // 未安装或无法探测时默认按官方当前推荐口径输出 --conversation。
            return true;
        };
        let combined = format!(
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        if combined.contains("--conversation") {
            true
        } else {
            !combined.contains("--resume")
        }
    })
}

/// Copilot 只认 <COPILOT_HOME>/session-state/<id>/events.jsonl。
/// 从已发现记录的位置推导 Home，不从会话事件或终端继承的环境猜测。
pub(crate) fn copilot_resume_command(path: &Path, id: &str) -> Option<String> {
    if !is_safe_session_id(id)
        || !path.is_absolute()
        || path.file_name()?.to_str()? != "events.jsonl"
    {
        return None;
    }
    let session_dir = path.parent()?;
    if session_dir.file_name()?.to_str()? != id {
        return None;
    }
    let root = session_dir.parent()?;
    if root.file_name()?.to_str()? != "session-state" {
        return None;
    }
    let home = root.parent()?;
    let home_text = home.to_str()?;
    if home_text.chars().any(char::is_control) {
        return None;
    }
    #[cfg(unix)]
    {
        Some(format!(
            "env COPILOT_HOME={} copilot --resume {id}",
            shell_quote(home_text)
        ))
    }
    #[cfg(target_os = "windows")]
    {
        // 保留默认目录的既有恢复方式；自定义目录不经 cmd 多层解析传入。
        // 默认方式仍要求终端没有另行设置 COPILOT_HOME。
        (home == dirs::home_dir()?.join(".copilot").as_path())
            .then(|| format!("copilot --resume {id}"))
    }
}

/// POSIX shell 单引号转义：' → '\''。
/// Unix 终端分支与 --config-dir 路径转义共用；Windows 下缺失此门控会因
/// 死代码被 -D warnings 拒绝。
#[cfg(unix)]
fn shell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

/// Windows `cmd /k` 双引号转义。
#[cfg(target_os = "windows")]
fn cmd_quote(value: &str) -> String {
    format!("\"{}\"", value.replace('"', "\"\""))
}

/// 会话 ID 只允许安全字符，避免它在各平台终端里被二次解释。
fn is_safe_session_id(id: &str) -> bool {
    !id.is_empty()
        && !id.starts_with('-')
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | ':' | '/'))
}

/// profile 名只允许安全字符，供 `hermes -p <profile>` 拼入命令行。
/// 扫描端（sessions::hermes）与恢复端共用同一判定，避免两侧放宽程度漂移。
pub(crate) fn is_safe_profile_name(profile: &str) -> bool {
    // 与 Hermes v1.1.0 PROFILE_ID_RE 一致，避免 CLI 小写归一化后指向别的库。
    profile != "default"
        && profile.len() <= 64
        && profile
            .as_bytes()
            .first()
            .is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        && profile
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, b'-' | b'_'))
}

/// 当前平台可选的终端应用，供设置界面渲染选项。
/// "auto" 表示按内置顺序自动探测；每项带 installed 标记，
/// 前端只展示已安装的预设（auto/custom 始终可用）。
pub fn terminal_options() -> Vec<Value> {
    terminal_option_values()
        .iter()
        .map(|(value, label)| {
            json!({
                "value": value,
                "label": label,
                "installed": option_installed(value),
            })
        })
        .collect()
}

#[cfg(target_os = "macos")]
fn option_installed(value: &str) -> bool {
    match value {
        "iterm" => iterm_installed(),
        // Terminal.app 是系统自带；auto/custom 不依赖具体应用。
        _ => true,
    }
}

#[cfg(target_os = "windows")]
fn option_installed(value: &str) -> bool {
    match value {
        "wt" => wt_installed(),
        _ => true,
    }
}

/// terminal_options 会随每次设置读取重建，而探测 wt 需要派生 where 子进程；
/// 结果缓存到进程生命周期，避免反复派生（新装 wt 后需重启应用才会出现）。
#[cfg(target_os = "windows")]
fn wt_installed() -> bool {
    static INSTALLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *INSTALLED.get_or_init(|| command_exists("wt"))
}

/// terminal_options 会随每次设置读取重建，而每项探测都要派生 which 子进程；
/// 结果随候选列表整体缓存到进程生命周期，避免反复派生（新装终端后需重启
/// 应用才会出现在选项里；恢复会话时的探测不走此缓存，保持即时感知）。
#[cfg(all(unix, not(target_os = "macos")))]
fn option_installed(value: &str) -> bool {
    static CACHE: std::sync::OnceLock<Vec<(&'static str, bool)>> = std::sync::OnceLock::new();
    if matches!(value, "auto" | "custom") {
        return true;
    }
    let cache = CACHE.get_or_init(|| {
        terminal_option_values()
            .iter()
            .map(|(name, _)| (*name, command_exists(name)))
            .collect()
    });
    cache
        .iter()
        .any(|(name, installed)| *name == value && *installed)
}

#[cfg(target_os = "macos")]
fn terminal_option_values() -> &'static [(&'static str, &'static str)] {
    &[
        ("auto", "Auto"),
        ("terminal", "Terminal.app"),
        ("iterm", "iTerm2"),
        ("custom", "Custom"),
    ]
}

#[cfg(target_os = "windows")]
fn terminal_option_values() -> &'static [(&'static str, &'static str)] {
    &[
        ("auto", "Auto"),
        ("cmd", "Command Prompt"),
        ("wt", "Windows Terminal"),
        ("custom", "Custom"),
    ]
}

#[cfg(all(unix, not(target_os = "macos")))]
fn terminal_option_values() -> &'static [(&'static str, &'static str)] {
    &[
        ("auto", "Auto"),
        ("kgx", "GNOME Console"),
        ("gnome-terminal", "GNOME Terminal"),
        ("ptyxis", "Ptyxis"),
        ("konsole", "Konsole"),
        ("alacritty", "Alacritty"),
        ("kitty", "kitty"),
        ("wezterm", "WezTerm"),
        ("xterm", "XTerm"),
        ("custom", "Custom"),
    ]
}

/// 打开一个新终端窗口，在会话原 cwd 下执行恢复命令。
/// `terminal` 来自常规设置；"auto" 或未知值按平台默认顺序探测，
/// "custom" 使用 `custom` 指定的应用名称或可执行文件路径。
/// 返回实际下发的命令文本，供前端展示。
pub fn resume_session(summary: &Value, terminal: &str, custom: &str) -> Result<Value, ApiError> {
    let command = resume_command(summary).map_err(ApiError::invalid)?;
    let cwd = summary["cwd"].as_str().unwrap_or_default();

    if terminal == "custom" && custom.trim().is_empty() {
        return Err(ApiError::invalid("请先在设置中填写自定义终端"));
    }
    spawn_in_terminal(&command, cwd, terminal, custom.trim())?;
    Ok(json!({ "ok": true, "command": command }))
}

fn resume_command(summary: &Value) -> Result<String, String> {
    let (template, id) = resume_target(summary)?;
    match summary["source_kind"].as_str().unwrap_or_default() {
        "qoder" | "qoder_cn" => qoder_resume_from_summary(summary, id),
        "hermes" => hermes_resume_command(summary, id),
        "copilot" => copilot_resume_command(
            Path::new(summary["file_path"].as_str().unwrap_or_default()),
            id,
        )
        .ok_or_else(|| "无法确认 Copilot 会话对应的恢复目录".to_string()),
        "kilo" => kilo_resume_from_summary(summary, id, &|name| command_exists(name)),
        "deepseek" => deepseek_resume_from_summary(summary, id, &|name| command_exists(name)),
        "kiro" => kiro_resume_from_summary(summary, id, &|name| command_exists(name)),
        "pi" => {
            let default_root =
                dirs::home_dir().map(|home| home.join(".pi").join("agent").join("sessions"));
            pi_resume_command(summary, id, default_root.as_deref())
        }
        "omp" => {
            let default_root =
                dirs::home_dir().map(|home| home.join(".omp").join("agent").join("sessions"));
            omp_resume_command(summary, id, default_root.as_deref())
        }
        "claude_code" => {
            let default_root = dirs::home_dir().map(|home| home.join(".claude").join("projects"));
            claude_resume_command(summary, id, default_root.as_deref())
        }
        "antigravity" => antigravity_resume_command(summary, id, &agy_supports_conversation_flag),
        _ => Ok(format!("{template} {id}")),
    }
}

fn kilo_resume_from_summary(
    summary: &Value,
    id: &str,
    installed: &dyn Fn(&str) -> bool,
) -> Result<String, String> {
    if !installed("kilo") {
        return Err("未找到 Kilo CLI（kilo），请先安装后再恢复".to_string());
    }
    kilo_resume_command(
        Path::new(summary["file_path"].as_str().unwrap_or_default()),
        id,
    )
    .ok_or_else(|| "无法确认 Kilo 会话对应的数据库路径，请重新扫描后再恢复".to_string())
}

fn kiro_resume_from_summary(
    summary: &Value,
    id: &str,
    installed: &dyn Fn(&str) -> bool,
) -> Result<String, String> {
    if summary["kiro_variant"].as_str() != Some("cli_local") {
        return Err("仅 Kiro CLI 本地数据库会话支持 --resume-id 恢复".to_string());
    }
    if !installed("kiro-cli") {
        return Err("未找到 Kiro CLI（kiro-cli），请先安装后再恢复".to_string());
    }
    kiro_resume_command(
        Path::new(summary["file_path"].as_str().unwrap_or_default()),
        id,
    )
    .ok_or_else(|| "无法确认 Kiro CLI 本地数据根，请重新扫描后再恢复".to_string())
}

fn deepseek_resume_from_summary(
    summary: &Value,
    id: &str,
    installed: &dyn Fn(&str) -> bool,
) -> Result<String, String> {
    if !installed("dsh") {
        return Err("未找到 DeepSeek Harness CLI（dsh），请先安装后再恢复".to_string());
    }
    deepseek_resume_command(
        Path::new(summary["file_path"].as_str().unwrap_or_default()),
        id,
    )
    .ok_or_else(|| "无法确认 DeepSeek 会话对应的 DSH_HOME，请重新扫描后再恢复".to_string())
}

/// 从会话文件路径推导 Qoder CLI 数据根。会话文件位于
/// `<数据根>/projects/<slug>/<id>.jsonl`（workbuddy::sessions_root 的互逆推导）；
/// 找不到 projects 层级说明该根不是标准布局，返回 None 让调用方拒绝恢复，
/// 而不是猜测数据根把会话恢复到另一套数据上。
fn qoder_config_dir(file_path: &Path) -> Option<PathBuf> {
    if !is_safe_absolute_path(file_path) {
        return None;
    }
    let projects = file_path.parent()?.parent()?;
    if projects.file_name()?.to_str()? != "projects" {
        return None;
    }
    projects
        .parent()
        .map(Path::to_path_buf)
        .filter(|root| is_safe_absolute_path(root))
}

/// Qoder 恢复命令构造。新版官方 CLI 为 `qoder`，支持 `--config-dir` 显式指定
/// 数据根，始终携带以对齐扫描根；旧别名 qodercli/qoderclicn 的能力未证实，
/// 仅在数据根为对应平台默认值时兜底，否则拒绝恢复。
fn qoder_resume_command(
    kind: &str,
    id: &str,
    config_dir: &Path,
    installed: &dyn Fn(&str) -> bool,
) -> Result<String, String> {
    qoder_resume_command_for_platform(kind, id, config_dir, installed, cfg!(target_os = "windows"))
}

fn qoder_resume_command_for_platform(
    kind: &str,
    id: &str,
    config_dir: &Path,
    installed: &dyn Fn(&str) -> bool,
    is_windows: bool,
) -> Result<String, String> {
    if !is_safe_absolute_path(config_dir) {
        return Err("Qoder 配置根目录必须是安全绝对路径，已拒绝恢复".to_string());
    }
    let cn = kind == "qoder_cn";
    let legacy = if cn { "qoderclicn" } else { "qodercli" };
    let default_root = dirs::home_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join(if cn { ".qoder-cn" } else { ".qoder" });
    if installed("qoder") {
        if is_windows && !is_safe_windows_cmd_path(config_dir) {
            return Err(
                "Qoder 配置路径包含 Windows cmd 不安全字符（如 %、! 或引号），请复制会话 ID 后手动恢复"
                    .to_string(),
            );
        }
        return Ok(format!(
            "qoder --config-dir {} --resume {id}",
            quote_terminal_path(config_dir)
        ));
    }
    if installed(legacy) {
        if config_dir == default_root {
            return Ok(format!("{legacy} --resume {id}"));
        }
        return Err(format!(
            "检测到旧版 {legacy}，无法对齐自定义数据根；请安装新版 qoder CLI 后重试"
        ));
    }
    Err(if cn {
        "未找到可恢复 Qoder CN 会话的 CLI（尝试 qoderclicn 或 qoder）".to_string()
    } else {
        "未找到 Qoder CLI（尝试 qoder 或 qodercli）".to_string()
    })
}

/// 汇总 summary 中的会话文件路径与当前机器的 CLI 安装情况，构造 Qoder 恢复命令。
fn qoder_resume_from_summary(summary: &Value, id: &str) -> Result<String, String> {
    let kind = summary["source_kind"].as_str().unwrap_or_default();
    let file_path = summary["file_path"].as_str().unwrap_or_default();
    let config_dir = qoder_config_dir(Path::new(file_path))
        .ok_or_else(|| "无法从会话文件定位 Qoder CLI 数据根，请重新扫描后再恢复".to_string())?;
    qoder_resume_command(kind, id, &config_dir, &|name| command_exists(name))
}

/// Hermes 恢复命令：命名 profile 是独立数据目录，用官方 wrapper 的
/// `-p <profile>` 指向它；主库会话直接按 id 恢复。
fn hermes_resume_command(summary: &Value, id: &str) -> Result<String, String> {
    hermes_resume_command_in_root(summary, id, &crate::sessions::hermes_default_root())
}

fn hermes_normalized_root(root: &Path) -> &Path {
    if root
        .parent()
        .and_then(Path::file_name)
        .and_then(|name| name.to_str())
        == Some("profiles")
    {
        root.parent().and_then(Path::parent).unwrap_or(root)
    } else {
        root
    }
}

pub(crate) fn hermes_database_matches_root(
    database: &Path,
    profile: Option<&str>,
    root: &Path,
) -> bool {
    // 上游将 profile 形状的 HERMES_HOME 解析回其根目录；显式 -p 再选择该根下的库。
    let root = hermes_normalized_root(root);
    let expected = match profile {
        Some(profile) if is_safe_profile_name(profile) => {
            root.join("profiles").join(profile).join("state.db")
        }
        Some(_) => return false,
        None => root.join("state.db"),
    };
    is_safe_absolute_path(root) && database == expected
}

fn hermes_resume_command_in_root(summary: &Value, id: &str, root: &Path) -> Result<String, String> {
    let profile = summary["profile"].as_str();
    let database = Path::new(summary["file_path"].as_str().unwrap_or_default());
    if !hermes_database_matches_root(database, profile, root) {
        return Err("Hermes 数据目录或 profile 已变更，请重新扫描后再恢复".to_string());
    }
    let normalized_root = hermes_normalized_root(root);
    let profile_arg = profile.unwrap_or("default");
    #[cfg(unix)]
    {
        // 已有终端进程不保证继承 GUI 的 HERMES_HOME，像 Copilot 一样显式绑定根与 profile。
        ResumeSpec::new("hermes")
            .with_env(
                "HERMES_HOME",
                normalized_root.to_string_lossy().into_owned(),
            )
            .arg("-p")
            .safe_id(profile_arg)
            .arg("--resume")
            .safe_id(id)
            .format_command()
    }
    #[cfg(target_os = "windows")]
    {
        // Windows 终端无法安全注入自定义 HERMES_HOME，仅在平台默认目录且路径安全时开放。
        let platform_default = dirs::data_local_dir()
            .map(|dir| dir.join("hermes"))
            .or_else(|| dirs::home_dir().map(|home| home.join(".hermes")));
        if platform_default.as_deref() != Some(normalized_root)
            || !is_safe_windows_cmd_path(normalized_root)
        {
            return Err(
                "Windows 终端暂不支持自定义 Hermes 数据根，请复制会话 ID 后手动恢复".to_string(),
            );
        }
        ResumeSpec::new("hermes")
            .arg("-p")
            .safe_id(profile_arg)
            .arg("--resume")
            .safe_id(id)
            .format_command()
    }
}

/// `--config-dir` 的路径按目标 shell 转义：Windows 终端统一走 `cmd /k`（双引号），
/// 其余平台经 `bash -c` 执行（单引号）。
#[cfg(target_os = "windows")]
fn quote_terminal_path(path: &Path) -> String {
    cmd_quote(&path.to_string_lossy())
}

/// `--config-dir` 的路径按目标 shell 转义（见 Windows 版说明）。
#[cfg(not(target_os = "windows"))]
fn quote_terminal_path(path: &Path) -> String {
    shell_quote(&path.to_string_lossy())
}

#[cfg(target_os = "macos")]
fn spawn_in_terminal(
    command: &str,
    cwd: &str,
    terminal: &str,
    custom: &str,
) -> Result<(), ApiError> {
    let line = if cwd.is_empty() {
        command.to_string()
    } else {
        format!("cd {} && {}", shell_quote(cwd), command)
    };
    if terminal == "custom" {
        return spawn_custom_macos(&line, custom);
    }
    // AppleScript 字符串字面量：转义反斜杠与双引号。
    let script_line = line.replace('\\', "\\\\").replace('"', "\\\"");
    let use_iterm = match terminal {
        "iterm" => {
            if !iterm_installed() {
                return Err(ApiError::invalid("iTerm2 未安装"));
            }
            true
        }
        "terminal" => false,
        _ => iterm_installed(),
    };
    let script = if use_iterm {
        format!(
            "tell application \"iTerm\"\n\
             activate\n\
             create window with default profile command \"{script_line}\"\n\
             end tell"
        )
    } else {
        format!("tell application \"Terminal\" to do script \"{script_line}\"")
    };
    let output = Command::new("osascript")
        .arg("-e")
        .arg(&script)
        .output()
        .map_err(|error| ApiError::from(format!("无法启动终端：{error}")))?;
    if output.status.success() {
        return Ok(());
    }
    Err(osascript_failure_error(&String::from_utf8_lossy(
        &output.stderr,
    )))
}

/// osascript 控制终端受 macOS 自动化授权（TCC）约束，被拒时以 -1743 失败，
/// 笼统的"拒绝执行"会让用户无从排查，这里区分授权问题并给出系统设置的修复路径。
#[cfg(target_os = "macos")]
fn osascript_failure_error(stderr: &str) -> ApiError {
    let detail = stderr.trim();
    if detail.contains("-1743") || detail.contains("Not authorized") {
        return ApiError::from(
            "macOS 未授权控制终端：请在 系统设置 → 隐私与安全性 → 自动化 中允许 AllSessions 控制对应终端",
        );
    }
    if detail.is_empty() {
        return ApiError::from("终端拒绝了恢复命令");
    }
    ApiError::from(format!("终端拒绝了恢复命令：{detail}"))
}

#[cfg(target_os = "macos")]
fn iterm_installed() -> bool {
    std::path::Path::new("/Applications/iTerm.app").is_dir()
        || dirs::home_dir()
            .map(|home| home.join("Applications/iTerm.app").is_dir())
            .unwrap_or(false)
}

/// 自定义终端（Ghostty、Warp 等）：优先 `open -na <App> --args -e bash -c <line>`
/// （覆盖支持 -e 的终端），失败时回退到 .command 文件 + `open -a`。
#[cfg(target_os = "macos")]
fn spawn_custom_macos(line: &str, app: &str) -> Result<(), ApiError> {
    let via_args = Command::new("open")
        .args(["-na", app, "--args", "-e", "bash", "-c", line])
        .status();
    if matches!(via_args, Ok(status) if status.success()) {
        return Ok(());
    }
    spawn_via_command_file(line, app)
}

/// 写入临时 .command 脚本并用指定应用打开；Terminal.app/iTerm 及注册了
/// .command 的终端都能处理。脚本执行后自删。
#[cfg(target_os = "macos")]
fn spawn_via_command_file(line: &str, app: &str) -> Result<(), ApiError> {
    use std::os::unix::fs::PermissionsExt;
    let path =
        std::env::temp_dir().join(format!("allsessions-resume-{}.command", std::process::id()));
    let script = format!(
        "#!/bin/sh\n{}\nrm -f {}\n",
        line,
        shell_quote(&path.to_string_lossy())
    );
    std::fs::write(&path, script)
        .map_err(|error| ApiError::from(format!("无法创建恢复脚本：{error}")))?;
    let mut permissions = std::fs::metadata(&path)
        .map_err(|error| ApiError::from(format!("无法读取恢复脚本：{error}")))?
        .permissions();
    permissions.set_mode(0o755);
    std::fs::set_permissions(&path, permissions)
        .map_err(|error| ApiError::from(format!("无法设置恢复脚本权限：{error}")))?;
    let status = Command::new("open")
        .args(["-a", app])
        .arg(&path)
        .status()
        .map_err(|error| ApiError::from(format!("无法启动终端：{error}")))?;
    if status.success() {
        Ok(())
    } else {
        let _ = std::fs::remove_file(&path);
        Err(ApiError::from(format!("无法通过 {app} 打开恢复脚本")))
    }
}

#[cfg(target_os = "windows")]
fn spawn_in_terminal(
    command: &str,
    cwd: &str,
    terminal: &str,
    custom: &str,
) -> Result<(), ApiError> {
    if terminal == "custom" {
        // 约定：<可执行文件> cmd /k <命令>，与 wt 的参数形式一致。
        let mut cmd = Command::new(custom);
        cmd.args(["cmd", "/k", command]);
        if !cwd.is_empty() {
            cmd.current_dir(cwd);
        }
        return cmd
            .spawn()
            .map(|_| ())
            .map_err(|error| ApiError::from(format!("无法启动终端：{error}")));
    }
    // Windows Terminal：wt -d <目录> cmd /k <命令>；目录作为独立 argv 无需转义。
    let spawn_wt = || -> Result<(), std::io::Error> {
        let mut args: Vec<String> = Vec::new();
        if !cwd.is_empty() {
            args.push("-d".to_string());
            args.push(cwd.to_string());
        }
        args.push("cmd".to_string());
        args.push("/k".to_string());
        args.push(command.to_string());
        Command::new("wt").args(&args).spawn().map(|_| ())
    };
    // start "标题" /d "目录" cmd /k <命令>
    let spawn_cmd = || -> Result<(), std::io::Error> {
        let mut args = vec![
            "/c".to_string(),
            "start".to_string(),
            "\"AllSessions\"".to_string(),
        ];
        if !cwd.is_empty() {
            args.push("/d".to_string());
            args.push(cmd_quote(cwd));
        }
        args.push("cmd".to_string());
        args.push("/k".to_string());
        args.push(command.to_string());
        let mut console = Command::new("cmd");
        // start 会为恢复的会话单独创建新终端窗口，外层 cmd 自身保持静默。
        crate::platform::hide_console(&mut console);
        console.args(&args).spawn().map(|_| ())
    };
    let result = match terminal {
        "wt" => spawn_wt(),
        "cmd" => spawn_cmd(),
        _ => spawn_wt().or_else(|_| spawn_cmd()),
    };
    result.map_err(|error| ApiError::from(format!("无法启动终端：{error}")))
}

#[cfg(all(unix, not(target_os = "macos")))]
fn spawn_in_terminal(
    command: &str,
    cwd: &str,
    terminal: &str,
    custom: &str,
) -> Result<(), ApiError> {
    let mut line = String::new();
    if !cwd.is_empty() {
        line.push_str(&format!("cd {} && ", shell_quote(cwd)));
    }
    line.push_str(command);
    // 命令结束后保留窗口，便于查看错误输出。
    line.push_str("; exec ${SHELL:-sh}");

    // (可执行名, 执行参数前缀)。bash -c 是各终端通用的执行方式。
    const TERMINALS: &[(&str, &[&str])] = &[
        ("kgx", &["--"]),
        ("gnome-terminal", &["--"]),
        ("ptyxis", &["--"]),
        ("konsole", &["-e"]),
        ("alacritty", &["-e"]),
        ("kitty", &[]),
        ("wezterm", &["start", "--"]),
        ("xterm", &["-e"]),
    ];
    if terminal == "custom" {
        // 约定：<可执行文件> bash -c <line>，覆盖 Alacritty/kitty 风格；
        // 需要 -e 的终端请改用预设选项。
        return Command::new(custom)
            .args(["bash", "-c", &line])
            .spawn()
            .map(|_| ())
            .map_err(|error| ApiError::from(format!("无法启动终端：{error}")));
    }
    let candidates: Vec<(&str, &[&str])> = match terminal {
        "auto" | "" => TERMINALS.to_vec(),
        explicit => match TERMINALS.iter().find(|(name, _)| *name == explicit) {
            Some(entry) => vec![*entry],
            None => return Err(ApiError::invalid("未知的终端应用")),
        },
    };
    for (name, prefix) in candidates {
        if !command_exists(name) {
            continue;
        }
        let result = Command::new(name)
            .args(prefix.iter())
            .args(["bash", "-c", &line])
            .spawn();
        match result {
            Ok(_) => return Ok(()),
            Err(_) => continue,
        }
    }
    Err(ApiError::from("未找到可用的终端模拟器"))
}

#[cfg(unix)]
fn command_exists(name: &str) -> bool {
    Command::new("which")
        .arg(name)
        .output()
        .map(|output| output.status.success())
        .unwrap_or(false)
}

#[cfg(target_os = "windows")]
fn command_exists(name: &str) -> bool {
    let mut command = Command::new("where");
    crate::platform::hide_console(&mut command);
    command
        .arg(name)
        .output()
        .map(|output| output.status.success())
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    // 构造跨平台的合成绝对路径；Windows 的 /fixtures 没有盘符，
    // Path::is_absolute() 会正确拒绝它。这里只测试路径，不访问磁盘。
    fn fixture_path(relative: &str) -> PathBuf {
        #[cfg(target_os = "windows")]
        let root = PathBuf::from(r"C:\fixtures");
        #[cfg(unix)]
        let root = PathBuf::from("/fixtures");
        relative.split('/').fold(root, |path, part| path.join(part))
    }

    #[test]
    fn 各来源的恢复命令与前端一致() {
        for (kind, id, template) in [
            ("grok", "abc", "grok --resume"),
            ("opencode", "ses_abc", "opencode --session"),
            ("kilo", "ses_abc", "kilo --session"),
            ("pi", "abc", "pi --session"),
            ("omp", "abc", "omp --resume"),
            ("claude_code", "abc", "claude --resume"),
            ("codex", "abc", "codex resume"),
            ("codex_archived", "abc", "codex resume"),
            ("zcode", "abc", "zcode --resume"),
            ("hermes", "abc", "hermes -p default --resume"),
            ("deepseek", "session-abc", "dsh tui --resume"),
            ("codebuddy", "abc", "codebuddy --resume"),
            ("qoder", "abc", "qoder --resume"),
            ("qoder_cn", "abc", "qoderclicn --resume"),
            ("minimax_code", "abc", "mcode --session"),
            ("devin", "trusted-judo", "devin --resume"),
            ("antigravity", "conv-123", "agy --conversation"),
        ] {
            let summary = json!({"source_kind":kind,"id":id,"resume_supported":true});
            assert_eq!(resume_target(&summary), Ok((template, id)), "{kind}");
        }
        let unknown = json!({"source_kind":"unknown","id":"abc"});
        assert_eq!(resume_target(&unknown), Err("该会话不支持终端恢复"));
    }

    #[test]
    fn qoder数据根从会话文件路径推导() {
        let custom = fixture_path("qoder-root");
        assert_eq!(
            qoder_config_dir(&custom.join("projects/demo/same.jsonl")),
            Some(custom.to_path_buf())
        );
        assert_eq!(
            qoder_config_dir(&custom.join("projects/projects/same.jsonl")),
            Some(custom.to_path_buf())
        );
        assert_eq!(
            qoder_config_dir(&custom.join("projects/demo/nested/same.jsonl")),
            None
        );
        // 非标准布局（无 projects 层级）不猜测数据根。
        assert_eq!(qoder_config_dir(&fixture_path("other/same.jsonl")), None);
        assert_eq!(qoder_config_dir(Path::new("")), None);
    }

    #[test]
    fn qoder恢复命令按安装能力与数据根构造() {
        let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("."));
        let custom = home.join("allsessions-qoder-fixture");
        let all = |name: &str| matches!(name, "qoder" | "qodercli" | "qoderclicn");
        // 新版 CLI：始终显式携带 --config-dir 对齐扫描根。
        assert_eq!(
            qoder_resume_command("qoder", "abc", &custom, &all).unwrap(),
            format!(
                "qoder --config-dir {} --resume abc",
                quote_terminal_path(&custom)
            )
        );
        // 旧别名仅在数据根为平台默认值时兜底。
        assert_eq!(
            qoder_resume_command("qoder", "abc", &home.join(".qoder"), &|name| name
                == "qodercli")
            .unwrap(),
            "qodercli --resume abc"
        );
        assert!(qoder_resume_command("qoder", "abc", &custom, &|name| name == "qodercli").is_err());
        assert!(qoder_resume_command("qoder", "abc", &custom, &|_| false).is_err());
        assert_eq!(
            qoder_resume_command("qoder_cn", "abc", &home.join(".qoder-cn"), &|name| name
                == "qoderclicn")
            .unwrap(),
            "qoderclicn --resume abc"
        );
        assert!(
            qoder_resume_command("qoder_cn", "abc", &custom, &|name| name == "qoderclicn").is_err()
        );
        // CN 侧旧别名缺失时由新版 qoder 携带 CN 数据根接管。
        assert_eq!(
            qoder_resume_command("qoder_cn", "abc", &home.join(".qoder-cn"), &|name| name
                == "qoder")
            .unwrap(),
            format!(
                "qoder --config-dir {} --resume abc",
                quote_terminal_path(&home.join(".qoder-cn"))
            )
        );
    }

    #[test]
    fn hermes恢复命令携带命名profile且校验安全字符() {
        let root_a = std::env::temp_dir().join("hermes-fixture-a");
        let root_b = std::env::temp_dir().join("hermes-fixture-b");
        let profile_a = json!({"source_kind":"hermes","id":"abc","profile":"coder","file_path":root_a.join("profiles/coder/state.db"),"resume_supported":true});
        let profile_b = json!({"source_kind":"hermes","id":"abc","profile":"coder","file_path":root_b.join("profiles/coder/state.db"),"resume_supported":true});
        #[cfg(unix)]
        {
            assert_eq!(
                hermes_resume_command_in_root(&profile_a, "abc", &root_a).unwrap(),
                format!(
                    "env HERMES_HOME={} hermes -p coder --resume abc",
                    shell_quote(&root_a.to_string_lossy())
                )
            );
            // 多个根下存在同名 profile 时，命令显式绑定各自的 HERMES_HOME，避免误恢复到另一根。
            assert_eq!(
                hermes_resume_command_in_root(&profile_b, "abc", &root_b).unwrap(),
                format!(
                    "env HERMES_HOME={} hermes -p coder --resume abc",
                    shell_quote(&root_b.to_string_lossy())
                )
            );
            let main_db = json!({"source_kind":"hermes","id":"abc","file_path":root_a.join("state.db"),"resume_supported":true});
            assert_eq!(
                hermes_resume_command_in_root(&main_db, "abc", &root_a).unwrap(),
                format!(
                    "env HERMES_HOME={} hermes -p default --resume abc",
                    shell_quote(&root_a.to_string_lossy())
                )
            );
            assert_eq!(
                hermes_resume_command_in_root(&profile_a, "abc", &root_a.join("profiles/coder"))
                    .unwrap(),
                format!(
                    "env HERMES_HOME={} hermes -p coder --resume abc",
                    shell_quote(&root_a.to_string_lossy())
                )
            );
            // 原 summary 即使仍有 true，环境已换时也决不能恢复另一套库。
            assert!(hermes_resume_command_in_root(&profile_a, "abc", &root_b).is_err());
            assert!(hermes_resume_command_in_root(&main_db, "abc", &root_b).is_err());
        }
        #[cfg(target_os = "windows")]
        {
            // Windows 自定义根保守禁用。
            assert!(hermes_resume_command_in_root(&profile_a, "abc", &root_a).is_err());
            assert!(hermes_resume_command_in_root(&profile_b, "abc", &root_b).is_err());
        }
        for profile_name in ["-p", "a;b", "a/b", "中文", "Coder", "default", "coder.work"] {
            assert!(
                !is_safe_profile_name(profile_name),
                "{profile_name} 不应通过 profile 名校验"
            );
        }
        assert!(is_safe_profile_name("coder-work_2"));
    }

    #[test]
    fn hermes恢复门控要求resume_supported标记() {
        // 扫描端仅在默认环境（HERMES_HOME 或平台默认目录）标记可恢复；
        // 非默认环境的库未标记时拒绝生成命令。
        let gated = json!({"source_kind":"hermes","id":"abc","resume_supported":false});
        assert_eq!(resume_target(&gated), Err("该会话不支持终端恢复"));
        assert!(!session_resume_supported(&gated));
    }

    #[test]
    fn 恢复支持标记与命令模板同源() {
        for kind in [
            "claude_code",
            "codex",
            "codex_archived",
            "gemini",
            "grok",
            "pi",
            "omp",
            "kimi",
            "opencode",
            "zcode",
            "devin",
            "hermes",
            "minimax_code",
            "antigravity",
            "qoder",
            "qoder_cn",
        ] {
            assert!(
                session_resume_supported(
                    &json!({"source_kind":kind,"id":"example-session","resume_supported":true})
                ),
                "{kind} 应支持恢复"
            );
        }
        for kind in [
            "cursor",
            "vscode_copilot",
            "claude_cowork",
            "qoder_ide",
            "qoder_desktop",
        ] {
            assert!(
                !session_resume_supported(
                    &json!({"source_kind":kind,"id":"example-session","resume_supported":true})
                ),
                "{kind} 不应支持恢复"
            );
        }
        // kilo 和 deepseek 缺少合法绝对路径时不应允许恢复。
        for kind in ["kilo", "deepseek"] {
            assert!(
                !session_resume_supported(
                    &json!({"source_kind":kind,"id":"example-session","resume_supported":true})
                ),
                "{kind} 缺少合法文件路径时不应支持恢复"
            );
        }
        let desktop = json!({"source_kind":"devin","id":"11111111-1111-4111-8111-111111111111","resume_supported":false});
        assert!(!session_resume_supported(&desktop));
        assert!(resume_session(&desktop, "auto", "").is_err());
    }

    #[test]
    fn copilot_恢复拒绝非标准目录或不匹配的会话() {
        let root = std::env::temp_dir();
        for path in [
            root.join("export").join("id").join("events.jsonl"),
            root.join("session-state")
                .join("other")
                .join("events.jsonl"),
            root.join("session-state").join("id").join("workspace.yaml"),
        ] {
            let summary = json!({"source_kind":"copilot", "id":"id", "file_path":path, "resume_supported":true});
            assert!(!session_resume_supported(&summary));
            assert!(resume_session(&summary, "auto", "").is_err());
        }
        assert!(copilot_resume_command(Path::new("session-state/id/events.jsonl"), "id").is_none());
    }

    #[test]
    #[cfg(unix)]
    fn copilot_恢复显式指定并转义选中会话的_home() {
        let path = Path::new("/tmp/custom home's $data/session-state/id/events.jsonl");
        let summary =
            json!({"source_kind":"copilot", "id":"id", "file_path":path, "resume_supported":true});
        assert_eq!(
            resume_command(&summary).unwrap(),
            "env COPILOT_HOME='/tmp/custom home'\\''s $data' copilot --resume id"
        );
        assert!(session_resume_supported(&summary));
    }

    #[test]
    #[cfg(target_os = "windows")]
    fn copilot_恢复仅保留默认目录() {
        let path = dirs::home_dir()
            .unwrap()
            .join(".copilot")
            .join("session-state")
            .join("id")
            .join("events.jsonl");
        assert_eq!(
            copilot_resume_command(&path, "id").as_deref(),
            Some("copilot --resume id")
        );
        let other = std::env::temp_dir()
            .join("different-home")
            .join("session-state")
            .join("id")
            .join("events.jsonl");
        assert!(copilot_resume_command(&other, "id").is_none());
    }

    #[test]
    #[cfg(unix)]
    fn shell_引号转义单引号() {
        assert_eq!(shell_quote("/a/b c"), "'/a/b c'");
        assert_eq!(shell_quote("a'b"), "'a'\\''b'");
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn osascript_失败区分自动化授权与未知原因() {
        let denied = osascript_failure_error(
            "65:75: execution error: Not authorized to send Apple events to System Events. (-1743)",
        );
        assert!(denied.message.contains("隐私与安全性"));
        assert_eq!(
            osascript_failure_error("  \n"),
            ApiError::from("终端拒绝了恢复命令")
        );
        let other = osascript_failure_error("execution error: 无此应用");
        assert!(other.message.contains("execution error"));
    }

    #[test]
    fn 会话_id_校验拒绝危险字符() {
        assert!(is_safe_session_id("0190abcd-1234-7def-8000-aaaaaaaaaaaa"));
        assert!(is_safe_session_id("session_2026.01:01"));
        assert!(!is_safe_session_id(""));
        assert!(!is_safe_session_id("id; rm -rf /"));
        assert!(!is_safe_session_id("$(whoami)"));
        assert!(!is_safe_session_id("a b"));
    }

    #[test]
    fn kilo_恢复命令按数据库路径对齐并校验安装() {
        let default_db = fixture_path("default/kilo.db");
        assert_eq!(
            kilo_resume_command_with_default(&default_db, "ses_1", Some(&default_db)).as_deref(),
            Some("kilo --session ses_1")
        );
        let custom_db = fixture_path("custom/kilo-alt.db");
        #[cfg(unix)]
        assert_eq!(
            kilo_resume_command_with_default(&custom_db, "ses_1", Some(&default_db)).as_deref(),
            Some("env KILO_DB='/fixtures/custom/kilo-alt.db' kilo --session ses_1")
        );
        #[cfg(target_os = "windows")]
        assert!(kilo_resume_command_with_default(&custom_db, "ses_1", Some(&default_db)).is_none());
        // 非法文件扩展名或相对路径拒绝（错误扩展名也使用绝对路径）。
        assert!(
            kilo_resume_command_with_default(&fixture_path("kilo.txt"), "ses_1", None).is_none()
        );
        assert!(kilo_resume_command_with_default(Path::new("kilo.db"), "ses_1", None).is_none());
        let summary = json!({"source_kind":"kilo","id":"ses_1","file_path":custom_db,"resume_supported":true});
        assert!(kilo_resume_from_summary(&summary, "ses_1", &|_| false).is_err());
    }

    #[test]
    fn omp_pi_qoder_claude_antigravity_deepseek_按来源根目录与安全边界构造恢复命令() {
        // Pi: 默认根传 ID，自定义根传已验证的绝对文件路径，避免同 ID 冲突。
        let pi_default = fixture_path("home/.pi/agent/sessions");
        let pi_in_default =
            json!({"source_kind":"pi","id":"p1","file_path":pi_default.join("demo/p1.jsonl")});
        assert_eq!(
            pi_resume_command(&pi_in_default, "p1", Some(&pi_default)).unwrap(),
            "pi --session p1"
        );
        let pi_custom_path = fixture_path("custom pi/demo/p1.jsonl");
        let pi_custom = json!({"source_kind":"pi","id":"p1","file_path":pi_custom_path});
        assert_eq!(
            pi_resume_command(&pi_custom, "p1", Some(&pi_default)).unwrap(),
            format!("pi --session {}", quote_terminal_path(&pi_custom_path))
        );

        // OMP: 默认根传 --resume；自定义目录无 profile 证据时保守拒绝，有明确 profile 时显式传参。
        let omp_default = fixture_path("home/.omp/agent/sessions");
        let omp_in_default =
            json!({"source_kind":"omp","id":"s1","file_path":omp_default.join("proj/s1.jsonl")});
        assert_eq!(
            omp_resume_command(&omp_in_default, "s1", Some(&omp_default)).unwrap(),
            "omp --resume s1"
        );
        let omp_custom_path = fixture_path("custom-omp/proj/s1.jsonl");
        let omp_custom_no_profile =
            json!({"source_kind":"omp","id":"s1","file_path":omp_custom_path});
        assert!(omp_resume_command(&omp_custom_no_profile, "s1", Some(&omp_default)).is_err());
        let omp_custom_with_profile =
            json!({"source_kind":"omp","id":"s1","profile":"work","file_path":omp_custom_path});
        assert_eq!(
            omp_resume_command(&omp_custom_with_profile, "s1", Some(&omp_default)).unwrap(),
            format!(
                "omp --profile work --session-dir {} --resume s1",
                quote_terminal_path(omp_custom_path.parent().unwrap())
            )
        );

        // Qoder: 拒绝相对根；空格/引号安全转义；Windows 下拒绝含 % 或 ! 或引号的路径。
        assert!(qoder_config_dir(Path::new("relative/projects/demo/s1.jsonl")).is_none());
        assert!(
            qoder_resume_command_for_platform(
                "qoder",
                "s1",
                Path::new("relative/qoder"),
                &|name| name == "qoder",
                false
            )
            .is_err()
        );
        let qoder_spaced = fixture_path("qoder dir 'quote'/root");
        assert_eq!(
            qoder_resume_command_for_platform(
                "qoder",
                "s1",
                &qoder_spaced,
                &|name| name == "qoder",
                false
            )
            .unwrap(),
            format!(
                "qoder --config-dir {} --resume s1",
                quote_terminal_path(&qoder_spaced)
            )
        );
        // Windows 的空格及单引号允许通过；危险字符的用例必须先通过绝对路径校验，
        // 避免由前置校验拒绝而误判 cmd 安全分支已经覆盖。
        assert!(
            qoder_resume_command_for_platform(
                "qoder",
                "s1",
                &qoder_spaced,
                &|name| name == "qoder",
                true
            )
            .is_ok()
        );
        for relative in ["%TEMP%/qoder", "!BANG!/qoder", "bad\"quote/qoder"] {
            let unsafe_path = fixture_path(relative);
            assert!(is_safe_absolute_path(&unsafe_path));
            let error = qoder_resume_command_for_platform(
                "qoder",
                "s1",
                &unsafe_path,
                &|name| name == "qoder",
                true,
            )
            .unwrap_err();
            assert!(error.contains("Windows cmd"), "{error}");
        }

        // Claude Code: 默认根传 UUID，自定义根传绝对转录路径。
        let claude_default = fixture_path("home/.claude/projects");
        let claude_in_default = json!({"source_kind":"claude_code","id":"uuid-1","file_path":claude_default.join("demo/uuid-1.jsonl")});
        assert_eq!(
            claude_resume_command(&claude_in_default, "uuid-1", Some(&claude_default)).unwrap(),
            "claude --resume uuid-1"
        );
        let claude_custom_path = fixture_path("alt-claude/demo/uuid-1.jsonl");
        let claude_custom =
            json!({"source_kind":"claude_code","id":"uuid-1","file_path":claude_custom_path});
        assert_eq!(
            claude_resume_command(&claude_custom, "uuid-1", Some(&claude_default)).unwrap(),
            format!(
                "claude --resume {}",
                quote_terminal_path(&claude_custom_path)
            )
        );

        // Antigravity: 推荐 --conversation，兼容旧版 --resume，拒绝桌面 Import。
        let agy_cli = json!({"source_kind":"antigravity","id":"conv-1","antigravity_import":false,"resume_supported":true});
        assert_eq!(
            antigravity_resume_command(&agy_cli, "conv-1", &|| true).unwrap(),
            "agy --conversation conv-1"
        );
        assert_eq!(
            antigravity_resume_command(&agy_cli, "conv-1", &|| false).unwrap(),
            "agy --resume conv-1"
        );
        let agy_import =
            json!({"source_kind":"antigravity","id":"conv-1","antigravity_import":true});
        assert!(antigravity_resume_command(&agy_import, "conv-1", &|| true).is_err());
        assert!(!session_resume_supported(&agy_import));

        // DeepSeek: 按 sessions/<ws>/<id>/ 反推 DSH_HOME，未安装 dsh 明确报错。
        let dsh_default = fixture_path("home/.dsh");
        let dsh_default_file = dsh_default.join("sessions/--repo--/ses-1/session.v4.jsonl.zstd");
        assert_eq!(
            deepseek_resume_command_with_default(&dsh_default_file, "ses-1", Some(&dsh_default))
                .as_deref(),
            Some("dsh tui --resume ses-1")
        );
        let dsh_custom_file =
            fixture_path("custom-dsh/sessions/--repo--/ses-1/session.v4.jsonl.zstd");
        #[cfg(unix)]
        assert_eq!(
            deepseek_resume_command_with_default(&dsh_custom_file, "ses-1", Some(&dsh_default))
                .as_deref(),
            Some("env DSH_HOME='/fixtures/custom-dsh' dsh tui --resume ses-1")
        );
        #[cfg(target_os = "windows")]
        assert!(
            deepseek_resume_command_with_default(&dsh_custom_file, "ses-1", Some(&dsh_default))
                .is_none()
        );
        let dsh_summary = json!({"source_kind":"deepseek","id":"ses-1","file_path":dsh_custom_file,"resume_supported":true});
        assert!(deepseek_resume_from_summary(&dsh_summary, "ses-1", &|_| false).is_err());
    }
}
