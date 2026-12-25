//! 在系统终端中恢复 Agent 会话。
//!
//! 前端只传 sessionKey，恢复命令由后端按 source_kind 白名单构造，
//! 不接受前端传入的任意命令字符串。

use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::error::ApiError;

/// 与前端 `resumeCommandForSession` 保持一致的恢复命令模板。
fn resume_template(kind: &str) -> Option<&'static str> {
    Some(match kind {
        "claude_code" => "claude --resume",
        "codex" | "codex_archived" => "codex resume",
        "gemini" => "gemini --resume",
        "grok" => "grok --resume",
        "pi" => "pi --session",
        // Oh My Pi 的 CLI 为 omp；`--resume <id>` 恢复指定会话（上游 Args 定义）。
        "omp" => "omp --resume",
        "kimi" => "kimi --resume",
        "minimax_code" => "mcode --session",
        "opencode" => "opencode --session",
        "zcode" => "zcode --resume",
        // Devin CLI 的会话 id 即 `devin --resume <slug>` 所需的标识。
        "devin" => "devin --resume",
        "copilot" => "copilot --resume",
        "hermes" => "hermes -p default --resume",
        "codebuddy" => "codebuddy --resume",
        // Qoder 展示口径用官方命令；实际命令由 qoder_resume_command 按安装的
        // 可执行文件与数据根构造（新版 qoder 支持 --config-dir，旧别名仅兜底默认根）。
        "qoder" => "qoder --resume",
        "qoder_cn" => "qoderclicn --resume",
        // Antigravity CLI（agy）支持通过 `--resume <conversation_id>` 恢复指定会话。
        "antigravity" => "agy --resume",
        _ => return None,
    })
}

fn resume_target(summary: &Value) -> Result<(&'static str, &str), &'static str> {
    let kind = summary["source_kind"].as_str().unwrap_or_default();
    let id = summary["id"].as_str().unwrap_or_default();
    if !is_safe_session_id(id) {
        return Err("会话 ID 包含无法安全传递的字符");
    }
    let template = resume_template(kind)
        .filter(|_| {
            !matches!(kind, "devin" | "hermes" | "copilot") || summary["resume_supported"] == true
        })
        .ok_or("该会话不支持终端恢复")?;
    Ok((template, id))
}

/// 托盘菜单和终端入口用同一条件判断会话是否可恢复。
pub(crate) fn session_resume_supported(summary: &Value) -> bool {
    if summary["source_kind"] == "copilot" {
        return resume_command(summary).is_ok();
    }
    resume_target(summary).is_ok()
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
        _ => Ok(format!("{template} {id}")),
    }
}

/// 从会话文件路径推导 Qoder CLI 数据根。会话文件位于
/// `<数据根>/projects/<slug>/<id>.jsonl`（workbuddy::sessions_root 的互逆推导）；
/// 找不到 projects 层级说明该根不是标准布局，返回 None 让调用方拒绝恢复，
/// 而不是猜测数据根把会话恢复到另一套数据上。
fn qoder_config_dir(file_path: &Path) -> Option<PathBuf> {
    let projects = file_path.parent()?.parent()?;
    if projects.file_name()?.to_str()? != "projects" {
        return None;
    }
    projects
        .parent()
        .map(Path::to_path_buf)
        .filter(|root| !root.as_os_str().is_empty())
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
    let cn = kind == "qoder_cn";
    let legacy = if cn { "qoderclicn" } else { "qodercli" };
    let default_root = dirs::home_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join(if cn { ".qoder-cn" } else { ".qoder" });
    if installed("qoder") {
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

pub(crate) fn hermes_database_matches_root(
    database: &Path,
    profile: Option<&str>,
    root: &Path,
) -> bool {
    // 上游将 profile 形状的 HERMES_HOME 解析回其根目录；显式 -p 再选择该根下的库。
    let root = if root
        .parent()
        .and_then(Path::file_name)
        .and_then(|name| name.to_str())
        == Some("profiles")
    {
        root.parent().and_then(Path::parent).unwrap_or(root)
    } else {
        root
    };
    let expected = match profile {
        Some(profile) if is_safe_profile_name(profile) => {
            root.join("profiles").join(profile).join("state.db")
        }
        Some(_) => return false,
        None => root.join("state.db"),
    };
    root.is_absolute() && database == expected
}

fn hermes_resume_command_in_root(summary: &Value, id: &str, root: &Path) -> Result<String, String> {
    let profile = summary["profile"].as_str();
    let database = Path::new(summary["file_path"].as_str().unwrap_or_default());
    if !hermes_database_matches_root(database, profile, root) {
        return Err("Hermes 数据目录或 profile 已变更，请重新扫描后再恢复".to_string());
    }
    // 裸 hermes 会读取 sticky active_profile；主库也必须显式选择 default。
    Ok(format!(
        "hermes -p {} --resume {id}",
        profile.unwrap_or("default")
    ))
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

    #[test]
    fn 各来源的恢复命令与前端一致() {
        for (kind, id, template) in [
            ("grok", "abc", "grok --resume"),
            ("opencode", "ses_abc", "opencode --session"),
            ("pi", "abc", "pi --session"),
            ("omp", "abc", "omp --resume"),
            ("claude_code", "abc", "claude --resume"),
            ("codex", "abc", "codex resume"),
            ("codex_archived", "abc", "codex resume"),
            ("zcode", "abc", "zcode --resume"),
            ("hermes", "abc", "hermes -p default --resume"),
            ("codebuddy", "abc", "codebuddy --resume"),
            ("qoder", "abc", "qoder --resume"),
            ("qoder_cn", "abc", "qoderclicn --resume"),
            ("minimax_code", "abc", "mcode --session"),
            ("devin", "trusted-judo", "devin --resume"),
            ("antigravity", "conv-123", "agy --resume"),
        ] {
            let summary = json!({"source_kind":kind,"id":id,"resume_supported":true});
            assert_eq!(resume_target(&summary), Ok((template, id)), "{kind}");
        }
        let unknown = json!({"source_kind":"unknown","id":"abc"});
        assert_eq!(resume_target(&unknown), Err("该会话不支持终端恢复"));
    }

    #[test]
    fn qoder数据根从会话文件路径推导() {
        let custom = Path::new("/fixtures/qoder-root");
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
        assert_eq!(
            qoder_config_dir(Path::new("/fixtures/other/same.jsonl")),
            None
        );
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
        let root = std::env::temp_dir().join("hermes-fixture");
        let profile = json!({"source_kind":"hermes","id":"abc","profile":"coder","file_path":root.join("profiles/coder/state.db"),"resume_supported":true});
        assert_eq!(
            hermes_resume_command_in_root(&profile, "abc", &root).unwrap(),
            "hermes -p coder --resume abc"
        );
        let main_db = json!({"source_kind":"hermes","id":"abc","file_path":root.join("state.db"),"resume_supported":true});
        assert_eq!(
            hermes_resume_command_in_root(&main_db, "abc", &root).unwrap(),
            "hermes -p default --resume abc"
        );
        // 原 summary 即使仍有 true，环境已换时也决不能恢复另一套库。
        assert!(hermes_resume_command_in_root(&profile, "abc", &root.join("other")).is_err());
        assert!(hermes_resume_command_in_root(&main_db, "abc", &root.join("other")).is_err());
        assert_eq!(
            hermes_resume_command_in_root(&profile, "abc", &root.join("profiles/coder")).unwrap(),
            "hermes -p coder --resume abc"
        );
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
            "kilo",
            "deepseek",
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
}
