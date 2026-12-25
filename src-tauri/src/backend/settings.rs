use super::{ApiError, BackendState, lock_error};
use crate::config::{self, AppConfig};
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    sync::Mutex,
};
use tauri::AppHandle;

// 写盘失败时保留运行中的配置，避免内存与磁盘不一致。
fn save(
    path: &Path,
    current: &mut AppConfig,
    next: AppConfig,
    startup_error: &Mutex<Option<String>>,
    repair: bool,
) -> Result<Option<PathBuf>, ApiError> {
    let mut recovery = startup_error.lock().map_err(lock_error)?;
    if recovery.is_some() && !repair {
        return Err(ApiError::invalid("请先在设置中修复配置文件"));
    }
    let backup = if recovery.is_some() && repair {
        config::save_with_broken_backup(path, &next)?
    } else {
        config::save(path, &next)?;
        None
    };
    *current = next;
    *recovery = None;
    Ok(backup)
}

pub(super) fn sources(
    state: &BackendState,
    app: &AppHandle,
    body: &Value,
) -> Result<Value, ApiError> {
    let sources = config::parse_sources(
        body.get("sources")
            .ok_or_else(|| ApiError::invalid("缺少 sources 字段"))?,
    )?;
    let config_path = state
        .config_path
        .as_deref()
        .ok_or_else(|| "无法确定配置文件位置".to_string())?;
    let backup = {
        let mut config = state.config.lock().map_err(lock_error)?;
        let mut next = config.clone();
        next.sources = sources;
        let repair = body.get("repair").and_then(Value::as_bool) == Some(true);
        save(config_path, &mut config, next, &state.startup_error, repair)?
    };
    // 来源可能已变化，重扫复用后台路径（发布摘要在前、索引重建在后），
    // 不在会话锁内做全量刷新。设置保存本身已成功，重扫失败只记录到
    // 索引状态并在 /api/search 上报，不当作保存失败。
    if let Err(error) = state.scan_locked(app, None) {
        eprintln!("保存设置后的会话重扫失败：{error}");
    }
    let mut payload = state.settings_payload(app)?;
    if let Some(backup_path) = backup {
        payload["recovery_backup_path"] = json!(backup_path.to_string_lossy());
    }
    Ok(payload)
}

pub(super) fn preferences(
    state: &BackendState,
    app: &AppHandle,
    body: &Value,
) -> Result<Value, ApiError> {
    let preferences = config::parse_preferences(
        body.get("preferences")
            .ok_or_else(|| ApiError::invalid("缺少 preferences 字段"))?,
    )?;
    let config_path = state
        .config_path
        .as_deref()
        .ok_or_else(|| "无法确定配置文件位置".to_string())?;
    let mut config = state.config.lock().map_err(lock_error)?;
    let icon_changed = config.preferences.app_icon != preferences.app_icon;
    let app_icon = preferences.app_icon.clone();
    let launch_at_login = preferences.launch_at_login;
    let mut next = config.clone();
    next.preferences = preferences;
    save(config_path, &mut config, next, &state.startup_error, false)?;
    drop(config);
    // 图标切换立即生效；失败只在内部记录，不影响设置保存结果。
    crate::app_icon::apply(app, &app_icon);
    // 登录自启动注册与偏好保持同步；失败同样只记录。
    crate::sync_autostart(app, launch_at_login);
    let mut payload = state.settings_payload(app)?;
    // Windows 托盘可能受系统刷新时机影响，切换后提供可选重启入口。
    payload["app_icon_restart_available"] = json!(cfg!(target_os = "windows") && icon_changed);
    Ok(payload)
}

pub(super) fn model_price(state: &BackendState, body: &Value) -> Result<Value, ApiError> {
    let path = state.config_path.as_deref().ok_or("无法确定配置文件位置")?;
    let model = body["model"]
        .as_str()
        .ok_or_else(|| ApiError::invalid("缺少模型名称"))?;
    let price = serde_json::from_value(body["price"].clone())
        .map_err(|error| ApiError::invalid(format!("模型价格无效：{error}")))?;
    let mut config = state.config.lock().map_err(lock_error)?;
    let mut next = config.clone();
    next.model_prices = config
        .model_prices
        .with_price(model, price)
        .map_err(ApiError::invalid)?;
    save(path, &mut config, next, &state.startup_error, false)?;
    Ok(json!({ "ok": true }))
}

pub(super) fn redaction(state: &BackendState, body: Value) -> Result<Value, ApiError> {
    let rules = crate::export_redaction::ExportRedaction::parse(body).map_err(ApiError::invalid)?;
    let path = state
        .config_path
        .as_deref()
        .ok_or_else(|| ApiError::invalid("无法确定配置文件位置"))?;
    let mut config = state.config.lock().map_err(lock_error)?;
    let mut updated = config.clone();
    updated.export_redaction = rules;
    save(path, &mut config, updated, &state.startup_error, false)?;
    Ok(json!(config.export_redaction))
}

pub(super) fn encryption(state: &BackendState, body: &Value) -> Result<Value, ApiError> {
    let enabled = body["enabled"]
        .as_bool()
        .ok_or_else(|| ApiError::invalid("缺少备份加密开关"))?;
    let path = state
        .config_path
        .as_deref()
        .ok_or_else(|| ApiError::invalid("无法确定配置文件位置"))?;
    let mut config = state.config.lock().map_err(lock_error)?;
    let mut updated = config.clone();
    updated.encrypt_deletion_backups = enabled;
    save(path, &mut config, updated, &state.startup_error, false)?;
    Ok(json!({"enabled": enabled}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 恢复期间只有显式修复可以替换损坏的配置() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.json");
        let broken = r#"{"sources":{"codex":["fixture"]"#;
        std::fs::write(&path, broken).unwrap();
        let recovery = Mutex::new(Some(config::load(&path).unwrap_err()));
        let mut current = AppConfig::default();
        let mut next = current.clone();
        next.encrypt_deletion_backups = true;
        let error = save(&path, &mut current, next.clone(), &recovery, false).unwrap_err();
        assert_eq!(error.code, ApiError::INVALID_REQUEST);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), broken);
        assert_eq!(current, AppConfig::default());
        assert!(recovery.lock().unwrap().is_some());

        let backup = save(&path, &mut current, AppConfig::default(), &recovery, true)
            .unwrap()
            .expect("显式修复损坏配置应保留 .broken 副本");
        assert!(backup.to_string_lossy().ends_with(".broken"));
        assert_eq!(std::fs::read(&backup).unwrap(), broken.as_bytes());
        assert_eq!(
            save(&path, &mut current, next.clone(), &recovery, false).unwrap(),
            None
        );
        assert_eq!(config::load(&path).unwrap(), next);
        let broken_count = std::fs::read_dir(dir.path())
            .unwrap()
            .filter_map(Result::ok)
            .filter(|entry| entry.file_name().to_string_lossy().ends_with(".broken"))
            .count();
        assert_eq!(broken_count, 1, "正常配置更新不应产生多余 .broken 副本");
    }

    #[cfg(unix)]
    #[test]
    fn 显式修复损坏配置时副本继承原访问权限() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.json");
        let broken = b"{\"sources\": broken";
        std::fs::write(&path, broken).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        let recovery = Mutex::new(Some(config::load(&path).unwrap_err()));
        let mut current = AppConfig::default();

        let backup = save(&path, &mut current, AppConfig::default(), &recovery, true)
            .unwrap()
            .unwrap();
        assert_eq!(std::fs::read(&backup).unwrap(), broken);
        let mode = std::fs::metadata(&backup).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }

    #[test]
    fn 保存失败不改变运行中的配置() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("not-a-directory");
        let mut current = AppConfig::default();
        let original = current.preferences.clone();
        let mut next = current.clone();
        next.preferences.launch_at_login = !original.launch_at_login;
        std::fs::write(&file, "").unwrap();
        let invalid = file.join("blocked.json");
        let recovery = Mutex::new(Some("配置读取失败".to_owned()));
        assert!(save(&invalid, &mut current, next.clone(), &recovery, true).is_err());
        assert!(recovery.lock().unwrap().is_some());
        assert_eq!(current.preferences, original);
        let valid = dir.path().join("valid.json");
        save(&valid, &mut current, next, &recovery, true).unwrap();
        assert!(recovery.lock().unwrap().is_none());
        assert_eq!(
            current.preferences,
            config::load(&valid).unwrap().preferences
        );
        assert_ne!(current.preferences, original);
    }
}
