use yaml_edit::{AsYaml, Mapping, YamlFile};

use super::{NAME, config_change};

const PLUGIN_ID: &str = "allsessions-mcp";
const PLUGIN_NAME: &str = "@deepseek-ai/dsh-mcp-client";
const TRANSPORT: &str = "streamable-http";

pub(super) fn snippet(url: &str) -> String {
    format!(
        "- insert:\n    - id: {PLUGIN_ID}\n      name: '{PLUGIN_NAME}'\n      config:\n        serverName: {NAME}\n        transport: {TRANSPORT}\n        url: {url}\n"
    )
}

fn parse(input: &str) -> Result<YamlFile, String> {
    let file: YamlFile = input
        .parse()
        .map_err(|_| "现有 DeepSeek 配置不是有效的 YAML，请手动合并")?;
    if file.documents().count() > 1 {
        return Err("DeepSeek 配置包含多个 YAML 文档，请手动合并".into());
    }
    Ok(file)
}

fn field(mapping: &Mapping, key: &str) -> Option<String> {
    Some(mapping.get(key)?.as_scalar()?.as_string())
}

pub(super) fn update(
    input: &str,
    url: &str,
    enabled: Option<bool>,
) -> Result<(bool, Option<String>), String> {
    let file = parse(input)?;
    let Some(document) = file
        .document()
        .filter(|document| document.value_node().is_some())
    else {
        if enabled != Some(true) {
            return Ok((false, None));
        }
        let separator = if input.is_empty() || input.ends_with('\n') {
            ""
        } else {
            "\n"
        };
        let updated = format!("{input}{separator}{}", snippet(url));
        parse(&updated)?;
        return Ok((true, Some(updated)));
    };
    let operations = document
        .as_sequence()
        .ok_or("DeepSeek 配置顶层必须是 Cordis 操作列表")?;
    let mut existing = None;
    let mut overrides = HashSet::new();
    for (operation_index, operation) in operations.values().enumerate() {
        let operation = operation
            .as_mapping()
            .ok_or("DeepSeek 配置包含无效的 Cordis 操作")?;
        let Some(insertion) = operation.get("insert") else {
            overrides.extend(field(operation, "id"));
            continue;
        };
        let plugins = insertion
            .as_sequence()
            .ok_or("DeepSeek 配置中的 insert 必须是插件列表")?;
        for (index, plugin) in plugins.values().enumerate() {
            let plugin = plugin
                .as_mapping()
                .ok_or("DeepSeek 配置包含无法识别的插件条目")?;
            let id = field(plugin, "id");
            let config = plugin.get_mapping("config");
            let server_name = config
                .as_ref()
                .and_then(|config| field(config, "serverName"));
            if id.as_deref() != Some(PLUGIN_ID) && server_name.as_deref() != Some(NAME) {
                continue;
            }
            let matches = field(plugin, "name").as_deref() == Some(PLUGIN_NAME)
                && server_name.as_deref() == Some(NAME)
                && field(plugin, "disabled").as_deref() != Some("true")
                && config.is_some_and(|config| {
                    field(&config, "transport").as_deref() == Some(TRANSPORT)
                        && field(&config, "url").as_deref() == Some(url)
                });
            if !matches || existing.is_some() {
                return Err(
                    "DeepSeek 配置中已有冲突或重复的 AllSessions 插件，请检查原有条目".into(),
                );
            }
            existing = Some((operation_index, plugins.clone(), index, id));
        }
    }
    if overrides.contains(PLUGIN_ID)
        || existing
            .as_ref()
            .is_some_and(|(_, _, _, id)| id.as_ref().is_some_and(|id| overrides.contains(id)))
    {
        return Err("DeepSeek 配置中存在针对 AllSessions 插件的覆盖，请先检查原有条目".into());
    }

    let (enabled, changed) = config_change(existing.as_ref().map(|_| true), enabled)?;
    if !changed {
        return Ok((enabled, None));
    }
    if let Some((operation_index, plugins, index, _)) = existing {
        if plugins.len() > 1 {
            plugins.remove(index);
        } else if operations.len() == 1 {
            operations.clear();
        } else {
            operations.remove(operation_index);
        }
    } else {
        let entry = parse(&snippet(url))?
            .document()
            .and_then(|doc| doc.as_sequence())
            .and_then(|sequence| sequence.first())
            .ok_or("无法生成 AllSessions 的 Cordis 配置")?;
        operations.push(entry);
    }
    let updated = file.to_string();
    parse(&updated)?;
    Ok((enabled, Some(updated)))
}
use std::collections::HashSet;
