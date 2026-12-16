use std::{
    collections::BTreeSet,
    env, fs,
    io::{ErrorKind, Write},
    path::{Component, Path, PathBuf},
};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::super::{DEFAULT_HTTP_PORT, project_directory};

mod cordis;

const NAME: &str = "allsessions";

#[derive(Serialize)]
pub(super) struct Client {
    agent: &'static str,
    targets: Vec<Target>,
}

#[derive(Clone, Copy, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
enum Scope {
    User,
    Project,
    Manual,
}

#[derive(Serialize)]
struct Target {
    scope: Scope,
    file: Option<PathBuf>,
    #[serde(skip_serializing_if = "Option::is_none")]
    group: Option<&'static str>,
    snippet: String,
    hint: Option<&'static str>,
    #[serde(skip)]
    format: Option<Format>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ConfigRequest {
    agent: String,
    scope: Scope,
    project: Option<PathBuf>,
    enabled: Option<bool>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BatchConfigRequest {
    scope: Scope,
    project: Option<PathBuf>,
    enabled: Option<bool>,
    /// 界面可见的 Agent 清单：批量只处理这些客户端，保证写入范围与
    /// 界面计数一致。缺省时保持旧口径（范围内全部客户端）。
    agents: Option<Vec<String>>,
}

#[derive(Serialize)]
struct ConfigResult {
    file: PathBuf,
    enabled: bool,
    changed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    alternate: Option<AlternateConfig>,
}

#[derive(Serialize)]
struct AlternateConfig {
    file: PathBuf,
    snippet: String,
}

#[derive(Clone, Copy)]
enum Format {
    Toml,
    Cordis,
    Json {
        group: &'static str,
        url_key: &'static str,
        transport: Option<(&'static str, &'static str)>,
    },
}

impl Format {
    fn group(self) -> &'static str {
        match self {
            Self::Toml => "mcp_servers",
            Self::Cordis => "insert",
            Self::Json { group, .. } => group,
        }
    }

    fn entry(self, url: &str) -> Value {
        let Self::Json {
            url_key, transport, ..
        } = self
        else {
            return json!({ "url": url });
        };
        let mut entry = json!({ (url_key): url });
        if let Some((key, transport)) = transport {
            entry[key] = json!(transport);
        }
        entry
    }

    fn snippet(self, url: &str) -> String {
        match self {
            Self::Toml => format!("[mcp_servers.{NAME}]\nurl = \"{url}\""),
            Self::Cordis => cordis::snippet(url),
            Self::Json { group, .. } => {
                let value = group.rsplit('.').fold(
                    json!({ (NAME): self.entry(url) }),
                    |value, key| json!({ (key): value }),
                );
                pretty(&value)
            }
        }
    }
}

fn env_path(key: &str) -> Option<PathBuf> {
    env::var_os(key)
        .map(PathBuf::from)
        .map(crate::sessions::expand_tilde)
        .filter(|path| path.is_absolute())
}

/// 给目录清单标注本机探测结果：用户级配置文件已存在，或对应来源
/// 探测到会话数据（available_roots > 0）时视为「已检测到」。
/// 未检测到的 Agent 在设置页保留展示但不可勾选。
pub(super) fn annotate_detection(clients: &mut Value, detected_sources: &BTreeSet<String>) {
    let Some(rows) = clients.as_array_mut() else {
        return;
    };
    for row in rows {
        let agent = row.get("agent").and_then(Value::as_str).unwrap_or_default();
        let config_present = row["targets"].as_array().is_some_and(|targets| {
            targets.iter().any(|target| {
                target.get("scope").and_then(Value::as_str) == Some("user")
                    && target
                        .get("file")
                        .and_then(Value::as_str)
                        .is_some_and(|file| Path::new(file).exists())
            })
        });
        row["detected"] = json!(config_present || detected_sources.contains(agent));
    }
}

pub(super) fn catalog_with_detection(
    url: &str,
    detected_sources: &BTreeSet<String>,
) -> Result<Value, String> {
    let mut value = serde_json::to_value(catalog(url)?).map_err(|error| error.to_string())?;
    annotate_detection(&mut value, detected_sources);
    Ok(value)
}

pub(super) fn catalog(url: &str) -> Result<Vec<Client>, String> {
    use Scope::{Manual, Project, User};

    let home = dirs::home_dir();
    let from_home = |path: &str| home.as_ref().map(|home| home.join(path));
    let agent_home = |key, path| env_path(key).or_else(|| from_home(path));
    let config_home = env_path("XDG_CONFIG_HOME").or_else(|| from_home(".config"));
    let omp_home = env_path("OMP_AGENT_DIR").or_else(|| {
        let config_name = env::var_os("PI_CONFIG_DIR").filter(|name| {
            !name.is_empty()
                && Path::new(name)
                    .components()
                    .all(|part| matches!(part, Component::Normal(_)))
        });
        home.as_ref().map(|home| {
            home.join(config_name.unwrap_or_else(|| ".omp".into()))
                .join("agent")
        })
    });
    let json = |group, url_key, transport: Option<&'static str>| Format::Json {
        group,
        url_key,
        transport: transport.map(|kind| ("type", kind)),
    };
    let mcp_servers = |transport| json("mcpServers", "url", transport);
    let standard = mcp_servers(None);
    let http = mcp_servers(Some("http"));
    let remote = json("mcp", "url", Some("remote"));
    let vscode = json("servers", "url", Some("http"));
    let zcode = json("mcp.servers", "url", Some("http"));
    let antigravity = json("mcpServers", "serverUrl", None);
    let devin = Format::Json {
        group: "mcpServers",
        url_key: "url",
        transport: Some(("transport", "http")),
    };
    let config = |scope, file, format: Format| Target {
        scope,
        file: Some(file),
        group: Some(format.group()),
        snippet: format.snippet(url),
        hint: None,
        format: Some(format),
    };
    let project = |file: &str, format| config(Project, file.into(), format);
    let client = |agent, targets| Client { agent, targets };
    let file_client = |agent, user_file: Option<PathBuf>, project_file, format| {
        client(
            agent,
            user_file
                .into_iter()
                .map(|file| config(User, file, format))
                .chain(std::iter::once(project(project_file, format)))
                .collect(),
        )
    };
    let instruction = |scope, snippet, hint| Target {
        scope,
        snippet,
        hint: Some(hint),
        file: None,
        group: None,
        format: None,
    };
    let command =
        |scope, invocation| instruction(scope, format!("{invocation} {url}"), "mcpRunCommand");
    let application = env_path("APPIMAGE")
        .map(Ok)
        .unwrap_or_else(env::current_exe)
        .map_err(|error| format!("无法获取 MCP 桥接命令：{error}"))?;
    let bridge = json!({
        "mcpServers": {
            (NAME): { "command": application, "args": ["--mcp-connect", DEFAULT_HTTP_PORT.to_string()] }
        }
    });
    let workbuddy = |agent, root: Option<PathBuf>| {
        let mut targets: Vec<_> = root
            .into_iter()
            .map(|path| config(User, path.join("mcp.json"), http))
            .collect();
        targets.push(instruction(Manual, pretty(&bridge), "mcpWorkBuddyConfig"));
        client(agent, targets)
    };
    let wb_override = env_path("WORKBUDDY_CONFIG_DIR");
    let (wb_cn, wb_ai) = match wb_override {
        Some(path) if path.ends_with(".workbuddy-ai") => (from_home(".workbuddy"), Some(path)),
        other => (
            other.or_else(|| from_home(".workbuddy")),
            from_home(".workbuddy-ai"),
        ),
    };
    let qoder_settings = |prefix| {
        crate::sessions::qoder_data_home(home.as_deref(), prefix)
            .0
            .filter(|path| path.is_absolute())
            .map(|path| path.join("settings.json"))
    };
    let qoder = qoder_settings("QODER");
    let codebuddy = env_path("CODEBUDDY_CONFIG_DIR")
        .or_else(|| env_path("CODEBUDDY_HOME"))
        .or_else(|| from_home(".codebuddy"))
        .map(|root| {
            let legacy = env_path("CODEBUDDY_CONFIG_DIR")
                .or_else(|| home.clone())
                .map(|path| path.join(".codebuddy.json"));
            codebuddy_user_file(&root, legacy)
        });
    Ok(vec![
        file_client(
            "codex",
            agent_home("CODEX_HOME", ".codex").map(|path| path.join("config.toml")),
            ".codex/config.toml",
            Format::Toml,
        ),
        file_client(
            "claude",
            env_path("CLAUDE_CONFIG_DIR")
                .map(|path| path.join(".claude.json"))
                .or_else(|| from_home(".claude.json")),
            ".mcp.json",
            http,
        ),
        file_client(
            "gemini",
            env_path("GEMINI_CLI_HOME")
                .map(|path| path.join(".gemini/settings.json"))
                .or_else(|| from_home(".gemini/settings.json")),
            ".gemini/settings.json",
            json("mcpServers", "httpUrl", None),
        ),
        file_client(
            "antigravity",
            from_home(".gemini/config/mcp_config.json"),
            ".agents/mcp_config.json",
            antigravity,
        ),
        file_client(
            "grok",
            agent_home("GROK_HOME", ".grok").map(|path| path.join("config.toml")),
            ".grok/config.toml",
            Format::Toml,
        ),
        file_client(
            "pi",
            agent_home("PI_CODING_AGENT_DIR", ".pi/agent").map(|path| path.join("mcp.json")),
            ".pi/mcp.json",
            standard,
        ),
        file_client(
            "omp",
            omp_home.map(|path| path.join("mcp.json")),
            ".omp/mcp.json",
            http,
        ),
        file_client(
            "kimi",
            agent_home("KIMI_CODE_HOME", ".kimi-code").map(|path| path.join("mcp.json")),
            ".kimi-code/mcp.json",
            standard,
        ),
        file_client(
            "minimax_code",
            home.as_deref()
                .map(|home| crate::sessions::minimax_data_home(home).0)
                .filter(|path| path.is_absolute())
                .map(|path| path.join("mcp.json")),
            ".mcp.json",
            http,
        ),
        client(
            "opencode",
            vec![
                command(User, "opencode mcp add allsessions --global --url"),
                project("opencode.json", remote),
            ],
        ),
        file_client(
            "kilo",
            config_home
                .as_deref()
                .map(|path| path.join("kilo/kilo.json")),
            "kilo.json",
            remote,
        ),
        file_client(
            "zcode",
            from_home(".zcode/cli/config.json"),
            ".zcode/config.json",
            zcode,
        ),
        file_client(
            "cursor",
            from_home(".cursor/mcp.json"),
            ".cursor/mcp.json",
            standard,
        ),
        file_client(
            "devin",
            config_home
                .as_deref()
                .map(|path| path.join("devin/mcp_config.json")),
            ".devin/mcp_config.json",
            devin,
        ),
        file_client(
            "copilot",
            agent_home("COPILOT_HOME", ".copilot").map(|path| path.join("mcp-config.json")),
            ".mcp.json",
            http,
        ),
        client(
            "hermes",
            vec![command(User, "hermes mcp add allsessions --url")],
        ),
        client(
            "vscode_copilot",
            vec![
                instruction(User, url.to_string(), "mcpVsCodeUser"),
                project(".vscode/mcp.json", vscode),
            ],
        ),
        client(
            "deepseek",
            agent_home("DSH_HOME", ".dsh")
                .map(|home| {
                    let mut target = config(User, home.join("cordis.patch.yml"), Format::Cordis);
                    target.hint = Some("mcpDeepSeekPlugin");
                    target
                })
                .into_iter()
                .chain(std::iter::once(instruction(
                    Project,
                    cordis::snippet(url),
                    "mcpDeepSeekConfig",
                )))
                .collect(),
        ),
        client(
            "jetbrains_air",
            vec![instruction(
                Manual,
                pretty(&json!({ "mcpServers": { (NAME): { "url": url } } })),
                "mcpAirConfig",
            )],
        ),
        workbuddy("workbuddy", wb_cn),
        workbuddy("workbuddy_ai", wb_ai),
        file_client("codebuddy", codebuddy, ".mcp.json", http),
        file_client("qoder", qoder.clone(), ".mcp.json", http),
        file_client("qoder_cn", qoder_settings("QODERCN"), ".mcp.json", http),
        file_client(
            "qoder_ide",
            from_home(".qoder/mcp.json"),
            ".qoder/mcp.json",
            http,
        ),
        file_client("qoder_desktop", qoder, ".mcp.json", http),
        client(
            "claude_cowork",
            vec![instruction(Manual, String::new(), "mcpCoworkConfig")],
        ),
    ])
}

// 按 CodeBuddy 的读取顺序沿用已有配置，避免新文件遮蔽旧服务器。
fn codebuddy_user_file(root: &Path, legacy: Option<PathBuf>) -> PathBuf {
    let default = root.join(".mcp.json");
    [default.clone(), root.join("mcp.json")]
        .into_iter()
        .chain(legacy)
        .find(|path| !matches!(metadata(path), Ok(None)))
        .unwrap_or(default)
}

fn pretty(value: &Value) -> String {
    serde_json::to_string_pretty(value).expect("JSON 值可序列化")
}

pub(super) fn configure(body: &Value, url: &str) -> Result<Value, String> {
    let request = ConfigRequest::deserialize(body).map_err(|_| "无效的 Agent 或 MCP 配置范围")?;
    let client = catalog(url)?
        .into_iter()
        .find(|client| client.agent == request.agent)
        .ok_or("未知的 Agent")?;
    let target = client
        .targets
        .iter()
        .find(|target| target.scope == request.scope)
        .ok_or("该 Agent 不支持所选配置范围")?;
    let project = configuration_project(request.scope, request.project.as_deref())?;
    configure_target(
        target,
        project.as_deref(),
        client.agent,
        url,
        request.enabled,
    )
    .map(|result| json!(result))
}

pub(super) fn configure_batch(body: &Value, url: &str) -> Result<Value, String> {
    let request = BatchConfigRequest::deserialize(body).map_err(|_| "无效的 MCP 批量配置请求")?;
    let project = configuration_project(request.scope, request.project.as_deref())?;
    let results: Vec<_> = catalog(url)?
        .into_iter()
        .filter(|client| {
            request
                .agents
                .as_ref()
                .is_none_or(|agents| agents.iter().any(|name| name == client.agent))
        })
        .filter_map(|client| {
            let target = client.targets.iter().find(|target| {
                target.scope == request.scope && target.file.is_some() && target.format.is_some()
            })?;
            Some(
                match configure_target(
                    target,
                    project.as_deref(),
                    client.agent,
                    url,
                    request.enabled,
                ) {
                    Ok(result) => {
                        let mut value = json!(result);
                        value["agent"] = json!(client.agent);
                        value
                    }
                    Err(error) => json!({ "agent": client.agent, "error": error }),
                },
            )
        })
        .collect();
    Ok(json!({ "results": results }))
}

fn configuration_project(scope: Scope, project: Option<&Path>) -> Result<Option<PathBuf>, String> {
    match scope {
        Scope::User => Ok(None),
        Scope::Project => project_directory(project.ok_or("请选择 Agent 的配置目录")?).map(Some),
        Scope::Manual => Err("请在客户端管理 MCP 配置".into()),
    }
}

fn configure_target(
    target: &Target,
    project: Option<&Path>,
    agent: &str,
    url: &str,
    enabled: Option<bool>,
) -> Result<ConfigResult, String> {
    let (Some(file), Some(format)) = (&target.file, target.format) else {
        return Err("请在客户端管理 MCP 配置".into());
    };
    let mut path = match target.scope {
        Scope::User => file.clone(),
        Scope::Project => project.ok_or("请选择 Agent 的配置目录")?.join(file),
        Scope::Manual => return Err("请在客户端管理 MCP 配置".into()),
    };
    let override_vars: &[_] = match agent {
        "opencode" => &[
            "OPENCODE_CONFIG",
            "OPENCODE_CONFIG_CONTENT",
            "OPENCODE_DISABLE_PROJECT_CONFIG",
        ],
        "kilo" => &["KILO_CONFIG", "KILO_CONFIG_DIR", "KILO_CONFIG_CONTENT"],
        _ => &[],
    };
    if override_vars.iter().any(|name| {
        env::var_os(name).is_some_and(|value| !value.is_empty() && value != "false" && value != "0")
    }) {
        return Err("该 Agent 正在使用自定义配置，请在当前生效的文件中管理 MCP".into());
    }
    if matches!(agent, "opencode" | "kilo") && metadata(&path.with_extension("jsonc"))?.is_some() {
        return Err("已有 JSONC 配置，请在该文件中管理 MCP".into());
    }
    let mut format = format;
    let alternate = if agent == "codebuddy"
        && let Some(root) = project
        && metadata(&path)?.is_none()
        && metadata(&root.join("mcp.json"))?.is_some()
    {
        path = root.join("mcp.json");
        Some(AlternateConfig {
            file: "mcp.json".into(),
            snippet: format.snippet(url),
        })
    } else if agent == "zcode"
        && let Some(root) = project.or_else(|| path.ancestors().nth(3))
        && let Some(fallback) = zcode_fallback(&path, root, format.group())?
    {
        format = Format::Json {
            group: "mcpServers",
            url_key: "url",
            transport: Some(("type", "http")),
        };
        path = fallback;
        Some(AlternateConfig {
            file: if project.is_some() {
                ".agents/mcp.json".into()
            } else {
                path.clone()
            },
            snippet: format.snippet(url),
        })
    } else {
        None
    };
    let parent = path.parent().ok_or("无法确定配置目录")?;
    if let Some(info) = metadata(parent)?
        && !info.is_dir()
    {
        return Err("配置目录不是普通目录，请手动合并配置".into());
    }
    let (enabled, changed) = update_file(&path, format, url, enabled)?;
    Ok(ConfigResult {
        file: path,
        enabled,
        changed,
        alternate,
    })
}

fn metadata(path: &Path) -> Result<Option<fs::Metadata>, String> {
    match fs::symlink_metadata(path) {
        Ok(info) => Ok(Some(info)),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(format!("无法读取配置文件信息 {}：{error}", path.display())),
    }
}

fn zcode_has_servers(path: &Path, group: &str) -> Result<bool, String> {
    let Some(info) = metadata(path)? else {
        return Ok(false);
    };
    if !info.is_file() {
        return Err("ZCode 配置不是普通文件，请手动合并配置".into());
    }
    let input = fs::read_to_string(path)
        .map_err(|error| format!("无法读取配置 {}：{error}", path.display()))?;
    let config = parse_json(&input)?;
    let mut value = &config;
    for key in group.split('.') {
        let Some(next) = value.as_object().ok_or("现有 MCP 配置必须为对象")?.get(key)
        else {
            return Ok(false);
        };
        value = next;
    }
    Ok(!value
        .as_object()
        .ok_or("现有 MCP 服务器配置必须为对象")?
        .is_empty())
}

fn zcode_fallback(path: &Path, root: &Path, group: &str) -> Result<Option<PathBuf>, String> {
    let alternate = root.join(".agents/mcp.json");
    // 原生配置一旦出现服务器，就会遮蔽同作用域的整个兼容配置。
    if !zcode_has_servers(path, group)? && zcode_has_servers(&alternate, "mcpServers")? {
        return Ok(Some(alternate));
    }
    Ok(None)
}

fn update_file(
    path: &Path,
    format: Format,
    url: &str,
    enabled: Option<bool>,
) -> Result<(bool, bool), String> {
    let info = metadata(path)?;
    if info
        .as_ref()
        .is_some_and(|info| !info.is_file() || info.permissions().readonly())
    {
        return Err("配置文件是符号链接、特殊文件或只读文件，请手动合并配置".into());
    }
    let read = || {
        fs::read_to_string(path)
            .map_err(|error| format!("无法读取配置 {}：{error}", path.display()))
    };
    let original = info.as_ref().map(|_| read()).transpose()?;
    let (enabled, updated) = match format {
        Format::Toml => update_toml(original.as_deref().unwrap_or_default(), url, enabled)?,
        Format::Cordis => cordis::update(original.as_deref().unwrap_or_default(), url, enabled)?,
        Format::Json { group, .. } => update_json(
            original.as_deref().unwrap_or_default(),
            group,
            &format.entry(url),
            enabled,
        )?,
    };
    let Some(updated) = updated else {
        return Ok((enabled, false));
    };

    let parent = path.parent().ok_or("无法确定配置目录")?;
    let write = || -> Result<(), String> {
        fs::create_dir_all(parent).map_err(|error| error.to_string())?;
        let mut staged =
            tempfile::NamedTempFile::new_in(parent).map_err(|error| error.to_string())?;
        if let Some(info) = &info {
            staged
                .as_file()
                .set_permissions(info.permissions())
                .map_err(|error| error.to_string())?;
        }
        staged
            .write_all(updated.as_bytes())
            .map_err(|error| error.to_string())?;
        staged
            .as_file()
            .sync_all()
            .map_err(|error| error.to_string())?;
        if let Some(original) = original {
            if !metadata(path)?.is_some_and(|info| info.is_file() && !info.permissions().readonly())
                || read()? != original
            {
                return Err("配置文件刚被其他程序更改，请重试".into());
            }
            staged.persist(path)
        } else {
            staged.persist_noclobber(path)
        }
        .map_err(|error| error.error.to_string())?;
        Ok(())
    };
    write().map_err(|error| format!("无法写入配置 {}：{error}", path.display()))?;
    Ok((enabled, true))
}

fn parse_json(input: &str) -> Result<Value, String> {
    if input.trim().is_empty() {
        Ok(json!({}))
    } else {
        serde_json::from_str(input)
            .map_err(|_| "现有配置无法按 JSON 读取，请复制配置并手动合并".into())
    }
}

fn update_json(
    input: &str,
    group: &str,
    entry: &Value,
    enabled: Option<bool>,
) -> Result<(bool, Option<String>), String> {
    let mut config = parse_json(input)?;
    let mut servers = config.as_object_mut().ok_or("配置顶层必须为对象")?;
    for key in group.split('.') {
        servers = servers
            .entry(key)
            .or_insert_with(|| json!({}))
            .as_object_mut()
            .ok_or("现有 MCP 服务器配置必须为对象")?;
    }
    let existing = servers.get(NAME).map(|existing| {
        entry.as_object().is_some_and(|expected| {
            expected.iter().all(|(key, value)| {
                let current = existing
                    .get(key)
                    .or_else(|| (key == "serverUrl").then(|| existing.get("url")).flatten());
                current == Some(value)
            })
        }) && existing.get("command").is_none()
            && existing["enabled"] != false
            && existing["disabled"] != true
            && !matches!(existing["type"].as_str(), Some("sse" | "stdio"))
            && !matches!(existing["transport"].as_str(), Some("sse" | "stdio"))
    });
    let (enabled, changed) = config_change(existing, enabled)?;
    if !changed {
        return Ok((enabled, None));
    }
    if enabled {
        servers.insert(NAME.into(), entry.clone());
    } else {
        servers.remove(NAME);
    }
    Ok((enabled, Some(pretty(&config) + "\n")))
}

fn update_toml(
    input: &str,
    url: &str,
    enabled: Option<bool>,
) -> Result<(bool, Option<String>), String> {
    use toml_edit::{DocumentMut, Item, Table, value};
    let mut document: DocumentMut = input
        .parse()
        .map_err(|_| "现有 Codex 配置无法按 TOML 读取，请手动合并")?;
    let root = document.as_table_mut();
    let servers = root
        .entry(Format::Toml.group())
        .or_insert_with(|| Item::Table(Table::new()))
        .as_table_like_mut()
        .ok_or("现有 Codex MCP 服务器配置必须为表")?;
    let existing = servers.get(NAME).map(|existing| {
        existing.get("url").and_then(Item::as_str) == Some(url)
            && existing.get("command").is_none()
            && existing.get("enabled").and_then(Item::as_bool) != Some(false)
    });
    let (enabled, changed) = config_change(existing, enabled)?;
    if !changed {
        return Ok((enabled, None));
    }
    if enabled {
        let mut entry = Table::new();
        entry.insert("url", value(url));
        servers.insert(NAME, Item::Table(entry));
    } else {
        servers.remove(NAME);
    }
    Ok((enabled, Some(document.to_string())))
}

fn config_change(existing: Option<bool>, enabled: Option<bool>) -> Result<(bool, bool), String> {
    if existing == Some(false) {
        return Err("配置中已有不同的 allsessions 服务器，请检查原有条目".into());
    }
    let current = existing.is_some();
    let enabled = enabled.unwrap_or(current);
    Ok((enabled, enabled != current))
}

#[cfg(test)]
mod tests {
    use super::*;

    const URL: &str = "http://127.0.0.1:41738/mcp";

    fn install(request: &Value, url: &str) -> Result<Value, String> {
        let mut request = request.clone();
        request["enabled"] = json!(true);
        configure(&request, url)
    }

    #[test]
    fn 新增用户级配置可读取勾选和取消且保留其他字段() {
        let scratch = tempfile::tempdir().unwrap();
        let clients = catalog(URL).unwrap();
        let samples = [
            ("claude", "mcpServers", "type", "http"),
            ("codebuddy", "mcpServers", "type", "http"),
            ("qoder", "mcpServers", "type", "http"),
            ("qoder_cn", "mcpServers", "type", "http"),
            ("qoder_ide", "mcpServers", "type", "http"),
            ("qoder_desktop", "mcpServers", "type", "http"),
            ("workbuddy", "mcpServers", "type", "http"),
            ("workbuddy_ai", "mcpServers", "type", "http"),
            ("grok", "mcp_servers", "", ""),
            ("omp", "mcpServers", "type", "http"),
            ("kilo", "mcp", "type", "remote"),
            ("devin", "mcpServers", "transport", "http"),
            ("copilot", "mcpServers", "type", "http"),
        ];
        for (agent, group, transport_key, transport) in samples {
            let client = clients.iter().find(|client| client.agent == agent).unwrap();
            let target = client
                .targets
                .iter()
                .find(|target| target.scope == Scope::User)
                .unwrap();
            assert!(target.file.as_ref().is_some_and(|file| file.is_absolute()));
            let file = scratch.path().join(agent);
            let target = Target {
                scope: Scope::User,
                file: Some(file.clone()),
                group: target.group,
                snippet: target.snippet.clone(),
                hint: None,
                format: target.format,
            };
            let toml = matches!(target.format, Some(Format::Toml));
            let original = if toml {
                "fixture = true\n[mcp_servers.other]\ncommand = \"fixture\"\n".to_string()
            } else {
                json!({"fixture": true, (group): {"other": {"command": "fixture"}}}).to_string()
            };
            let parse = |text: &str| -> Value {
                if toml {
                    serde_json::to_value(::toml::from_str::<::toml::Value>(text).unwrap()).unwrap()
                } else {
                    serde_json::from_str(text).unwrap()
                }
            };
            fs::write(&file, &original).unwrap();
            assert!(
                !configure_target(&target, None, agent, URL, None)
                    .unwrap()
                    .enabled
            );
            assert_eq!(fs::read_to_string(&file).unwrap(), original);
            assert!(
                configure_target(&target, None, agent, URL, Some(true))
                    .unwrap()
                    .changed
            );
            assert!(
                configure_target(&target, None, agent, URL, None)
                    .unwrap()
                    .enabled
            );
            let actual = parse(&fs::read_to_string(&file).unwrap());
            assert_eq!(actual[group][NAME]["url"], URL);
            if !toml {
                assert_eq!(actual[group][NAME][transport_key], transport);
            }
            assert!(
                configure_target(&target, None, agent, URL, Some(false))
                    .unwrap()
                    .changed
            );
            assert_eq!(parse(&fs::read_to_string(&file).unwrap()), parse(&original));
        }
    }

    #[test]
    fn qoder配置目录名与会话根和用户配置保持一致() {
        const CHILD: &str = "ALLSESSIONS_QODER_TEST_HOME";
        if let Some(base) = env::var_os(CHILD) {
            let base = PathBuf::from(base);
            let mut config = crate::sessions::codex_roots_config(&[]);
            config.qoder = None;
            config.qoder_cn = None;
            let (roots, origins) = crate::sessions::root_lists(&config);
            let clients = catalog(URL).unwrap();
            let expected = if env::var_os("QODER_CONFIG_DIR").is_some() {
                [base.join("explicit"), base.join(".qoder-cn")]
            } else {
                [base.join(".custom-global"), base.join("自定义目录")]
            };
            for (kind, paths, root) in [
                ("qoder", roots.qoder, &expected[0]),
                ("qoder_cn", roots.qoder_cn, &expected[1]),
            ] {
                assert_eq!(paths, std::slice::from_ref(root));
                assert_eq!(origins[kind]["origin"], "env");
                let client = clients.iter().find(|c| c.agent == kind).unwrap();
                let target = client
                    .targets
                    .iter()
                    .find(|target| target.scope == Scope::User)
                    .unwrap();
                assert_eq!(target.file, Some(root.join("settings.json")));
            }
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        for explicit in [false, true] {
            let mut cmd = std::process::Command::new(env::current_exe().unwrap());
            cmd.arg("--exact")
                .arg("mcp_prototype::desktop::clients::tests::qoder配置目录名与会话根和用户配置保持一致")
                .env(CHILD, dir.path());
            for prefix in ["QODER", "QODERCN"] {
                cmd.env_remove(format!("{prefix}_SESSIONS_DIR"))
                    .env_remove(format!("{prefix}_CONFIG_DIR"))
                    .env(format!("{prefix}_CLI_HOME"), dir.path());
            }
            cmd.env("QODER_CONFIG_DIR_NAME", ".custom-global").env(
                "QODERCN_CONFIG_DIR_NAME",
                if explicit {
                    "../escape"
                } else {
                    "自定义目录"
                },
            );
            if explicit {
                cmd.env("QODER_CONFIG_DIR", dir.path().join("explicit"));
            }
            let output = cmd.output().unwrap();
            let stdout = String::from_utf8_lossy(&output.stdout);
            assert!(
                output.status.success() && stdout.contains("1 passed"),
                "{stdout}"
            );
        }
    }

    #[test]
    fn qoder项目与命令行共享一次写入且独立于编辑器() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let clients = catalog(URL).unwrap();
        let user_path = |agent: &str| {
            clients
                .iter()
                .find(|c| c.agent == agent)
                .unwrap()
                .targets
                .iter()
                .find(|t| t.scope == Scope::User)
                .unwrap()
                .file
                .as_deref()
                .unwrap()
        };
        assert_eq!(user_path("qoder"), user_path("qoder_desktop"));
        assert!(user_path("qoder_ide").ends_with(".qoder/mcp.json"));
        for agent in ["workbuddy", "workbuddy_ai"] {
            assert!(user_path(agent).ends_with("mcp.json"));
            assert!(
                configure(
                    &json!({"scope":"project","agent":agent,"project":root,"enabled":true}),
                    URL
                )
                .is_err()
            );
        }
        for enabled in [true, false] {
            let result = configure_batch(
                &json!({"scope":"project","project":root,"enabled":enabled,
                "agents":["qoder","qoder_cn","qoder_desktop","qoder_ide","codebuddy"]}),
                URL,
            )
            .unwrap();
            let rows = result["results"].as_array().unwrap();
            assert_eq!(rows.len(), 5);
            assert!(rows.iter().all(|row| row["enabled"] == enabled));
            assert_eq!(rows.iter().filter(|row| row["changed"] == true).count(), 2);
            for path in [".mcp.json", ".qoder/mcp.json"] {
                let config: Value =
                    serde_json::from_str(&fs::read_to_string(root.join(path)).unwrap()).unwrap();
                assert_eq!(config["mcpServers"].get(NAME).is_some(), enabled);
            }
        }
    }

    #[test]
    fn codebuddy沿用已有文件且不遮蔽原有服务器() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let legacy = root.join(".codebuddy.json");
        let existing = root.join("mcp.json");
        let preferred = root.join(".mcp.json");
        let user = || codebuddy_user_file(root, Some(legacy.clone()));
        assert_eq!(user(), preferred);
        fs::write(&legacy, "{}").unwrap();
        assert_eq!(user(), legacy);
        let original = json!({"mcpServers":{"other":{"command":"fixture"}}});
        fs::write(&existing, original.to_string()).unwrap();
        assert_eq!(user(), existing);
        for enabled in [true, false] {
            let result = configure(
                &json!({"scope":"project","project":root,"agent":"codebuddy","enabled":enabled}),
                URL,
            )
            .unwrap();
            assert_eq!(result["alternate"]["file"], "mcp.json");
            assert_eq!(result["enabled"], enabled);
            assert!(!preferred.exists());
        }
        assert_eq!(
            serde_json::from_str::<Value>(&fs::read_to_string(existing).unwrap()).unwrap(),
            original
        );
        fs::write(&preferred, "{}").unwrap();
        assert_eq!(user(), preferred);
    }

    #[test]
    fn 空_json_配置可以安装且无效配置保持原样() {
        let root = tempfile::tempdir().unwrap();
        let target = root.path().join(".mcp.json");
        let request = json!({"agent":"claude","scope":"project","project":root.path()});
        for original in ["", " \t\r\n"] {
            fs::write(&target, original).unwrap();
            assert_eq!(install(&request, URL).unwrap()["changed"], true);
            let config: Value =
                serde_json::from_str(&fs::read_to_string(&target).unwrap()).unwrap();
            assert_eq!(config["mcpServers"][NAME]["url"], URL);
            assert_eq!(install(&request, URL).unwrap()["changed"], false);
        }
        for original in ["{", "null", "[]"] {
            fs::write(&target, original).unwrap();
            assert!(install(&request, URL).is_err());
            assert_eq!(fs::read_to_string(&target).unwrap(), original);
        }
    }

    #[test]
    fn 项目配置合并保留原有条目并拒绝覆盖同名服务器() {
        let root = tempfile::tempdir().unwrap();
        let target = root.path().join(".mcp.json");
        fs::write(
            &target,
            r#"{"feature":true,"mcpServers":{"other":{"command":"example"}}}"#,
        )
        .unwrap();
        let request = |agent| json!({ "agent": agent, "scope": "project", "project": root.path() });
        assert_eq!(
            install(&request("minimax_code"), URL).unwrap()["changed"],
            true
        );
        let written = fs::read_to_string(&target).unwrap();
        let config: Value = serde_json::from_str(&written).unwrap();
        assert_eq!(config["feature"], true);
        assert_eq!(config["mcpServers"]["other"]["command"], "example");
        assert_eq!(
            config["mcpServers"]["allsessions"],
            json!({"type":"http","url":URL})
        );
        assert_eq!(install(&request("claude"), URL).unwrap()["changed"], false);
        assert!(install(&request("claude"), "http://127.0.0.1:9876/mcp").is_err());
        assert_eq!(fs::read_to_string(&target).unwrap(), written);

        let mut request = request("claude");
        let status = configure(&request, URL).unwrap();
        assert_eq!(status["enabled"], true);
        assert_eq!(status["changed"], false);
        assert_eq!(fs::read_to_string(&target).unwrap(), written);
        request["enabled"] = json!(false);
        assert!(configure(&request, "http://127.0.0.1:9876/mcp").is_err());
        assert_eq!(fs::read_to_string(&target).unwrap(), written);
        let removed = configure(&request, URL).unwrap();
        assert_eq!(removed["enabled"], false);
        assert_eq!(removed["changed"], true);
        let config: Value = serde_json::from_str(&fs::read_to_string(&target).unwrap()).unwrap();
        assert_eq!(
            config,
            json!({"feature":true,"mcpServers":{"other":{"command":"example"}}})
        );
        assert_eq!(configure(&request, URL).unwrap()["changed"], false);
    }

    #[test]
    fn 已有带注释的项目配置可留给用户手动合并() {
        let root = tempfile::tempdir().unwrap();
        let target = root.path().join("opencode.jsonc");
        let original = "{ /* 注释 */ }";
        fs::write(&target, original).unwrap();
        let request = json!({ "agent": "opencode", "scope": "project", "project": root.path() });
        assert!(install(&request, URL).is_err());
        assert_eq!(fs::read_to_string(&target).unwrap(), original);
        assert!(!root.path().join("opencode.json").exists());
    }

    #[test]
    fn 用户级无需项目目录且与项目级独立写入() {
        let root = tempfile::tempdir().unwrap();
        let user_file = root.path().join("user").join("config.toml");
        let project = fs::canonicalize(root.path()).unwrap();
        let project_file = project.join(".codex/config.toml");
        let user_target = Target {
            scope: Scope::User,
            file: Some(user_file.clone()),
            group: Some(Format::Toml.group()),
            snippet: String::new(),
            hint: None,
            format: Some(Format::Toml),
        };
        let config = configure_target(&user_target, None, "codex", URL, Some(true)).unwrap();
        assert_eq!(config.file, user_file);
        assert!(!project_file.exists());

        let project_url = "http://127.0.0.1:9876/mcp";
        let request = json!({ "agent": "codex", "scope": "project", "project": project });
        assert_eq!(
            install(&request, project_url).unwrap()["file"],
            json!(project_file)
        );
        assert!(fs::read_to_string(&user_file).unwrap().contains(URL));
        assert!(
            fs::read_to_string(&project_file)
                .unwrap()
                .contains(project_url)
        );
        let removed = configure_target(&user_target, None, "codex", URL, Some(false)).unwrap();
        assert!(removed.changed);
        assert!(!fs::read_to_string(user_file).unwrap().contains(URL));
        assert!(
            fs::read_to_string(project_file)
                .unwrap()
                .contains(project_url)
        );
    }

    #[test]
    fn 项目级拒绝无效目录和不受支持的范围() {
        let root = tempfile::tempdir().unwrap();
        for project in [
            Value::Null,
            json!("relative"),
            json!(root.path().join("missing")),
        ] {
            let request = json!({ "agent": "codex", "scope": "project", "project": project });
            assert!(install(&request, URL).is_err());
        }
        let unsupported =
            json!({ "agent": "minimax_code", "scope": "manual", "project": root.path() });
        assert!(install(&unsupported, URL).is_err());
        assert_eq!(root.path().read_dir().unwrap().count(), 0);
    }

    #[test]
    fn 合并_codex_配置保留注释并兼容内联表() {
        for original in [
            "# 配置说明\nmodel = \"example\"\n\n[mcp_servers.other]\ncommand = \"example\"\n",
            "# 配置说明\nmodel = \"example\"\nmcp_servers = { other = { command = \"example\" } }\n",
            "# 配置说明\nmodel = \"example\"\nmcp_servers.other.command = \"example\"\n",
        ] {
            let (enabled, updated) = update_toml(original, URL, Some(true)).unwrap();
            assert!(enabled);
            let updated = updated.unwrap();
            assert!(updated.contains("# 配置说明"));
            let config: toml::Value = toml::from_str(&updated).unwrap();
            assert_eq!(config["model"].as_str(), Some("example"));
            assert_eq!(
                config["mcp_servers"]["other"]["command"].as_str(),
                Some("example")
            );
            assert_eq!(config["mcp_servers"][NAME]["url"].as_str(), Some(URL));
            assert_eq!(update_toml(&updated, URL, None).unwrap(), (true, None));
            assert_eq!(
                update_toml(&updated, URL, Some(true)).unwrap(),
                (true, None)
            );
            assert!(update_toml(&updated, "http://127.0.0.1:9876/mcp", Some(false)).is_err());
            let (enabled, removed) = update_toml(&updated, URL, Some(false)).unwrap();
            assert!(!enabled);
            let removed = removed.unwrap();
            assert!(removed.contains("# 配置说明"));
            assert_eq!(
                toml::from_str::<toml::Value>(&removed).unwrap(),
                toml::from_str::<toml::Value>(original).unwrap()
            );
        }
    }

    #[test]
    fn 读取或取消未配置的项目不会创建文件() {
        let root = tempfile::tempdir().unwrap();
        let mut request = json!({"agent":"codex","scope":"project","project":root.path()});
        let status = configure(&request, URL).unwrap();
        assert_eq!(status["enabled"], false);
        assert_eq!(status["changed"], false);
        request["enabled"] = json!(false);
        let status = configure(&request, URL).unwrap();
        assert_eq!(status["enabled"], false);
        assert_eq!(status["changed"], false);
        assert_eq!(root.path().read_dir().unwrap().count(), 0);
    }

    #[test]
    fn 项目共享配置的勾选与取消只影响所选目录() {
        let first = tempfile::tempdir().unwrap();
        let second = tempfile::tempdir().unwrap();
        let request =
            |agent, project: &Path| json!({"agent":agent,"scope":"project","project":project});
        let claude_first = request("claude", first.path());
        let copilot_first = request("copilot", first.path());
        let claude_second = request("claude", second.path());

        install(&claude_first, URL).unwrap();
        assert_eq!(configure(&copilot_first, URL).unwrap()["enabled"], true);
        assert_eq!(configure(&claude_second, URL).unwrap()["enabled"], false);
        install(&claude_second, URL).unwrap();

        let mut remove = copilot_first;
        remove["enabled"] = json!(false);
        assert_eq!(configure(&remove, URL).unwrap()["changed"], true);
        assert_eq!(configure(&claude_first, URL).unwrap()["enabled"], false);
        assert_eq!(configure(&claude_second, URL).unwrap()["enabled"], true);
    }

    #[test]
    fn zcode_项目使用原生配置且保留同范围兼容配置中的服务器() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let request = |agent, enabled| {
            json!({
                "agent":agent, "scope":"project", "project":root, "enabled":enabled,
            })
        };
        configure(&request("claude", Some(true)), URL).unwrap();
        let shared = fs::read_to_string(root.join(".mcp.json")).unwrap();
        assert_eq!(
            configure(&request("zcode", None), URL).unwrap()["enabled"],
            false
        );

        let native = root.join(".zcode/config.json");
        fs::create_dir_all(native.parent().unwrap()).unwrap();
        fs::write(&native, r#"{"mcp":{"setting":true},"theme":"dark"}"#).unwrap();
        configure(&request("zcode", Some(true)), URL).unwrap();
        let config: Value = serde_json::from_str(&fs::read_to_string(&native).unwrap()).unwrap();
        assert_eq!(
            config["mcp"]["servers"][NAME],
            json!({"type":"http","url":URL})
        );
        assert_eq!(config["mcp"]["setting"], true);
        assert_eq!(config["theme"], "dark");
        configure(&request("zcode", Some(false)), URL).unwrap();

        let alternate = root.join(".agents/mcp.json");
        fs::create_dir_all(alternate.parent().unwrap()).unwrap();
        fs::write(
            &alternate,
            r#"{"mcpServers":{"other":{"command":"fixture"}}}"#,
        )
        .unwrap();
        let native_before = fs::read_to_string(&native).unwrap();
        let installed = configure(&request("zcode", Some(true)), URL).unwrap();
        assert_eq!(installed["alternate"]["file"], ".agents/mcp.json");
        assert_eq!(installed["file"], json!(alternate));
        assert_eq!(
            configure(&request("zcode", None), URL).unwrap()["enabled"],
            true
        );
        configure(&request("zcode", Some(false)), URL).unwrap();
        let config: Value = serde_json::from_str(&fs::read_to_string(&alternate).unwrap()).unwrap();
        assert_eq!(config["mcpServers"], json!({"other":{"command":"fixture"}}));
        assert_eq!(fs::read_to_string(&native).unwrap(), native_before);
        assert_eq!(fs::read_to_string(root.join(".mcp.json")).unwrap(), shared);
    }

    #[test]
    fn antigravity_项目和用户配置支持两种地址字段() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let clients = catalog(URL).unwrap();
        let client = clients
            .iter()
            .find(|client| client.agent == "antigravity")
            .unwrap();
        let user = client
            .targets
            .iter()
            .find(|target| target.scope == Scope::User)
            .unwrap();
        assert!(
            user.file
                .as_ref()
                .unwrap()
                .ends_with(".gemini/config/mcp_config.json")
        );

        let request = json!({"agent":"antigravity","scope":"project","project":root});
        install(&request, URL).unwrap();
        let project = root.join(".agents/mcp_config.json");
        let config = fs::read_to_string(&project).unwrap();
        let mut config: Value = serde_json::from_str(&config).unwrap();
        assert_eq!(config["mcpServers"][NAME]["serverUrl"], URL);
        config["mcpServers"][NAME] = json!({"url":URL});
        fs::write(&project, config.to_string()).unwrap();
        assert_eq!(configure(&request, URL).unwrap()["enabled"], true);
        let mut remove = request;
        remove["enabled"] = json!(false);
        assert_eq!(configure(&remove, URL).unwrap()["changed"], true);
    }

    #[test]
    fn deepseek_合并用户配置时保留其他插件和注释() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cordis.patch.yml");
        let original = "# 用户配置\n- insert:\n    - id: other\n      name: 'other-plugin'\n      config:\n        cwd: !!js process.cwd()\n";
        fs::write(&path, original).unwrap();
        assert_eq!(
            update_file(&path, Format::Cordis, URL, None).unwrap(),
            (false, false)
        );
        assert_eq!(
            update_file(&path, Format::Cordis, URL, Some(true)).unwrap(),
            (true, true)
        );
        let configured = fs::read_to_string(&path).unwrap();
        assert!(configured.starts_with(original));
        assert_eq!(
            update_file(&path, Format::Cordis, URL, None).unwrap(),
            (true, false)
        );
        assert_eq!(
            update_file(&path, Format::Cordis, URL, Some(true)).unwrap(),
            (true, false)
        );
        assert!(update_file(&path, Format::Cordis, "http://127.0.0.1:9/mcp", Some(true)).is_err());
        assert_eq!(
            update_file(&path, Format::Cordis, URL, Some(false)).unwrap(),
            (false, true)
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), original);

        let single = dir.path().join("single.yml");
        for enabled in [true, false, true, false] {
            assert_eq!(
                update_file(&single, Format::Cordis, URL, Some(enabled)).unwrap(),
                (enabled, true)
            );
            assert_eq!(
                update_file(&single, Format::Cordis, URL, None).unwrap(),
                (enabled, false)
            );
        }
    }

    #[test]
    fn 批量操作仅修改指定范围并继续处理其他配置() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("project");
        fs::create_dir(&project).unwrap();
        let outside = root.path().join(".mcp.json");
        fs::write(&outside, "{}").unwrap();
        let config = project.join(".mcp.json");
        let original = json!({"mcpServers": {"other": {"command": "fixture"}}});
        fs::write(&config, original.to_string()).unwrap();
        let conflict = project.join("kilo.json");
        let conflict_text =
            r#"{"mcp":{"allsessions":{"type":"remote","url":"https://example.invalid/mcp"}}}"#;
        fs::write(&conflict, conflict_text).unwrap();
        let run = |enabled| {
            let response = configure_batch(
                &json!({"scope":"project","project":project,"enabled":enabled}),
                URL,
            )
            .unwrap();
            response["results"].as_array().unwrap().clone()
        };
        let statuses = run(None);
        assert!(statuses.iter().all(|row| row["changed"] != true));
        assert_eq!(
            statuses
                .iter()
                .find(|row| row["agent"] == "claude")
                .unwrap()["enabled"],
            false
        );
        assert_eq!(project.read_dir().unwrap().count(), 2);
        for enabled in [true, false] {
            let results = run(Some(enabled));
            let result = |agent: &str| results.iter().find(|row| row["agent"] == agent).unwrap();
            assert!(result("kilo")["error"].is_string());
            assert_eq!(result("claude")["changed"], true);
            assert_eq!(result("minimax_code")["changed"], false);
            assert_eq!(result("minimax_code")["enabled"], enabled);
            assert_eq!(result("vscode_copilot")["changed"], true);
            assert!(results.iter().all(|row| row["agent"] != "deepseek"));
            assert_eq!(fs::read_to_string(&conflict).unwrap(), conflict_text);
            assert_eq!(fs::read_to_string(&outside).unwrap(), "{}");
            let actual: Value =
                serde_json::from_str(&fs::read_to_string(&config).unwrap()).unwrap();
            assert_eq!(actual["mcpServers"].get(NAME).is_some(), enabled);
            assert_eq!(
                actual["mcpServers"]["other"],
                original["mcpServers"]["other"]
            );
            assert!(run(Some(enabled)).iter().all(|row| row["changed"] != true));
            assert_eq!(
                run(None)
                    .iter()
                    .find(|row| row["agent"] == "claude")
                    .unwrap()["enabled"],
                enabled
            );
        }
    }

    #[test]
    fn 批量操作遵循界面提交的_agent_清单() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("project");
        fs::create_dir(&project).unwrap();
        let config = project.join(".mcp.json");
        fs::write(&config, json!({"mcpServers": {}}).to_string()).unwrap();
        let response = configure_batch(
            &json!({
                "scope": "project",
                "project": project,
                "enabled": true,
                "agents": ["claude", "未知的-agent"],
            }),
            URL,
        )
        .unwrap();
        let results = response["results"].as_array().unwrap().clone();
        // 清单外的客户端不参与批量：结果只有清单内且存在项目目标的 claude，
        // 未知的名称直接忽略，也不得写入其他客户端的配置文件。
        assert_eq!(results.len(), 1);
        assert_eq!(results[0]["agent"], "claude");
        assert_eq!(results[0]["changed"], true);
        assert_eq!(
            project.read_dir().unwrap().count(),
            1,
            "只为清单内的 Agent 落盘配置文件"
        );
    }

    #[test]
    fn 检测标注综合配置文件存在与来源数据() {
        let scratch = tempfile::tempdir().unwrap();
        let existing = scratch.path().join("codex-config.toml");
        fs::write(&existing, b"").unwrap();
        let mut clients = json!([
            {
                "agent": "codex",
                "targets": [
                    {"scope": "user", "file": existing.to_string_lossy()},
                ],
            },
            {
                "agent": "claude",
                "targets": [
                    {"scope": "user", "file": scratch.path().join("missing.json").to_string_lossy()},
                ],
            },
            {"agent": "hermes", "targets": [{"scope": "manual", "file": null}]},
        ]);
        annotate_detection(&mut clients, &BTreeSet::new());
        assert_eq!(clients[0]["detected"], json!(true));
        assert_eq!(clients[1]["detected"], json!(false));
        assert_eq!(clients[2]["detected"], json!(false));

        let mut detected = BTreeSet::new();
        detected.insert("hermes".to_string());
        annotate_detection(&mut clients, &detected);
        assert_eq!(clients[0]["detected"], json!(true));
        assert_eq!(clients[1]["detected"], json!(false));
        assert_eq!(clients[2]["detected"], json!(true));
    }

    #[test]
    fn 目录清单整体标注检测字段且非数组输入保持不变() {
        let rows = catalog_with_detection(URL, &BTreeSet::new()).unwrap();
        let rows = rows.as_array().expect("目录清单应为数组");
        assert!(rows.len() >= 21);
        assert!(rows.iter().all(|row| row.get("detected").is_some()));

        let mut scalar = json!(3);
        annotate_detection(&mut scalar, &BTreeSet::new());
        assert_eq!(scalar, json!(3));
    }
}
