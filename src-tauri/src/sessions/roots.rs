//! 来源根目录解析(配置/环境变量/默认值三级回退)、路径发现与监听根计算。
use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::path::{Component, Path, PathBuf};

use serde_json::{Value, json};
use walkdir::WalkDir;

use super::{
    Source, SourceFormat, antigravity, claude_cowork, cline, copilot, cursor, deepseek, devin,
    gemini, grok, hermes, jetbrains_air, kimi, minimax_code, vscode_copilot, workbuddy,
};

pub(crate) struct RootLists {
    pub codex: Vec<PathBuf>,
    pub codex_archived: Vec<PathBuf>,
    pub claude: Vec<PathBuf>,
    pub claude_cowork: Vec<PathBuf>,
    pub gemini: Vec<PathBuf>,
    pub antigravity: Vec<PathBuf>,
    pub grok: Vec<PathBuf>,
    pub pi: Vec<PathBuf>,
    pub omp: Vec<PathBuf>,
    pub kimi: Vec<PathBuf>,
    pub opencode: Vec<PathBuf>,
    pub kilo: Vec<PathBuf>,
    pub zcode: Vec<PathBuf>,
    pub cursor: Vec<PathBuf>,
    pub devin: Vec<PathBuf>,
    pub copilot: Vec<PathBuf>,
    pub hermes: Vec<PathBuf>,
    pub minimax_code: Vec<PathBuf>,
    pub cline: Vec<PathBuf>,
    pub vscode_copilot: Vec<PathBuf>,
    pub deepseek: Vec<PathBuf>,
    pub jetbrains_air: Vec<PathBuf>,
    pub workbuddy: Vec<PathBuf>,
    pub codebuddy: Vec<PathBuf>,
    pub qoder: Vec<PathBuf>,
    pub qoder_cn: Vec<PathBuf>,
    pub qoder_ide: Vec<PathBuf>,
    pub qoder_desktop: Vec<PathBuf>,
}

pub(crate) fn resolve_kind(
    config_roots: Option<&Vec<String>>,
    env_keys: &[&str],
    fallback: Vec<PathBuf>,
) -> (Vec<PathBuf>, &'static str) {
    if let Some(roots) = config_roots {
        return (
            roots
                .iter()
                .map(|raw| expand_tilde(PathBuf::from(raw)))
                .filter(|path| !path.as_os_str().is_empty())
                .collect(),
            "config",
        );
    }
    for env_key in env_keys {
        if let Some(value) = env::var_os(env_key) {
            return (split_path_list(&value), "env");
        }
    }
    (fallback, "default")
}

fn inherited_home(key: &str) -> Option<PathBuf> {
    env::var_os(key)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .map(expand_tilde)
}

// CLI 的会话与用户级 MCP 配置必须解析到同一目录。目录名只能是单层名称。
pub(crate) fn qoder_data_home(home: Option<&Path>, prefix: &str) -> (Option<PathBuf>, bool) {
    if let Some(root) = inherited_home(&format!("{prefix}_CONFIG_DIR")) {
        return (Some(root), true);
    }
    let base = inherited_home(&format!("{prefix}_CLI_HOME")).filter(|path| path.is_absolute());
    let name = env::var_os(format!("{prefix}_CONFIG_DIR_NAME")).filter(|name| {
        !name.to_string_lossy().trim().is_empty()
            && !name.to_string_lossy().contains(['/', '\\'])
            && matches!(
                Path::new(name).components().next(),
                Some(Component::Normal(_))
            )
    });
    let overridden = base.is_some() || name.is_some();
    let default = if prefix == "QODERCN" {
        ".qoder-cn"
    } else {
        ".qoder"
    };
    let root = base
        .as_deref()
        .or(home)
        .map(|dir| dir.join(name.as_deref().unwrap_or_else(|| OsStr::new(default))));
    (root, overridden)
}

pub(crate) fn minimax_data_home(home: &Path) -> (PathBuf, bool) {
    let data_dir = ["MINIMAX_DATA_DIR", "MAVIS_DATA_DIR"]
        .into_iter()
        .filter_map(env::var_os)
        .map(|value| match value.into_string() {
            Ok(value) => PathBuf::from(value.trim()),
            Err(value) => PathBuf::from(value),
        })
        .find(|path| !path.as_os_str().is_empty())
        .map(expand_tilde);
    let profile = env::var("MINIMAX_PROFILE")
        .ok()
        .filter(|profile| minimax_code::valid_profile(profile));
    let overridden = data_dir.is_some() || profile.is_some();
    let path = data_dir.unwrap_or_else(|| match profile.as_deref() {
        Some(profile) if profile != "default" => home.join(format!(".minimax-{profile}")),
        _ => home.join(".minimax"),
    });
    (path, overridden)
}

fn inherited_origin(origin: &'static str, overridden: bool) -> &'static str {
    if origin == "default" && overridden {
        "env"
    } else {
        origin
    }
}

fn omp_session_roots(
    config_root: &Path,
    agent_dir: Option<&Path>,
    xdg: Option<&Path>,
) -> Vec<PathBuf> {
    let mut roots = vec![
        agent_dir
            .unwrap_or(&config_root.join("agent"))
            .join("sessions"),
    ];
    for (base, agent) in [(Some(config_root), true), (xdg, false)] {
        let Some(base) = base else { continue };
        if !agent && agent_dir.is_none() {
            roots.push(base.join("sessions"));
        }
        let mut profiles = Vec::new();
        if let Ok(entries) = fs::read_dir(base.join("profiles")) {
            for entry in entries.flatten() {
                if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                    let profile = entry.path();
                    let sessions = if agent {
                        profile.join("agent").join("sessions")
                    } else {
                        profile.join("sessions")
                    };
                    if sessions.is_dir() {
                        profiles.push(sessions);
                    }
                }
            }
        }
        profiles.sort();
        roots.extend(profiles);
    }
    roots
}

// 与 ZCode CLI 一致，两个别名同时存在时以环境中后出现的非空值为准。
pub(super) fn zcode_session_db(
    vars: impl Iterator<Item = (OsString, OsString)>,
) -> Option<PathBuf> {
    vars.filter(|(key, value)| {
        (key == "ZCODE_SESSION_DB_PATH" || key == "ZCODE_SESSION_DB") && !value.is_empty()
    })
    .last()
    .map(|(_, value)| expand_tilde(PathBuf::from(value)))
}

pub(super) fn opencode_data_dir(home: &Path) -> PathBuf {
    env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .map(expand_tilde)
        .unwrap_or_else(|| home.join(".local").join("share"))
        .join("opencode")
}

pub(super) fn opencode_db_path(data_dir: &Path, value: OsString) -> PathBuf {
    let path = expand_tilde(PathBuf::from(value));
    if path.is_absolute() {
        path
    } else {
        data_dir.join(path)
    }
}

pub(crate) fn root_lists(config: &crate::config::SourceRoots) -> (RootLists, Value) {
    let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("."));
    let codex_home = env::var_os("CODEX_HOME")
        .map(PathBuf::from)
        .map(expand_tilde)
        .unwrap_or_else(|| home.join(".codex"));
    let (codex, codex_origin) = resolve_kind(
        config.get("codex"),
        &["CODEX_SESSIONS_DIR"],
        vec![codex_home.join("sessions")],
    );
    let (codex_archived, codex_archived_origin) = resolve_kind(
        config.get("codex_archived"),
        &["CODEX_ARCHIVED_SESSIONS_DIR"],
        vec![codex_home.join("archived_sessions")],
    );
    let claude_home = inherited_home("CLAUDE_CONFIG_DIR");
    let (claude, claude_origin) = resolve_kind(
        config.get("claude"),
        &["CLAUDE_SESSIONS_DIR"],
        vec![claude_home.clone().unwrap_or_else(|| home.join(".claude"))],
    );
    let claude_origin = inherited_origin(claude_origin, claude_home.is_some());
    let (claude_cowork, cowork_origin) = resolve_kind(
        config.get("claude_cowork"),
        &["CLAUDE_COWORK_SESSIONS_DIR"],
        claude_cowork::default_roots(),
    );
    let gemini_home = inherited_home("GEMINI_CLI_HOME");
    let gemini_base = gemini_home.as_ref().unwrap_or(&home);
    let mut gemini_defaults = vec![gemini_base.join(".gemini")];
    if cfg!(target_os = "macos") {
        gemini_defaults.push(gemini_base.join(".cache").join(".gemini"));
    }
    let (gemini, gemini_origin) = resolve_kind(
        config.get("gemini"),
        &["GEMINI_SESSIONS_DIR"],
        gemini_defaults,
    );
    let gemini_origin = inherited_origin(gemini_origin, gemini_home.is_some());
    let grok_home = env::var_os("GROK_HOME")
        .map(PathBuf::from)
        .map(expand_tilde);
    let (grok, mut grok_origin) = resolve_kind(
        config.get("grok"),
        &["GROK_SESSIONS_DIR"],
        vec![
            grok_home
                .clone()
                .unwrap_or_else(|| home.join(".grok"))
                .join("sessions"),
        ],
    );
    if grok_origin == "default" && grok_home.is_some() {
        grok_origin = "env";
    }
    let shared_agent_dir = inherited_home("PI_CODING_AGENT_DIR");
    let omp_override = inherited_home("OMP_AGENT_DIR");
    let omp_config_name = env::var_os("PI_CONFIG_DIR").filter(|name| {
        !name.is_empty()
            && Path::new(name)
                .components()
                .all(|component| matches!(component, Component::Normal(_)))
    });
    let omp_config = home.join(
        omp_config_name
            .as_deref()
            .unwrap_or_else(|| OsStr::new(".omp")),
    );
    // Pi 与 OMP 共用变量，也共用 JSONL 格式；只把有来源证据的目录自动归给 OMP。
    let shared_is_omp = shared_agent_dir.as_ref().is_some_and(|path| {
        path.starts_with(&omp_config)
            || path
                .components()
                .any(|component| component.as_os_str() == ".omp")
            || path.join("agent.db").is_file()
    });
    let pi_agent_dir = shared_agent_dir.as_ref().filter(|_| !shared_is_omp);
    let pi_fallback = pi_agent_dir
        .map(|path| path.join("sessions"))
        .unwrap_or_else(|| home.join(".pi").join("agent").join("sessions"));
    let (pi, mut pi_origin) = resolve_kind(
        config.get("pi"),
        &["PI_SESSIONS_DIR", "PI_CODING_AGENT_SESSION_DIR"],
        vec![pi_fallback],
    );
    if pi_origin == "default" && pi_agent_dir.is_some() {
        pi_origin = "env";
    }
    let omp_agent_dir = omp_override
        .as_ref()
        .or(shared_agent_dir.as_ref().filter(|_| shared_is_omp));
    let omp_xdg = if cfg!(any(target_os = "linux", target_os = "macos")) {
        inherited_home("XDG_DATA_HOME").map(|root| root.join("omp"))
    } else {
        None
    };
    let (omp, omp_origin) = resolve_kind(
        config.get("omp"),
        &["OMP_SESSIONS_DIR"],
        omp_session_roots(
            &omp_config,
            omp_agent_dir.map(PathBuf::as_path),
            omp_xdg.as_deref(),
        ),
    );
    let omp_origin = inherited_origin(
        omp_origin,
        omp_agent_dir.is_some() || omp_xdg.is_some() || omp_config_name.is_some(),
    );
    let kimi_home = env::var_os("KIMI_CODE_HOME")
        .map(PathBuf::from)
        .map(expand_tilde);
    let kimi_share = env::var_os("KIMI_SHARE_DIR")
        .map(PathBuf::from)
        .map(expand_tilde);
    let (kimi, mut kimi_origin) = resolve_kind(
        config.get("kimi"),
        &["KIMI_SESSIONS_DIR"],
        vec![
            kimi_home.clone().unwrap_or_else(|| home.join(".kimi-code")),
            kimi_share.clone().unwrap_or_else(|| home.join(".kimi")),
        ],
    );
    if kimi_origin == "default" && (kimi_home.is_some() || kimi_share.is_some()) {
        kimi_origin = "env";
    }
    let opencode_data = opencode_data_dir(&home);
    let (opencode, opencode_origin) = if let Some(roots) = config.get("opencode") {
        (
            roots
                .iter()
                .map(|raw| expand_tilde(PathBuf::from(raw)))
                .filter(|path| !path.as_os_str().is_empty())
                .collect(),
            "config",
        )
    } else if let Some(value) = env::var_os("OPENCODE_DB") {
        (vec![opencode_db_path(&opencode_data, value)], "env")
    } else {
        (vec![opencode_data.join("opencode.db")], "default")
    };
    let kilo_data = env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .map(expand_tilde)
        .unwrap_or_else(|| home.join(".local").join("share"))
        .join("kilo");
    let (kilo, kilo_origin) = if let Some(roots) = config.get("kilo") {
        (
            roots
                .iter()
                .map(|raw| expand_tilde(PathBuf::from(raw)))
                .filter(|path| !path.as_os_str().is_empty())
                .collect(),
            "config",
        )
    } else if let Some(value) = env::var_os("KILO_DB") {
        let path = expand_tilde(PathBuf::from(value));
        (
            vec![if path.is_absolute() {
                path
            } else {
                kilo_data.join(path)
            }],
            "env",
        )
    } else {
        (vec![kilo_data.join("kilo.db")], "default")
    };
    let zcode_cli_dir = home.join(".zcode").join("cli");
    let (zcode, zcode_origin) = if let Some(roots) = config.get("zcode") {
        (
            roots
                .iter()
                .map(|raw| expand_tilde(PathBuf::from(raw)))
                .filter(|path| !path.as_os_str().is_empty())
                .collect(),
            "config",
        )
    } else if let Some(path) = zcode_session_db(env::vars_os()) {
        (vec![path], "env")
    } else if let Some(path) = inherited_home("ZCODE_DB") {
        (
            vec![if path.is_absolute() {
                path
            } else {
                zcode_cli_dir.join(path)
            }],
            "env",
        )
    } else {
        (vec![zcode_cli_dir.join("db").join("db.sqlite")], "default")
    };
    let cursor = config
        .cursor
        .as_ref()
        .map(|roots| {
            roots
                .iter()
                .map(|root| expand_tilde(PathBuf::from(root)))
                .collect::<Vec<_>>()
        })
        .unwrap_or_else(|| {
            vec![
                dirs::config_dir()
                    .unwrap_or_else(|| home.clone())
                    .join("Cursor")
                    .join("User"),
                home.join(".cursor").join("projects"),
            ]
        });
    let (devin, devin_origin) = resolve_kind(
        config.get("devin"),
        &["DEVIN_SESSIONS_DIR"],
        vec![
            dirs::config_dir()
                .unwrap_or_else(|| home.clone())
                .join("Devin")
                .join("User"),
            devin_cli_root(&home),
        ],
    );
    // Copilot CLI 的 COPILOT_HOME 搬移整个配置目录，session-state 随之变化；
    // 空值视为未设置，与 CLAUDE_CONFIG_DIR 的处理一致。
    let copilot_home = inherited_home("COPILOT_HOME");
    let (copilot, copilot_origin) = resolve_kind(
        config.get("copilot"),
        &["COPILOT_SESSIONS_DIR"],
        vec![
            copilot_home
                .clone()
                .unwrap_or_else(|| home.join(".copilot"))
                .join("session-state"),
        ],
    );
    let copilot_origin = inherited_origin(copilot_origin, copilot_home.is_some());
    let hermes_home = hermes_default_root();
    let (hermes, mut hermes_origin) = resolve_kind(
        config.get("hermes"),
        &["HERMES_SESSIONS_DIR"],
        vec![hermes_home],
    );
    if hermes_origin == "default" && env::var_os("HERMES_HOME").is_some() {
        hermes_origin = "env";
    }
    let (minimax_data_dir, has_minimax_override) = minimax_data_home(&home);
    let (minimax_code, minimax_origin) = resolve_kind(
        config.get("minimax_code"),
        &["MINIMAX_CODE_SESSIONS_DIR"],
        vec![minimax_data_dir],
    );
    let minimax_origin = inherited_origin(minimax_origin, has_minimax_override);
    let cline_dir = env::var_os("CLINE_DATA_DIR")
        .or_else(|| env::var_os("CLINE_DIR"))
        .map(PathBuf::from)
        .map(expand_tilde);
    let mut cline_defaults = vec![cline_dir.clone().unwrap_or_else(|| home.join(".cline"))];
    if cline_dir.is_none()
        && let Some(config_dir) = dirs::config_dir()
    {
        for ide in ["Code", "Code - Insiders", "Cursor"] {
            let legacy_ide = config_dir
                .join(ide)
                .join("User")
                .join("globalStorage")
                .join("saoudrizwan.claude-dev");
            if legacy_ide.is_dir() && !cline_defaults.contains(&legacy_ide) {
                cline_defaults.push(legacy_ide);
            }
        }
    }
    let (cline, cline_origin) =
        resolve_kind(config.get("cline"), &["CLINE_SESSIONS_DIR"], cline_defaults);
    let cline_origin = inherited_origin(cline_origin, cline_dir.is_some());
    let vscode_user_dirs = ["Code", "Code - Insiders"]
        .iter()
        .map(|app| {
            dirs::config_dir()
                .unwrap_or_else(|| home.clone())
                .join(app)
                .join("User")
        })
        .collect();
    let (vscode_copilot, vscode_copilot_origin) = resolve_kind(
        config.get("vscode_copilot"),
        &["VSCODE_COPILOT_SESSIONS_DIR"],
        vscode_user_dirs,
    );
    let dsh_home = env::var_os("DSH_HOME").map(PathBuf::from).map(expand_tilde);
    let (deepseek, mut deepseek_origin) = resolve_kind(
        config.get("deepseek"),
        &["DSH_SESSIONS_DIR"],
        vec![dsh_home.clone().unwrap_or_else(|| home.join(".dsh"))],
    );
    if deepseek_origin == "default" && dsh_home.is_some() {
        deepseek_origin = "env";
    }
    // JetBrains Air 的会话按产品目录分存（<JetBrains>/<产品>/acp），
    // 默认枚举已存在的 acp 目录；未安装/未运行过 Air 的产品不会产生数据，
    // 新增产品的 acp 目录在下一次扫描的根重解析中被发现。
    let (jetbrains_air, jetbrains_air_origin) = resolve_kind(
        config.get("jetbrains_air"),
        &["JETBRAINS_AIR_SESSIONS_DIR"],
        default_air_roots(),
    );
    let project_roots = |kind: &str, sessions_env: &str, home_keys: &[&str]| {
        let data_home = home_keys.iter().find_map(|key| inherited_home(key));
        let (roots, origin) = resolve_kind(
            config.get(kind),
            &[sessions_env],
            vec![
                data_home
                    .clone()
                    .unwrap_or_else(|| home.join(format!(".{}", kind.replace('_', "-")))),
            ],
        );
        (roots, inherited_origin(origin, data_home.is_some()))
    };
    let (mut workbuddy, workbuddy_origin) = project_roots(
        "workbuddy",
        "WORKBUDDY_SESSIONS_DIR",
        &["WORKBUDDY_CONFIG_DIR", "WORKBUDDY_HOME"],
    );
    if workbuddy_origin == "default" {
        workbuddy.push(home.join(".workbuddy-ai"));
    }
    let (codebuddy, codebuddy_origin) = project_roots(
        "codebuddy",
        "CODEBUDDY_SESSIONS_DIR",
        &["CODEBUDDY_CONFIG_DIR", "CODEBUDDY_HOME"],
    );
    let (qoder_ide, qoder_ide_origin) = resolve_kind(
        config.get("qoder_ide"),
        &[],
        vec![
            dirs::config_dir()
                .unwrap_or_else(|| home.clone())
                .join("Qoder/SharedClientCache/cache/db/local.db"),
        ],
    );
    let (qoder_desktop, qoder_desktop_origin) = resolve_kind(
        config.get("qoder_desktop"),
        &[],
        vec![
            dirs::config_dir()
                .unwrap_or_else(|| home.clone())
                .join("com.qoder.app.stable/main.sqlite"),
        ],
    );
    let qoder_roots = |kind: &str, prefix: &str| {
        let (root, overridden) = qoder_data_home(Some(&home), prefix);
        let (roots, origin) = resolve_kind(
            config.get(kind),
            &[&format!("{prefix}_SESSIONS_DIR")],
            root.into_iter().collect(),
        );
        (roots, inherited_origin(origin, overridden))
    };
    let (qoder, qoder_origin) = qoder_roots("qoder", "QODER");
    let (qoder_cn, qoder_cn_origin) = qoder_roots("qoder_cn", "QODERCN");
    let (antigravity, antigravity_origin) = resolve_kind(
        config.get("antigravity"),
        &["ANTIGRAVITY_SESSIONS_DIR"],
        antigravity::default_roots(&home),
    );
    let description = json!({
        "codex": { "roots": codex.iter().map(|path| path.to_string_lossy()).collect::<Vec<_>>(), "origin": codex_origin },
        "codex_archived": { "roots": codex_archived.iter().map(|path| path.to_string_lossy()).collect::<Vec<_>>(), "origin": codex_archived_origin },
        "claude_cowork": { "roots": claude_cowork.iter().map(|path| path.to_string_lossy()).collect::<Vec<_>>(), "origin": cowork_origin },
        "claude": { "roots": claude.iter().map(|path| path.to_string_lossy()).collect::<Vec<_>>(), "origin": claude_origin },
        "gemini": { "roots": gemini.iter().map(|path| path.to_string_lossy()).collect::<Vec<_>>(), "origin": gemini_origin },
        "antigravity": { "roots": antigravity.iter().map(|path| path.to_string_lossy()).collect::<Vec<_>>(), "origin": antigravity_origin },
        "grok": { "roots": grok.iter().map(|path| path.to_string_lossy()).collect::<Vec<_>>(), "origin": grok_origin },
        "pi": { "roots": pi.iter().map(|path| path.to_string_lossy()).collect::<Vec<_>>(), "origin": pi_origin },
        "omp": { "roots": omp.iter().map(|path| path.to_string_lossy()).collect::<Vec<_>>(), "origin": omp_origin },
        "kimi": { "roots": kimi.iter().map(|path| path.to_string_lossy()).collect::<Vec<_>>(), "origin": kimi_origin },
        "opencode": { "roots": opencode.iter().map(|path| path.to_string_lossy()).collect::<Vec<_>>(), "origin": opencode_origin },
        "kilo": { "roots": kilo.iter().map(|path| path.to_string_lossy()).collect::<Vec<_>>(), "origin": kilo_origin },
        "zcode": { "roots": zcode.iter().map(|path| path.to_string_lossy()).collect::<Vec<_>>(), "origin": zcode_origin },
        "cursor": { "roots": cursor.iter().map(|path|path.to_string_lossy()).collect::<Vec<_>>(), "origin": if config.cursor.is_some() { "config" } else { "default" } },
        "devin": { "roots": devin.iter().map(|path| path.to_string_lossy()).collect::<Vec<_>>(), "origin": devin_origin },
        "copilot": { "roots": copilot.iter().map(|path| path.to_string_lossy()).collect::<Vec<_>>(), "origin": copilot_origin },
        "hermes": { "roots": hermes.iter().map(|path| path.to_string_lossy()).collect::<Vec<_>>(), "origin": hermes_origin },
        "minimax_code": { "roots": minimax_code.iter().map(|path| path.to_string_lossy()).collect::<Vec<_>>(), "origin": minimax_origin },
        "cline": { "roots": cline.iter().map(|path| path.to_string_lossy()).collect::<Vec<_>>(), "origin": cline_origin },
        "vscode_copilot": { "roots": vscode_copilot.iter().map(|path| path.to_string_lossy()).collect::<Vec<_>>(), "origin": vscode_copilot_origin },
        "deepseek": { "roots": deepseek.iter().map(|path| path.to_string_lossy()).collect::<Vec<_>>(), "origin": deepseek_origin },
        "jetbrains_air": { "roots": jetbrains_air.iter().map(|path| path.to_string_lossy()).collect::<Vec<_>>(), "origin": jetbrains_air_origin },
        "workbuddy": { "roots": workbuddy.iter().map(|path| path.to_string_lossy()).collect::<Vec<_>>(), "origin": workbuddy_origin },
        "codebuddy": { "roots": codebuddy.iter().map(|path| path.to_string_lossy()).collect::<Vec<_>>(), "origin": codebuddy_origin },
        "qoder": { "roots": qoder.iter().map(|path| path.to_string_lossy()).collect::<Vec<_>>(), "origin": qoder_origin },
        "qoder_cn": { "roots": qoder_cn.iter().map(|path| path.to_string_lossy()).collect::<Vec<_>>(), "origin": qoder_cn_origin },
        "qoder_ide": { "roots": qoder_ide.iter().map(|path| path.to_string_lossy()).collect::<Vec<_>>(), "origin": qoder_ide_origin },
        "qoder_desktop": { "roots": qoder_desktop.iter().map(|path| path.to_string_lossy()).collect::<Vec<_>>(), "origin": qoder_desktop_origin },
    });
    (
        RootLists {
            codex,
            codex_archived,
            claude,
            claude_cowork,
            gemini,
            antigravity,
            grok,
            pi,
            omp,
            kimi,
            opencode,
            kilo,
            zcode,
            cursor,
            devin,
            copilot,
            hermes,
            minimax_code,
            cline,
            vscode_copilot,
            deepseek,
            jetbrains_air,
            workbuddy,
            codebuddy,
            qoder,
            qoder_cn,
            qoder_ide,
            qoder_desktop,
        },
        description,
    )
}

/// Hermes 默认环境的数据根：`HERMES_HOME` 优先，否则平台默认目录。
/// 恢复可用性按此判定：只有默认环境里的库才能交给 `hermes --resume`，
/// 否则 CLI 会连接默认环境的另一套数据。
pub(crate) fn hermes_default_root() -> PathBuf {
    env::var_os("HERMES_HOME")
        .map(PathBuf::from)
        .map(expand_tilde)
        .unwrap_or_else(default_hermes_root)
}

/// Hermes Agent 数据根：Windows 为 `%LOCALAPPDATA%\hermes`，
/// 其余平台为 `~/.hermes`（HERMES_HOME 由调用方处理）。
pub(crate) fn default_hermes_root() -> PathBuf {
    if cfg!(windows) {
        return dirs::data_local_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join("hermes");
    }
    dirs::home_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".hermes")
}

/// JetBrains Air 数据根：`<JetBrains 本地目录>/<产品>/acp`。
/// Windows 写在 `%LOCALAPPDATA%\JetBrains\<产品>\acp`；macOS/Linux 的 IDE
/// system 目录位于缓存侧（`~/Library/Caches/JetBrains/<产品>`、
/// `~/.cache/JetBrains/<产品>`），数据目录侧（Application Support、
/// `~/.local/share`）同样枚举以兼容可能存在的布局。默认只返回已存在的
/// acp 目录；两基目录在 Windows 下解析为同一位置，需去重。
fn default_air_roots() -> Vec<PathBuf> {
    let bases: BTreeSet<PathBuf> = [dirs::data_local_dir(), dirs::cache_dir()]
        .into_iter()
        .flatten()
        .map(|dir| dir.join("JetBrains"))
        .collect();
    let mut roots = bases
        .iter()
        .filter_map(|base| std::fs::read_dir(base).ok())
        .flatten()
        .filter_map(|entry| entry.ok().map(|entry| entry.path().join("acp")))
        .filter(|path| path.is_dir())
        .collect::<Vec<_>>();
    roots.sort();
    roots.dedup();
    roots
}

/// Devin CLI 数据根：Unix 为 `$XDG_DATA_HOME/devin/cli`（默认
/// `~/.local/share/devin/cli`），Windows 为 `%LOCALAPPDATA%/devin/cli`。
pub(crate) fn devin_cli_root(home: &Path) -> PathBuf {
    if cfg!(windows) {
        return dirs::data_local_dir()
            .unwrap_or_else(|| home.to_path_buf())
            .join("devin")
            .join("cli");
    }
    env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .map(expand_tilde)
        .unwrap_or_else(|| home.join(".local").join("share"))
        .join("devin")
        .join("cli")
}

pub(crate) fn describe_sources(config: &crate::config::SourceRoots) -> Value {
    root_lists(config).1
}

pub(crate) fn describe_inherited_sources() -> Value {
    root_lists(&crate::config::SourceRoots::default()).1
}

pub(crate) fn source_root_identity(path: PathBuf) -> String {
    let expanded = expand_tilde(path);
    let absolute = if expanded.is_absolute() {
        expanded
    } else {
        env::current_dir()
            .map(|current| current.join(&expanded))
            .unwrap_or(expanded)
    };
    let mut normalized = PathBuf::new();
    for component in absolute.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if !normalized.pop() && !normalized.has_root() {
                    normalized.push(component.as_os_str());
                }
            }
            _ => normalized.push(component.as_os_str()),
        }
    }
    let identity = path_identity(&normalized);
    if cfg!(windows) {
        identity.to_lowercase()
    } else {
        identity
    }
}

pub(crate) fn describe_protected_source_roots(
    configured: &[String],
    inherited: &[PathBuf],
) -> Vec<String> {
    let inherited_identities = inherited
        .iter()
        .cloned()
        .map(source_root_identity)
        .collect::<BTreeSet<_>>();
    configured
        .iter()
        .filter(|root| {
            inherited_identities.contains(&source_root_identity(PathBuf::from(root.as_str())))
        })
        .cloned()
        .collect()
}

pub(crate) fn describe_protected_sources(config: &crate::config::SourceRoots) -> Value {
    let inherited = root_lists(&crate::config::SourceRoots::default()).0;
    json!({
        "codex": describe_protected_source_roots(config.codex.as_deref().unwrap_or_default(), &inherited.codex),
        "codex_archived": describe_protected_source_roots(config.codex_archived.as_deref().unwrap_or_default(), &inherited.codex_archived),
        "claude_cowork": describe_protected_source_roots(config.claude_cowork.as_deref().unwrap_or_default(), &inherited.claude_cowork),
        "claude": describe_protected_source_roots(config.claude.as_deref().unwrap_or_default(), &inherited.claude),
        "gemini": describe_protected_source_roots(config.gemini.as_deref().unwrap_or_default(), &inherited.gemini),
        "grok": describe_protected_source_roots(config.grok.as_deref().unwrap_or_default(), &inherited.grok),
        "pi": describe_protected_source_roots(config.pi.as_deref().unwrap_or_default(), &inherited.pi),
        "omp": describe_protected_source_roots(config.omp.as_deref().unwrap_or_default(), &inherited.omp),
        "kimi": describe_protected_source_roots(config.kimi.as_deref().unwrap_or_default(), &inherited.kimi),
        "opencode": describe_protected_source_roots(config.opencode.as_deref().unwrap_or_default(), &inherited.opencode),
        "kilo": describe_protected_source_roots(config.kilo.as_deref().unwrap_or_default(), &inherited.kilo),
        "zcode": describe_protected_source_roots(config.zcode.as_deref().unwrap_or_default(), &inherited.zcode),
        "cursor": describe_protected_source_roots(config.cursor.as_deref().unwrap_or_default(), &inherited.cursor),
        "devin": describe_protected_source_roots(config.devin.as_deref().unwrap_or_default(), &inherited.devin),
        "copilot": describe_protected_source_roots(config.copilot.as_deref().unwrap_or_default(), &inherited.copilot),
        "hermes": describe_protected_source_roots(config.hermes.as_deref().unwrap_or_default(), &inherited.hermes),
        "minimax_code": describe_protected_source_roots(config.minimax_code.as_deref().unwrap_or_default(), &inherited.minimax_code),
        "cline": describe_protected_source_roots(config.cline.as_deref().unwrap_or_default(), &inherited.cline),
        "vscode_copilot": describe_protected_source_roots(config.vscode_copilot.as_deref().unwrap_or_default(), &inherited.vscode_copilot),
        "deepseek": describe_protected_source_roots(config.deepseek.as_deref().unwrap_or_default(), &inherited.deepseek),
        "jetbrains_air": describe_protected_source_roots(config.jetbrains_air.as_deref().unwrap_or_default(), &inherited.jetbrains_air),
        "workbuddy": describe_protected_source_roots(config.workbuddy.as_deref().unwrap_or_default(), &inherited.workbuddy),
        "codebuddy": describe_protected_source_roots(config.codebuddy.as_deref().unwrap_or_default(), &inherited.codebuddy),
        "qoder": describe_protected_source_roots(config.qoder.as_deref().unwrap_or_default(), &inherited.qoder),
        "qoder_cn": describe_protected_source_roots(config.qoder_cn.as_deref().unwrap_or_default(), &inherited.qoder_cn),
        "qoder_ide": describe_protected_source_roots(config.qoder_ide.as_deref().unwrap_or_default(), &inherited.qoder_ide),
        "qoder_desktop": describe_protected_source_roots(config.qoder_desktop.as_deref().unwrap_or_default(), &inherited.qoder_desktop),
        "antigravity": describe_protected_source_roots(config.antigravity.as_deref().unwrap_or_default(), &inherited.antigravity),
    })
}

pub(crate) fn configured_sources(config: &crate::config::SourceRoots) -> Vec<Source> {
    let lists = root_lists(config).0;
    let mut sources = sources_from_paths(
        &lists.codex,
        &lists.codex_archived,
        &lists.claude,
        &lists.gemini,
    );
    sources.extend(lists.pi.iter().map(|root| Source {
        kind: "pi",
        display_name: "Pi",
        root: root.clone(),
        format: SourceFormat::Pi,
        archived: false,
    }));
    sources.extend(lists.omp.iter().map(|root| Source {
        kind: "omp",
        display_name: "Oh My Pi",
        root: root.clone(),
        format: SourceFormat::Omp,
        archived: false,
    }));
    sources.extend(lists.claude_cowork.iter().map(|root| Source {
        kind: "claude_cowork",
        display_name: "Claude Cowork",
        root: claude_cowork::sessions_root(root),
        format: SourceFormat::ClaudeCowork,
        archived: false,
    }));
    sources.extend(lists.grok.iter().map(|root| Source {
        kind: "grok",
        display_name: "Grok Build",
        root: grok::sessions_root(root),
        format: SourceFormat::Grok,
        archived: false,
    }));
    sources.extend(lists.kimi.iter().map(|root| Source {
        kind: "kimi",
        display_name: "Kimi Code CLI",
        root: root.clone(),
        format: SourceFormat::Kimi,
        archived: false,
    }));
    sources.extend(lists.opencode.iter().map(|root| Source {
        kind: "opencode",
        display_name: "OpenCode",
        root: root.clone(),
        format: SourceFormat::OpenCode,
        archived: false,
    }));
    sources.extend(lists.kilo.iter().map(|root| Source {
        kind: "kilo",
        display_name: "Kilo",
        root: root.clone(),
        format: SourceFormat::Kilo,
        archived: false,
    }));
    sources.extend(lists.zcode.iter().map(|root| Source {
        kind: "zcode",
        display_name: "ZCode",
        root: root.clone(),
        format: SourceFormat::ZCode,
        archived: false,
    }));
    sources.extend(lists.cursor.iter().map(|root| Source {
        kind: "cursor",
        display_name: "Cursor",
        root: root.clone(),
        format: SourceFormat::Cursor,
        archived: false,
    }));
    sources.extend(lists.devin.iter().map(|root| Source {
        kind: "devin",
        display_name: "Devin",
        root: root.clone(),
        format: SourceFormat::Devin,
        archived: false,
    }));
    sources.extend(lists.copilot.iter().map(|root| Source {
        kind: "copilot",
        display_name: "GitHub Copilot",
        root: root.clone(),
        format: SourceFormat::Copilot,
        archived: false,
    }));
    sources.extend(lists.hermes.iter().map(|root| Source {
        kind: "hermes",
        display_name: "Hermes Agent",
        root: root.clone(),
        format: SourceFormat::Hermes,
        archived: false,
    }));
    sources.extend(lists.minimax_code.iter().map(|root| Source {
        kind: "minimax_code",
        display_name: "MiniMax Code",
        root: minimax_code::database_path(root),
        format: SourceFormat::MiniMaxCode,
        archived: false,
    }));
    sources.extend(lists.cline.iter().map(|root| Source {
        kind: "cline",
        display_name: "Cline",
        root: root.clone(),
        format: SourceFormat::Cline,
        archived: false,
    }));
    sources.extend(lists.vscode_copilot.iter().map(|root| Source {
        kind: "vscode_copilot",
        display_name: "VS Code Copilot Chat",
        root: root.clone(),
        format: SourceFormat::VsCodeCopilot,
        archived: false,
    }));
    sources.extend(lists.deepseek.iter().map(|root| Source {
        kind: "deepseek",
        display_name: "DeepSeek Harness",
        root: deepseek::sessions_root(root),
        format: SourceFormat::DeepSeek,
        archived: false,
    }));
    sources.extend(lists.jetbrains_air.iter().map(|root| Source {
        kind: "jetbrains_air",
        display_name: "JetBrains Air",
        root: root.clone(),
        format: SourceFormat::JetBrainsAir,
        archived: false,
    }));
    sources.extend(lists.workbuddy.iter().map(|root| {
        let root = workbuddy::sessions_root(root);
        let kind = workbuddy::source_kind(&root);
        Source {
            kind,
            display_name: if kind == "workbuddy_ai" {
                "WorkBuddy AI"
            } else {
                "WorkBuddy"
            },
            root,
            format: SourceFormat::WorkBuddy,
            archived: false,
        }
    }));
    sources.extend(lists.codebuddy.iter().map(|root| Source {
        kind: "codebuddy",
        display_name: "CodeBuddy Code",
        root: workbuddy::sessions_root(root),
        format: SourceFormat::CodeBuddy,
        archived: false,
    }));
    sources.extend(lists.qoder_ide.iter().map(|root| Source {
        kind: "qoder_ide",
        display_name: "Qoder IDE",
        root: root.clone(),
        format: SourceFormat::QoderDb,
        archived: false,
    }));
    sources.extend(lists.qoder_desktop.iter().map(|root| Source {
        kind: "qoder_desktop",
        display_name: "Qoder Desktop",
        root: root.clone(),
        format: SourceFormat::QoderDb,
        archived: false,
    }));
    sources.extend(lists.qoder.iter().map(|root| Source {
        kind: "qoder",
        display_name: "Qoder CLI",
        root: workbuddy::sessions_root(root),
        format: SourceFormat::Qoder,
        archived: false,
    }));
    sources.extend(lists.qoder_cn.iter().map(|root| Source {
        kind: "qoder_cn",
        display_name: "Qoder CLI CN",
        root: workbuddy::sessions_root(root),
        format: SourceFormat::Qoder,
        archived: false,
    }));
    sources.extend(lists.antigravity.iter().map(|root| Source {
        kind: "antigravity",
        display_name: "Antigravity",
        root: root.clone(),
        format: SourceFormat::Antigravity,
        archived: false,
    }));
    sources
}
pub(crate) fn sources_from_paths(
    codex_roots: &[PathBuf],
    codex_archived_roots: &[PathBuf],
    claude_roots: &[PathBuf],
    gemini_roots: &[PathBuf],
) -> Vec<Source> {
    codex_roots
        .iter()
        .map(|root| Source {
            kind: "codex",
            display_name: "Codex",
            root: root.clone(),
            format: SourceFormat::Codex,
            archived: false,
        })
        .chain(codex_archived_roots.iter().map(|root| Source {
            kind: "codex_archived",
            display_name: "Codex Archived",
            root: root.clone(),
            format: SourceFormat::Codex,
            archived: true,
        }))
        .chain(claude_roots.iter().flat_map(|root| {
            [root.join("projects"), root.join("sessions")].map(|root| Source {
                kind: "claude_code",
                display_name: "Claude Code",
                root,
                format: SourceFormat::Claude,
                archived: false,
            })
        }))
        .chain(gemini_roots.iter().map(|root| Source {
            kind: "gemini",
            display_name: "Gemini CLI",
            root: root.clone(),
            format: SourceFormat::Gemini,
            archived: false,
        }))
        // 注意：这里不过滤不存在的目录。来源目录可能在应用启动后才被创建，
        // 保留它们才能在 refresh 时重新发现；不存在的目录由扫描和监听逻辑各自兜底。
        .collect()
}
pub(crate) fn split_path_list(value: &OsStr) -> Vec<PathBuf> {
    env::split_paths(value)
        .map(expand_tilde)
        .filter(|path| !path.as_os_str().is_empty())
        .collect()
}
pub(crate) fn expand_tilde(path: PathBuf) -> PathBuf {
    let Some(text) = path.to_str() else {
        return path;
    };
    if text == "~" {
        return dirs::home_dir().unwrap_or_default();
    }
    if let Some(rest) = text.strip_prefix("~/").or_else(|| {
        if cfg!(windows) {
            text.strip_prefix("~\\")
        } else {
            None
        }
    }) {
        return dirs::home_dir().unwrap_or_default().join(rest);
    }
    path
}

pub(crate) fn path_identity(path: &Path) -> String {
    fs::canonicalize(path)
        .map(|value| value.to_string_lossy().into_owned())
        .unwrap_or_else(|_| path.to_string_lossy().into_owned())
}
pub(crate) fn existing_watch_root(path: &Path) -> Option<PathBuf> {
    let blocked: Vec<PathBuf> = [
        dirs::home_dir(),
        dirs::config_dir(),
        dirs::data_dir(),
        dirs::data_local_dir(),
        dirs::cache_dir(),
    ]
    .into_iter()
    .flatten()
    .collect();
    existing_watch_root_within(path, &blocked)
}

pub(crate) fn existing_watch_root_within(path: &Path, blocked: &[PathBuf]) -> Option<PathBuf> {
    let mut current = path;
    loop {
        if current.is_dir() {
            // 目录不存在时向上回溯到最近的现有父目录（如 ~/.codex/sessions
            // 尚未创建时监听 ~/.codex），但绝不回溯到 blocked 中的目录
            // （主目录、系统配置/数据目录等，如 ~/Library/Application Support
            // 会连带递归监听 Cursor/Devin 的默认根）或文件系统根，
            // 递归监听这些目录的代价过高。
            if current.parent().is_none() || blocked.iter().any(|b| b == current) {
                return None;
            }
            return Some(current.into());
        }
        current = current.parent()?;
    }
}

pub(crate) fn watch_roots_for(config: &crate::config::SourceRoots) -> super::WatchRoots {
    use notify::RecursiveMode::{NonRecursive, Recursive};
    let mut roots = BTreeMap::new();
    for source in configured_sources(config) {
        // 父目录只需观察 history.jsonl 和会话目录的创建、删除。
        if source.format == SourceFormat::Claude
            && let Some(parent) = source.root.parent()
            && parent.is_dir()
            && existing_watch_root(parent).is_some()
        {
            roots.entry(parent.to_owned()).or_insert(NonRecursive);
            if source.root.is_dir() {
                roots.insert(source.root, Recursive);
            }
        } else if let Some(root) = existing_watch_root(&source.root) {
            roots.insert(root, Recursive);
        }
    }
    roots
}

pub(crate) fn is_compressed_codex_rollout(path: &Path) -> bool {
    path.file_name()
        .and_then(|value| value.to_str())
        .is_some_and(|name| name.ends_with(".jsonl.zst"))
}

fn is_codex_rollout(path: &Path) -> bool {
    path.file_name()
        .and_then(|value| value.to_str())
        .is_some_and(|name| name.ends_with(".jsonl") || name.ends_with(".jsonl.zst"))
}

/// Codex 回退可为同一线程写出带独立 rollout ID 的新文件。
pub(super) fn codex_rollout_name(path: &Path) -> Option<(&str, uuid::Uuid, Option<uuid::Uuid>)> {
    let name = path.file_name()?.to_str()?.strip_prefix("rollout-")?;
    let name = name
        .strip_suffix(".zst")
        .unwrap_or(name)
        .strip_suffix(".jsonl")?;
    let stamp = name.get(..19)?;
    let ids = name.get(19..)?.strip_prefix('-')?;
    let (thread, generation) = if let Some((thread, generation)) = ids.split_once('_') {
        (thread, Some(uuid::Uuid::parse_str(generation).ok()?))
    } else {
        (ids, None)
    };
    Some((stamp, uuid::Uuid::parse_str(thread).ok()?, generation))
}

pub(super) fn codex_rollout_files(
    root: &Path,
) -> impl Iterator<Item = walkdir::Result<walkdir::DirEntry>> {
    WalkDir::new(root)
        .max_depth(16)
        .follow_links(false)
        .into_iter()
        .filter(|entry| {
            entry.as_ref().map_or(true, |entry| {
                entry.file_type().is_file() && is_codex_rollout(entry.path())
            })
        })
}

pub(crate) fn codex_rollout_counterpart(path: &Path) -> Option<PathBuf> {
    if !is_codex_rollout(path) {
        return None;
    }
    Some(if is_compressed_codex_rollout(path) {
        path.with_extension("")
    } else {
        path.with_added_extension("zst")
    })
}

/// Codex 会把历史 rollout 压缩为 `.jsonl.zst`；同一会话并存时优先未压缩文件。
fn discover_codex_files(root: &Path) -> Vec<PathBuf> {
    let mut best: BTreeMap<PathBuf, (bool, PathBuf)> = BTreeMap::new();
    for entry in codex_rollout_files(root).filter_map(Result::ok) {
        let path = entry.into_path();
        let compressed = is_compressed_codex_rollout(&path);
        let key = if compressed {
            path.with_extension("")
        } else {
            path.clone()
        };
        let candidate = (compressed, path);
        best.entry(key)
            .and_modify(|current| {
                if current.0 && !candidate.0 {
                    *current = candidate.clone();
                }
            })
            .or_insert(candidate);
    }
    let mut files = best.into_values().map(|(_, path)| path).collect::<Vec<_>>();
    files.sort();
    files
}

pub(crate) fn discover_files(source: &Source) -> Vec<PathBuf> {
    if matches!(source.format, SourceFormat::Codex) {
        return discover_codex_files(&source.root);
    }
    if source.format == SourceFormat::ClaudeCowork {
        return claude_cowork::discover_files(source);
    }
    if matches!(source.format, SourceFormat::Grok) {
        return grok::discover_files(source);
    }
    if matches!(
        source.format,
        SourceFormat::OpenCode
            | SourceFormat::Kilo
            | SourceFormat::ZCode
            | SourceFormat::QoderDb
            | SourceFormat::Devin
            | SourceFormat::Hermes
            | SourceFormat::MiniMaxCode
            | SourceFormat::Cline
            | SourceFormat::Antigravity
    ) {
        return source
            .root
            .exists()
            .then(|| source.root.clone())
            .into_iter()
            .collect();
    }
    if matches!(source.format, SourceFormat::Kimi) {
        return kimi::discover_files(source);
    }
    if matches!(source.format, SourceFormat::Copilot) {
        return copilot::discover_files(source);
    }
    if matches!(source.format, SourceFormat::VsCodeCopilot) {
        return vscode_copilot::discover_files(source);
    }
    if matches!(source.format, SourceFormat::DeepSeek) {
        return deepseek::discover_files(source);
    }
    if matches!(source.format, SourceFormat::JetBrainsAir) {
        return jetbrains_air::discover_files(source);
    }
    if matches!(
        source.format,
        SourceFormat::WorkBuddy | SourceFormat::CodeBuddy | SourceFormat::Qoder
    ) {
        return workbuddy::discover_files(source);
    }
    let extension =
        if matches!(source.format, SourceFormat::Claude) && source.root.ends_with("sessions") {
            "json"
        } else {
            "jsonl"
        };
    WalkDir::new(&source.root)
        .max_depth(16)
        .follow_links(false)
        .into_iter()
        .filter_map(Result::ok)
        .filter(|entry| {
            entry.file_type().is_file()
                && entry.path().extension().and_then(|value| value.to_str()) == Some(extension)
        })
        .map(|entry| entry.into_path())
        .collect()
}

pub(crate) fn source_matches_path(source: &Source, path: &Path) -> bool {
    if matches!(source.format, SourceFormat::Codex) {
        return is_codex_rollout(path);
    }
    if matches!(source.format, SourceFormat::Gemini) {
        return gemini::matches_path(&source.root, path);
    }
    if source.format == SourceFormat::ClaudeCowork {
        return claude_cowork::matches_path(&source.root, path);
    }
    if matches!(source.format, SourceFormat::Grok) {
        return grok::matches_path(&source.root, path);
    }
    if matches!(source.format, SourceFormat::Cursor) {
        return cursor::matches_path(&source.root, path);
    }
    if matches!(source.format, SourceFormat::Devin) {
        return devin::matches_path(&source.root, path);
    }
    if matches!(source.format, SourceFormat::Hermes) {
        return hermes::matches_path(&source.root, path);
    }
    if matches!(source.format, SourceFormat::Antigravity) {
        return antigravity::matches_path(&source.root, path);
    }
    if matches!(source.format, SourceFormat::Cline) {
        return cline::matches_path(&source.root, path);
    }
    if matches!(
        source.format,
        SourceFormat::OpenCode
            | SourceFormat::Kilo
            | SourceFormat::ZCode
            | SourceFormat::QoderDb
            | SourceFormat::MiniMaxCode
    ) {
        return opencode_event_matches(&source.root, path);
    }
    if matches!(source.format, SourceFormat::Kimi) {
        return kimi::matches_path(path);
    }
    if matches!(source.format, SourceFormat::Copilot) {
        return copilot::matches_path(&source.root, path);
    }
    if matches!(source.format, SourceFormat::VsCodeCopilot) {
        return vscode_copilot::matches_path(&source.root, path);
    }
    if matches!(source.format, SourceFormat::DeepSeek) {
        return deepseek::matches_path(&source.root, path);
    }
    if matches!(source.format, SourceFormat::JetBrainsAir) {
        return jetbrains_air::matches_path(&source.root, path);
    }
    if matches!(
        source.format,
        SourceFormat::WorkBuddy | SourceFormat::CodeBuddy | SourceFormat::Qoder
    ) {
        return workbuddy::matches_path(&source.root, path);
    }
    let extension =
        if matches!(source.format, SourceFormat::Claude) && source.root.ends_with("sessions") {
            "json"
        } else {
            "jsonl"
        };
    path.extension().and_then(|value| value.to_str()) == Some(extension)
}

pub(crate) fn opencode_event_matches(database: &Path, path: &Path) -> bool {
    if path == database {
        return true;
    }
    let Some(database_name) = database.file_name().and_then(|value| value.to_str()) else {
        return false;
    };
    // 只读连接也可能更新共享内存，不能用 -shm 变化触发再次扫描。
    path.parent() == database.parent()
        && matches!(
            path.file_name().and_then(|value| value.to_str()),
            Some(name) if name == format!("{database_name}-wal")
        )
}
