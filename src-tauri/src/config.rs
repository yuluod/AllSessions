use std::{
    collections::BTreeSet,
    fs::{self, OpenOptions},
    io::{ErrorKind, Write},
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::sessions::ModelPrices;

const ROOT_LIMIT_PER_KIND: usize = 16;
const ROOT_TEXT_LIMIT: usize = 1024;
const SOURCE_KINDS: [&str; 28] = [
    "codex",
    "codex_archived",
    "claude",
    "claude_cowork",
    "gemini",
    "antigravity",
    "grok",
    "pi",
    "omp",
    "kimi",
    "opencode",
    "kilo",
    "zcode",
    "cursor",
    "devin",
    "copilot",
    "hermes",
    "minimax_code",
    "factory_droid",
    "vscode_copilot",
    "deepseek",
    "jetbrains_air",
    "workbuddy",
    "codebuddy",
    "qoder",
    "qoder_cn",
    "qoder_ide",
    "qoder_desktop",
];

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub sources: SourceRoots,
    pub preferences: Preferences,
    pub encrypt_deletion_backups: bool,
    pub export_redaction: crate::export_redaction::ExportRedaction,
    #[serde(skip_serializing_if = "ModelPrices::is_empty")]
    pub(crate) model_prices: ModelPrices,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Preferences {
    pub keep_running_in_tray: bool,
    pub check_updates_on_startup: bool,
    /// 登录系统后自动启动并驻留托盘；默认关闭，由设置页开关控制。
    pub launch_at_login: bool,
    /// 恢复会话使用的终端应用；"auto" 按平台内置顺序自动探测，
    /// "custom" 使用 terminal_custom 指定的应用。
    pub terminal_app: String,
    /// 自定义终端的应用名称或可执行文件路径。
    pub terminal_custom: String,
    /// 应用图标变体；合法取值见 `app_icon::ICON_IDS`。
    pub app_icon: String,
    /// 允许把会话内容中的 http/https/mailto 链接交给系统打开；默认关闭。
    pub open_external_links: bool,
    /// 关闭窗口后不在程序坞显示（仅 macOS 有实际行为）；默认开启。
    /// 只在 `keep_running_in_tray` 为真时起作用，菜单栏图标始终保留。
    pub hide_dock_icon_when_closed: bool,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            keep_running_in_tray: true,
            check_updates_on_startup: true,
            launch_at_login: false,
            terminal_app: "auto".to_string(),
            terminal_custom: String::new(),
            app_icon: "default".to_string(),
            open_external_links: false,
            hide_dock_icon_when_closed: true,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SourceRoots {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub codex: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub codex_archived: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub claude: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub claude_cowork: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gemini: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub grok: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pi: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub omp: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kimi: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub opencode: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kilo: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub zcode: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cursor: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub devin: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub copilot: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hermes: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub minimax_code: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub factory_droid: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vscode_copilot: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub deepseek: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub jetbrains_air: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workbuddy: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub codebuddy: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub qoder: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub qoder_cn: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub qoder_ide: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub qoder_desktop: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub antigravity: Option<Vec<String>>,
}

impl SourceRoots {
    pub fn get(&self, kind: &str) -> Option<&Vec<String>> {
        match kind {
            "codex" => self.codex.as_ref(),
            "codex_archived" => self.codex_archived.as_ref(),
            "claude" => self.claude.as_ref(),
            "claude_cowork" => self.claude_cowork.as_ref(),
            "gemini" => self.gemini.as_ref(),
            "antigravity" => self.antigravity.as_ref(),
            "grok" => self.grok.as_ref(),
            "pi" => self.pi.as_ref(),
            "omp" => self.omp.as_ref(),
            "kimi" => self.kimi.as_ref(),
            "opencode" => self.opencode.as_ref(),
            "kilo" => self.kilo.as_ref(),
            "zcode" => self.zcode.as_ref(),
            "cursor" => self.cursor.as_ref(),
            "devin" => self.devin.as_ref(),
            "copilot" => self.copilot.as_ref(),
            "hermes" => self.hermes.as_ref(),
            "minimax_code" => self.minimax_code.as_ref(),
            "factory_droid" => self.factory_droid.as_ref(),
            "vscode_copilot" => self.vscode_copilot.as_ref(),
            "deepseek" => self.deepseek.as_ref(),
            "jetbrains_air" => self.jetbrains_air.as_ref(),
            "workbuddy" => self.workbuddy.as_ref(),
            "codebuddy" => self.codebuddy.as_ref(),
            "qoder" => self.qoder.as_ref(),
            "qoder_cn" => self.qoder_cn.as_ref(),
            "qoder_ide" => self.qoder_ide.as_ref(),
            "qoder_desktop" => self.qoder_desktop.as_ref(),
            _ => None,
        }
    }

    fn set(&mut self, kind: &str, roots: Option<Vec<String>>) {
        match kind {
            "codex" => self.codex = roots,
            "codex_archived" => self.codex_archived = roots,
            "claude" => self.claude = roots,
            "claude_cowork" => self.claude_cowork = roots,
            "gemini" => self.gemini = roots,
            "antigravity" => self.antigravity = roots,
            "grok" => self.grok = roots,
            "pi" => self.pi = roots,
            "omp" => self.omp = roots,
            "kimi" => self.kimi = roots,
            "opencode" => self.opencode = roots,
            "kilo" => self.kilo = roots,
            "zcode" => self.zcode = roots,
            "cursor" => self.cursor = roots,
            "devin" => self.devin = roots,
            "copilot" => self.copilot = roots,
            "hermes" => self.hermes = roots,
            "minimax_code" => self.minimax_code = roots,
            "factory_droid" => self.factory_droid = roots,
            "vscode_copilot" => self.vscode_copilot = roots,
            "deepseek" => self.deepseek = roots,
            "jetbrains_air" => self.jetbrains_air = roots,
            "workbuddy" => self.workbuddy = roots,
            "codebuddy" => self.codebuddy = roots,
            "qoder" => self.qoder = roots,
            "qoder_cn" => self.qoder_cn = roots,
            "qoder_ide" => self.qoder_ide = roots,
            "qoder_desktop" => self.qoder_desktop = roots,
            _ => {}
        }
    }
}

pub fn config_path() -> Option<PathBuf> {
    if let Some(custom) = std::env::var_os("ALLSESSIONS_CONFIG_PATH") {
        return Some(PathBuf::from(custom));
    }
    dirs::config_dir().map(|dir| dir.join("AllSessions").join("config.json"))
}

pub fn load(path: &Path) -> Result<AppConfig, String> {
    match fs::read_to_string(path) {
        Ok(text) => serde_json::from_str(&text)
            .map_err(|error| format!("配置文件格式无效（{}）：{error}", path.display())),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(AppConfig::default()),
        Err(error) => Err(format!("无法读取配置文件（{}）：{error}", path.display())),
    }
}

pub fn save(path: &Path, config: &AppConfig) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|error| format!("无法创建配置目录（{}）：{error}", parent.display()))?;
    }
    let text = serde_json::to_string_pretty(config).map_err(|error| error.to_string())?;
    let temporary = path.with_extension("json.tmp");
    fs::write(&temporary, format!("{text}\n"))
        .map_err(|error| format!("无法写入配置文件（{}）：{error}", temporary.display()))?;
    if let Err(error) = fs::rename(&temporary, path) {
        let _ = fs::remove_file(&temporary);
        return Err(format!("无法保存配置文件（{}）：{error}", path.display()));
    }
    Ok(())
}

/// 显式修复损坏配置时调用：先将原文件按字节保留为时间戳命名的 `.broken` 副本
/// （继承原访问权限），再原子替换配置文件；任意步骤失败都保持原件不变，
/// 且不把损坏配置正文写入错误或日志。
pub fn save_with_broken_backup(path: &Path, config: &AppConfig) -> Result<Option<PathBuf>, String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|error| format!("无法创建配置目录（{}）：{error}", parent.display()))?;
    }
    let text = serde_json::to_string_pretty(config).map_err(|error| error.to_string())?;
    let temporary = path.with_extension("json.tmp");
    fs::write(&temporary, format!("{text}\n"))
        .map_err(|error| format!("无法写入配置文件（{}）：{error}", temporary.display()))?;

    let backup = match backup_broken_file(path) {
        Ok(backup) => backup,
        Err(error) => {
            let _ = fs::remove_file(&temporary);
            return Err(error);
        }
    };

    if let Err(error) = fs::rename(&temporary, path) {
        let _ = fs::remove_file(&temporary);
        if let Some(backup_path) = &backup {
            let _ = fs::remove_file(backup_path);
        }
        return Err(format!("无法保存配置文件（{}）：{error}", path.display()));
    }
    Ok(backup)
}

fn backup_broken_file(path: &Path) -> Result<Option<PathBuf>, String> {
    let metadata = match fs::metadata(path) {
        Ok(metadata) if metadata.is_file() => metadata,
        Ok(_) => return Ok(None),
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(format!(
                "无法读取待修复配置文件信息（{}）：{error}",
                path.display()
            ));
        }
    };
    let bytes = fs::read(path)
        .map_err(|error| format!("无法读取待修复配置文件（{}）：{error}", path.display()))?;
    let permissions = metadata.permissions();
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("config.json");
    let stamp = jiff::Timestamp::now()
        .strftime("%Y%m%dT%H%M%SZ")
        .to_string();

    for suffix in 0u32..1000 {
        let candidate_name = if suffix == 0 {
            format!("{file_name}.{stamp}.broken")
        } else {
            format!("{file_name}.{stamp}-{suffix}.broken")
        };
        let candidate = parent.join(candidate_name);
        let mut open_options = OpenOptions::new();
        open_options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            // 创建时即限定 0600，避免在 POSIX 普通 umask 下写入期间比原件权限更宽。
            open_options.mode(0o600);
        }
        match open_options.open(&candidate) {
            Ok(mut file) => {
                let write_result = file.write_all(&bytes).and_then(|()| file.sync_all());
                let perm_result = write_result.and_then(|()| {
                    #[cfg(unix)]
                    {
                        use std::os::unix::fs::PermissionsExt;
                        // 仅允许比 0600 更严格（例如原件为 0400），绝不放宽组/其他用户权限。
                        let strict_mode = permissions.mode() & 0o600;
                        let target_mode = if strict_mode == 0 { 0o600 } else { strict_mode };
                        fs::set_permissions(&candidate, fs::Permissions::from_mode(target_mode))
                    }
                    #[cfg(not(unix))]
                    {
                        fs::set_permissions(&candidate, permissions.clone())
                    }
                });
                if let Err(error) = perm_result {
                    let _ = fs::remove_file(&candidate);
                    return Err(format!(
                        "无法保留损坏配置文件副本（{}）：{error}",
                        candidate.display()
                    ));
                }
                return Ok(Some(candidate));
            }
            Err(error) if error.kind() == ErrorKind::AlreadyExists => continue,
            Err(error) => {
                return Err(format!(
                    "无法创建损坏配置文件副本（{}）：{error}",
                    candidate.display()
                ));
            }
        }
    }
    Err("无法生成唯一的损坏配置文件副本名称".to_string())
}

fn normalize_root_list(value: &Value, kind: &str) -> Result<Vec<String>, String> {
    let items = value
        .as_array()
        .ok_or_else(|| format!("来源 {kind} 的根目录必须是数组"))?;
    if items.len() > ROOT_LIMIT_PER_KIND {
        return Err(format!("来源 {kind} 的根目录最多 {ROOT_LIMIT_PER_KIND} 个"));
    }
    let mut seen = BTreeSet::new();
    let mut roots = Vec::with_capacity(items.len());
    for item in items {
        let raw = item
            .as_str()
            .ok_or_else(|| format!("来源 {kind} 的根目录必须是字符串"))?;
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err(format!("来源 {kind} 的根目录不能为空"));
        }
        if trimmed.chars().count() > ROOT_TEXT_LIMIT {
            return Err(format!("来源 {kind} 的根目录过长"));
        }
        if seen.insert(trimmed.to_string()) {
            roots.push(trimmed.to_string());
        }
    }
    Ok(roots)
}

pub fn parse_sources(value: &Value) -> Result<SourceRoots, String> {
    let object = value
        .as_object()
        .ok_or_else(|| "sources 必须是对象".to_string())?;
    for key in object.keys() {
        if !SOURCE_KINDS.contains(&key.as_str()) {
            return Err(format!("未知的来源类型：{key}"));
        }
    }
    let mut roots = SourceRoots::default();
    for kind in SOURCE_KINDS {
        match object.get(kind) {
            None | Some(Value::Null) => roots.set(kind, None),
            Some(list) => roots.set(kind, Some(normalize_root_list(list, kind)?)),
        }
    }
    Ok(roots)
}

pub fn parse_preferences(value: &Value) -> Result<Preferences, String> {
    let preferences: Preferences =
        serde_json::from_value(value.clone()).map_err(|error| format!("常规设置无效：{error}"))?;
    if !crate::app_icon::ICON_IDS.contains(&preferences.app_icon.as_str()) {
        return Err(format!(
            "常规设置无效：未知的图标变体 {}",
            preferences.app_icon
        ));
    }
    Ok(preferences)
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use tempfile::tempdir;

    use super::{
        AppConfig, Preferences, SourceRoots, load, parse_preferences, parse_sources, save,
    };

    #[test]
    fn 缺失配置文件时返回默认配置() {
        let directory = tempdir().unwrap();
        let path = directory.path().join("config.json");
        assert_eq!(load(&path).unwrap(), AppConfig::default());
    }

    #[test]
    fn 旧配置缺少常规设置时使用安全默认值() {
        let directory = tempdir().unwrap();
        let path = directory.path().join("config.json");
        std::fs::write(&path, r#"{"sources":{}}"#).unwrap();
        let config = load(&path).unwrap();
        assert_eq!(config.preferences, Preferences::default());
        assert!(config.model_prices.is_empty());
        assert!(config.preferences.keep_running_in_tray);
        assert!(config.preferences.check_updates_on_startup);
    }

    #[test]
    fn 配置保存后可以原样读回() {
        let directory = tempdir().unwrap();
        let path = directory.path().join("nested").join("config.json");
        let config = serde_json::from_value(json!({
            "sources": {"codex": ["~/codex-alt"]},
            "model_prices": {
                "Provider/Custom-Local": {"input": 1.5, "output": 3, "cache_read": 0, "cache_write": 0}
            }
        })).unwrap();
        save(&path, &config).unwrap();
        assert_eq!(load(&path).unwrap(), config);
        assert_eq!(
            serde_json::to_value(config).unwrap()["model_prices"]["custom-local"]["input"],
            1.5
        );
    }

    #[test]
    fn 无效的模型单价和重复前缀会报错() {
        let directory = tempdir().unwrap();
        let path = directory.path().join("config.json");
        let price = json!({"input": 1, "output": 2, "cache_read": 0, "cache_write": 0});
        for (prices, message) in [
            (
                json!({"custom": {"input": -1, "output": 2, "cache_read": 0, "cache_write": 0}}),
                "模型单价",
            ),
            (
                json!({"custom": price, "provider/CUSTOM": price}),
                "重复的归一化前缀",
            ),
        ] {
            std::fs::write(&path, json!({"model_prices": prices}).to_string()).unwrap();
            assert!(load(&path).unwrap_err().contains(message));
        }
    }

    #[test]
    fn 无效配置文件会报错而不是静默覆盖() {
        let directory = tempdir().unwrap();
        let path = directory.path().join("config.json");
        std::fs::write(&path, "{ not json").unwrap();
        assert!(load(&path).unwrap_err().contains("格式无效"));
    }

    #[test]
    fn 解析来源会修剪去重并接受空数组() {
        let parsed = parse_sources(&json!({
            "codex": [" ~/a ", "~/a", "~/b"],
            "claude": [],
            "gemini": null
        }))
        .unwrap();
        assert_eq!(
            parsed.codex,
            Some(vec!["~/a".to_string(), "~/b".to_string()])
        );
        assert_eq!(parsed.claude, Some(Vec::new()));
        assert_eq!(parsed.gemini, None);
        assert_eq!(parsed.codex_archived, None);
        assert_eq!(parsed.pi, None);
        assert_eq!(parsed.kimi, None);
        assert_eq!(parsed.opencode, None);
        assert_eq!(parsed.zcode, None);
        assert_eq!(parsed.cursor, None);
        assert_eq!(parsed.devin, None);
    }

    #[test]
    fn 解析来源拒绝非法输入() {
        assert!(parse_sources(&json!({ "unknown": [] })).is_err());
        assert!(parse_sources(&json!({ "codex": "x" })).is_err());
        assert!(parse_sources(&json!({ "codex": [""] })).is_err());
        assert!(parse_sources(&json!({ "codex": [1] })).is_err());
        assert!(parse_sources(&json!(["codex"])).is_err());
    }

    #[test]
    fn 解析来源限制根目录数量() {
        let too_many = vec!["x"; 17];
        assert!(parse_sources(&json!({ "codex": too_many })).is_err());
    }

    #[test]
    fn 空对象等价于全部跟随默认() {
        assert_eq!(parse_sources(&json!({})).unwrap(), SourceRoots::default());
    }

    #[test]
    fn 常规设置要求布尔值且拒绝未知字段() {
        let preferences = parse_preferences(&json!({
            "keep_running_in_tray": false,
            "check_updates_on_startup": true,
            "launch_at_login": true
        }))
        .unwrap();
        assert!(!preferences.keep_running_in_tray);
        assert!(preferences.check_updates_on_startup);
        assert!(preferences.launch_at_login);
        assert!(!parse_preferences(&json!({})).unwrap().launch_at_login);
        assert!(!parse_preferences(&json!({})).unwrap().open_external_links);
        assert!(
            parse_preferences(&json!({ "open_external_links": true }))
                .unwrap()
                .open_external_links
        );
        // 旧配置缺少该字段时沿用默认：关闭窗口后退出程序坞 / 任务栏。
        assert!(
            parse_preferences(&json!({}))
                .unwrap()
                .hide_dock_icon_when_closed
        );
        assert!(
            !parse_preferences(&json!({ "hide_dock_icon_when_closed": false }))
                .unwrap()
                .hide_dock_icon_when_closed
        );
        assert!(parse_preferences(&json!({ "hide_dock_icon_when_closed": "yes" })).is_err());
        assert!(parse_preferences(&json!({ "keep_running_in_tray": "yes" })).is_err());
        assert!(parse_preferences(&json!({ "unknown": true })).is_err());
    }

    #[test]
    fn 图标设置只接受已知变体且缺省为经典() {
        assert_eq!(parse_preferences(&json!({})).unwrap().app_icon, "default");
        assert_eq!(
            parse_preferences(&json!({ "app_icon": "amber" }))
                .unwrap()
                .app_icon,
            "amber"
        );
        assert!(parse_preferences(&json!({ "app_icon": "diamond" })).is_err());
        assert!(parse_preferences(&json!({ "app_icon": 3 })).is_err());
    }

    #[test]
    fn 损坏配置备份遵循安全权限与冲突递增且失败保留原件() {
        let directory = tempdir().unwrap();
        let path = directory.path().join("config.json");
        std::fs::write(&path, "{broken json").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        }

        // 连续两次备份同一损坏文件，验证同秒冲突会自动递增后缀且不覆盖已有备份。
        let first = super::backup_broken_file(&path).unwrap().unwrap();
        let second = super::backup_broken_file(&path).unwrap().unwrap();
        assert_ne!(first, second);
        assert_eq!(std::fs::read_to_string(&first).unwrap(), "{broken json");
        assert_eq!(std::fs::read_to_string(&second).unwrap(), "{broken json");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(&first).unwrap().permissions().mode() & 0o777,
                0o600
            );
            assert_eq!(
                std::fs::metadata(&second).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }

        // 即使原件权限偏宽（如 0o644），备份文件也必须收紧到 0o600。
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
            let third = super::backup_broken_file(&path).unwrap().unwrap();
            assert_eq!(
                std::fs::metadata(&third).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }

        // 备份目录不可写时：save_with_backup 失败且原件完好保留。
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let ro_dir = tempdir().unwrap();
            let ro_config = ro_dir.path().join("config.json");
            std::fs::write(&ro_config, "{original broken").unwrap();
            std::fs::set_permissions(ro_dir.path(), std::fs::Permissions::from_mode(0o500))
                .unwrap();
            let save_result = super::save_with_broken_backup(&ro_config, &AppConfig::default());
            std::fs::set_permissions(ro_dir.path(), std::fs::Permissions::from_mode(0o700))
                .unwrap();
            assert!(save_result.is_err());
            assert_eq!(
                std::fs::read_to_string(&ro_config).unwrap(),
                "{original broken"
            );
        }
    }
}
