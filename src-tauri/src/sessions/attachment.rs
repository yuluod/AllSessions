//! 按需读取会话内嵌图片：详情只带定位信息，这里校验后单独返回 data URL。
use std::fs::{self, File, Metadata};
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::time::SystemTime;

use serde_json::{Value, json};

use super::{DetailLocator, StoredSession, json_fingerprint};

/// 单张图片解码后的字节上限；超过时不传输，避免详情通道被大图拖垮。
pub(crate) const MAX_IMAGE_BYTES: usize = 8 * 1024 * 1024;
pub(super) const MAX_IMAGE_ATTACHMENTS: usize = 8;
pub(super) const INVALID_LOCATOR: &str = "图片定位信息无效";
pub(super) const STALE_LOCATOR: &str = "会话内容已变化，请刷新后重试";
/// 定位路径只允许字符串键与数组下标，长度封顶防止构造异常请求。
const MAX_LOCATOR_DEPTH: usize = 8;
const MAX_KEY_CHARS: usize = 64;
const MAX_ARRAY_INDEX: u64 = 100_000;

#[derive(PartialEq, Eq)]
pub(super) struct FileVersion {
    len: u64,
    modified: SystemTime,
    #[cfg(unix)]
    identity: (u64, u64, i64, i64),
    #[cfg(not(unix))]
    created: Option<SystemTime>,
}

impl FileVersion {
    pub(super) fn read(path: &Path) -> Result<Self, String> {
        Self::from_metadata(&fs::metadata(path).map_err(super::error_text)?)
    }

    pub(super) fn from_metadata(metadata: &Metadata) -> Result<Self, String> {
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;

        if !metadata.is_file() {
            return Err(STALE_LOCATOR.into());
        }
        Ok(Self {
            len: metadata.len(),
            modified: metadata.modified().map_err(super::error_text)?,
            #[cfg(unix)]
            identity: (
                metadata.dev(),
                metadata.ino(),
                metadata.ctime(),
                metadata.ctime_nsec(),
            ),
            #[cfg(not(unix))]
            created: metadata.created().ok(),
        })
    }
}

enum Segment {
    Key(String),
    Index(usize),
}

pub(crate) fn read_image(record: &StoredSession, locator: &Value) -> Result<Value, String> {
    read_image_with_limit(record, locator, MAX_IMAGE_BYTES)
}

pub(crate) fn read_image_with_limit(
    record: &StoredSession,
    locator: &Value,
    limit: usize,
) -> Result<Value, String> {
    if record
        .detail_locator
        .as_ref()
        .is_some_and(|locator| !matches!(locator, DetailLocator::Codex(_)))
    {
        return Err("当前来源暂不支持图片预览".into());
    }
    if record.source.format == super::SourceFormat::Claude
        && record
            .path
            .extension()
            .is_some_and(|extension| extension == "json")
    {
        return super::claude_legacy::read_attachment(&record.path, locator, limit);
    }
    if !matches!(
        record.path.extension().and_then(|value| value.to_str()),
        Some("jsonl" | "zst")
    ) {
        return Err("当前来源暂不支持图片预览".into());
    }
    let line_number = line_number(locator)?;

    let line = if let Some(DetailLocator::Codex(history)) = &record.detail_locator {
        let index = usize::try_from(line_number - 1).map_err(super::error_text)?;
        history
            .lines()?
            .nth(index)
            .ok_or_else(|| "图片所在的历史记录已变化，请刷新后重试".to_string())?
            .map_err(super::error_text)?
    } else {
        read_line(&record.path, line_number)?
    };
    let record_value: Value =
        serde_json::from_str(&line).map_err(|error| format!("会话记录解析失败：{error}"))?;
    let block = located_block(&record_value, locator)?;
    if record.source.format == super::SourceFormat::Codex && block["type"] == "local_image" {
        if !matches!(
            (
                record_value["type"].as_str(),
                record_value["payload"]["type"].as_str()
            ),
            (Some("event_msg"), Some("item_completed"))
        ) || record_value["payload"]["item"]["type"] != "UserMessage"
            || !locator["path"].as_array().is_some_and(|path| {
                path.len() == 4 && path[..3] == [json!("payload"), json!("item"), json!("content")]
            })
        {
            return Err(INVALID_LOCATOR.into());
        }
        let history = match &record.detail_locator {
            Some(DetailLocator::Codex(history)) => Some(history),
            _ => None,
        };
        if !super::parse::codex_line_is_active(
            &record.path,
            history,
            usize::try_from(line_number - 1).map_err(super::error_text)?,
        )? {
            return Err(STALE_LOCATOR.into());
        }
        let path = block["path"].as_str().ok_or(INVALID_LOCATOR)?;
        return read_local_image(
            path,
            &[
                LocalImageRoot::Project(Path::new(
                    record.summary["cwd"].as_str().unwrap_or_default(),
                )),
                LocalImageRoot::Storage(&record.source.root),
            ],
            limit,
        );
    }
    image_value_from_block(block, limit)
}

pub(super) fn line_number(locator: &Value) -> Result<u64, String> {
    locator["line_number"]
        .as_u64()
        .filter(|line| *line > 0)
        .ok_or_else(|| INVALID_LOCATOR.into())
}

pub(super) fn verify_record(record: &Value, locator: &Value) -> Result<(), String> {
    if locator["record_fingerprint"].as_str() == Some(json_fingerprint(record).as_str()) {
        return Ok(());
    }
    Err(STALE_LOCATOR.into())
}

pub(super) fn located_block<'a>(record: &'a Value, locator: &Value) -> Result<&'a Value, String> {
    verify_record(record, locator)?;
    value_at_path(record, &locator["path"])
}

pub(super) fn read_jsonl_record(path: &Path, locator: &Value) -> Result<Value, String> {
    serde_json::from_str(&read_line(path, line_number(locator)?)?).map_err(super::error_text)
}

pub(super) fn record_attachment(locator: Value, record: &Value) -> Value {
    let mut locator = locator;
    locator["record_fingerprint"] = json!(json_fingerprint(record));
    json!({"kind": "image", "locator": locator})
}

pub(super) fn bind_record(message: &mut Value, identity: &Value, record: &Value) {
    if let Some(attachments) = message["attachments"].as_array_mut() {
        let fingerprint = json!(json_fingerprint(record));
        for attachment in attachments {
            attachment["locator"]["record_fingerprint"] = fingerprint.clone();
            if let Some(fields) = identity.as_object() {
                for (key, value) in fields {
                    attachment["locator"][key] = value.clone();
                }
            }
        }
    }
}

pub(super) fn image_value_from_block(block: &Value, limit: usize) -> Result<Value, String> {
    let (media_type, data) = image_payload(block)?;
    let media_type = normalize_media_type(&media_type)?;
    let data = strip_data_url_prefix(&data)?;
    finish_image(media_type, data, limit)
}

/// 读取本地图片文件：兼容 data URL 文本、纯 base64 文本和二进制图片。
pub(crate) fn image_value_from_path(
    path: &Path,
    limit: usize,
    media_hint: Option<&str>,
) -> Result<Value, String> {
    let metadata = fs::metadata(path).map_err(|error| format!("读取图片文件失败：{error}"))?;
    if !metadata.is_file() {
        return Err("图片文件不存在".into());
    }
    // base64 文本约为原图的 4/3，先按两倍上限拦截，避免读入异常大文件。
    if metadata.len() > limit.saturating_mul(2) as u64 {
        return Err(format!("图片体积超过 {} MB 上限", limit / 1024 / 1024));
    }
    let bytes = fs::read(path).map_err(|error| format!("读取图片文件失败：{error}"))?;
    image_value_from_bytes(&bytes, limit, media_hint)
}

pub(super) fn image_value_from_bytes(
    bytes: &[u8],
    limit: usize,
    media_hint: Option<&str>,
) -> Result<Value, String> {
    if let Ok(text) = std::str::from_utf8(bytes) {
        let trimmed = text.trim();
        if trimmed.starts_with("data:") {
            let (media_type, data) = parse_data_url(trimmed)?;
            return finish_image(normalize_media_type(&media_type)?, data, limit);
        }
        if media_hint.is_some() && is_plain_base64(trimmed) {
            return finish_image(
                normalize_media_type(media_hint.unwrap_or_default())?,
                trimmed.to_string(),
                limit,
            );
        }
    }
    let media_type = sniff_image_type(bytes)?;
    if bytes.len() > limit {
        return Err(format!("图片体积超过 {} MB 上限", limit / 1024 / 1024));
    }
    Ok(json!({
        "media_type": media_type,
        "data_url": format!("data:{media_type};base64,{}", encode_base64(bytes)),
        "bytes": bytes.len(),
    }))
}

fn finish_image(media_type: &str, data: String, limit: usize) -> Result<Value, String> {
    let mut data = data.trim().to_string();
    let padding = (4 - data.len() % 4) % 4;
    data.push_str(&"=".repeat(padding));
    let bytes = validate_base64(&data)?;
    if bytes > limit {
        return Err(format!("图片体积超过 {} MB 上限", limit / 1024 / 1024));
    }
    Ok(json!({
        "media_type": media_type,
        "data_url": format!("data:{media_type};base64,{data}"),
        "bytes": bytes,
    }))
}

/// 直接解析字符串形式的图片数据：data URL 或纯 base64。
pub(crate) fn image_value_from_data(
    data: &str,
    media_hint: Option<&str>,
    limit: usize,
) -> Result<Value, String> {
    let trimmed = data.trim();
    if trimmed.starts_with("data:") {
        let (media_type, data) = parse_data_url(trimmed)?;
        return finish_image(normalize_media_type(&media_type)?, data, limit);
    }
    if is_plain_base64(trimmed) {
        let media_type =
            media_hint.map_or_else(|| sniff_base64_image_type(trimmed), normalize_media_type)?;
        return finish_image(media_type, trimmed.to_string(), limit);
    }
    // 部分来源会把 base64 折行存储，去掉空白后再判断。
    let compact: String = trimmed
        .chars()
        .filter(|value| !value.is_whitespace())
        .collect();
    if is_plain_base64(&compact) {
        let media_type =
            media_hint.map_or_else(|| sniff_base64_image_type(&compact), normalize_media_type)?;
        return finish_image(media_type, compact, limit);
    }
    Err("图片数据格式无效".into())
}

fn sniff_base64_image_type(data: &str) -> Result<&'static str, String> {
    let mut header = Vec::with_capacity(12);
    let mut bits = 0_u32;
    let mut available = 0;
    for byte in data.bytes().take(16) {
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => break,
        };
        bits = (bits << 6) | u32::from(value);
        available += 6;
        if available >= 8 {
            available -= 8;
            header.push((bits >> available) as u8);
        }
    }
    sniff_image_type(&header)
}

pub(super) fn is_image_mime(value: &Value) -> bool {
    value
        .as_str()
        .is_some_and(|mime| mime.starts_with("image/"))
}

pub(super) fn is_image_data_url(value: &str) -> bool {
    value.starts_with("data:image/")
}

pub(super) fn has_image_extension(value: &str) -> bool {
    Path::new(value)
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| {
            matches!(
                ext.to_ascii_lowercase().as_str(),
                "png" | "jpg" | "jpeg" | "gif" | "webp"
            )
        })
}

pub(super) enum LocalImageRoot<'a> {
    Project(&'a Path),
    Storage(&'a Path),
}

pub(super) fn read_local_image(
    uri: &str,
    roots: &[LocalImageRoot<'_>],
    limit: usize,
) -> Result<Value, String> {
    let bytes = read_local_image_bytes(uri, roots, limit)?;
    image_value_from_bytes(&bytes, limit, None)
}

pub(super) fn read_local_image_bytes(
    uri: &str,
    roots: &[LocalImageRoot<'_>],
    limit: usize,
) -> Result<Vec<u8>, String> {
    let target = if uri.starts_with("file:") {
        let decoded = percent_encoding::percent_decode_str(uri)
            .decode_utf8()
            .map_err(super::error_text)?;
        if decoded.split(['/', '\\']).any(|part| part == "..") {
            return Err("图片文件地址无效".into());
        }
        let url = url::Url::parse(uri).map_err(super::error_text)?;
        if url.host_str().is_some() || url.query().is_some() || url.fragment().is_some() {
            return Err("仅支持本地图片地址".into());
        }
        url.to_file_path().map_err(|_| "图片文件地址无效")?
    } else {
        if uri.contains("://") || uri.starts_with("data:") {
            return Err("仅支持本地图片地址".into());
        }
        PathBuf::from(uri)
    };
    if target.as_os_str().is_empty()
        || target
            .components()
            .any(|component| component == Component::ParentDir)
    {
        return Err("图片文件地址无效".into());
    }
    let mut rejected_storage_alias = false;
    'roots: for root in roots {
        let (root, project) = match *root {
            LocalImageRoot::Project(root) => (root, true),
            LocalImageRoot::Storage(root) => (root, false),
        };
        if !root.is_absolute() || root.parent().is_none() {
            continue;
        }
        let path = root.join(&target);
        let relative = path.strip_prefix(root).ok();
        if !project && relative.is_none() {
            continue;
        }
        // 项目工作目录可以是别名。会话或资产目录仍要求根本身不是符号链接。
        let metadata = if project {
            fs::metadata(root)
        } else {
            fs::symlink_metadata(root)
        };
        let root_metadata = match metadata {
            Ok(metadata) => metadata,
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
                ) =>
            {
                continue;
            }
            Err(error) => return Err(super::error_text(error)),
        };
        if root_metadata.is_symlink() {
            rejected_storage_alias = true;
            continue;
        }
        if !root_metadata.is_dir() {
            continue;
        }
        let canonical_root = fs::canonicalize(root).map_err(super::error_text)?;
        if canonical_root.parent().is_none() {
            continue;
        }
        let Some(relative) = relative.or_else(|| target.strip_prefix(&canonical_root).ok()) else {
            continue;
        };
        if relative.as_os_str().is_empty() {
            continue;
        }
        let mut current = canonical_root.clone();
        for component in relative.components() {
            let Component::Normal(segment) = component else {
                return Err("图片文件地址无效".into());
            };
            current.push(segment);
            let metadata = match fs::symlink_metadata(&current) {
                Ok(metadata) => metadata,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue 'roots,
                Err(error) => return Err(super::error_text(error)),
            };
            if metadata.is_symlink() {
                return Err("图片路径不能包含符号链接".into());
            }
        }
        let path = current;
        if fs::canonicalize(&path).map_err(super::error_text)? != path {
            return Err("图片路径不能包含符号链接".into());
        }
        if !fs::symlink_metadata(&path)
            .map_err(super::error_text)?
            .is_file()
        {
            return Err("图片文件不存在".into());
        }
        let file = File::open(&path).map_err(super::error_text)?;
        let metadata = file.metadata().map_err(super::error_text)?;
        if !metadata.is_file() {
            return Err("图片文件不存在".into());
        }
        if metadata.len() > limit as u64 {
            return Err(format!("图片体积超过 {} MB 上限", limit / 1024 / 1024));
        }
        let mut bytes = Vec::new();
        file.take(limit as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(super::error_text)?;
        if bytes.len() > limit {
            return Err(format!("图片体积超过 {} MB 上限", limit / 1024 / 1024));
        }
        // 外部文件必须是实际的二进制图片。
        sniff_image_type(&bytes)?;
        return Ok(bytes);
    }
    if rejected_storage_alias {
        return Err("图片路径不能包含符号链接".into());
    }
    Err("图片文件不在会话或项目目录内".into())
}

fn is_plain_base64(value: &str) -> bool {
    value.len() >= 8
        && value.len() % 4 != 1
        && value.bytes().all(|byte| {
            byte.is_ascii_alphanumeric() || byte == b'+' || byte == b'/' || byte == b'='
        })
}

fn sniff_image_type(bytes: &[u8]) -> Result<&'static str, String> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Ok("image/png");
    }
    if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        return Ok("image/jpeg");
    }
    if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        return Ok("image/gif");
    }
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return Ok("image/webp");
    }
    Err("图片数据格式无效".into())
}

fn encode_base64(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut output = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let first = chunk[0] as u32;
        let second = chunk.get(1).copied().unwrap_or(0) as u32;
        let third = chunk.get(2).copied().unwrap_or(0) as u32;
        let value = (first << 16) | (second << 8) | third;
        output.push(TABLE[(value >> 18) as usize & 63] as char);
        output.push(TABLE[(value >> 12) as usize & 63] as char);
        output.push(if chunk.len() > 1 {
            TABLE[(value >> 6) as usize & 63] as char
        } else {
            '='
        });
        output.push(if chunk.len() > 2 {
            TABLE[value as usize & 63] as char
        } else {
            '='
        });
    }
    output
}

/// 按详情里的路径定位记录内节点；供各来源复用同一套路径校验。
pub(crate) fn value_at_path<'a>(value: &'a Value, path: &Value) -> Result<&'a Value, String> {
    let segments = parse_path(path)?;
    navigate(value, &segments)
}

fn parse_path(value: &Value) -> Result<Vec<Segment>, String> {
    let segments = value
        .as_array()
        .ok_or_else(|| "图片定位信息无效".to_string())?;
    if segments.is_empty() || segments.len() > MAX_LOCATOR_DEPTH {
        return Err("图片定位信息无效".into());
    }
    segments
        .iter()
        .map(|segment| match segment {
            Value::String(key) if key.chars().count() <= MAX_KEY_CHARS => {
                Ok(Segment::Key(key.clone()))
            }
            Value::Number(number) => number
                .as_u64()
                .filter(|index| *index < MAX_ARRAY_INDEX)
                .map(|index| Segment::Index(index as usize))
                .ok_or_else(|| "图片定位信息无效".to_string()),
            _ => Err("图片定位信息无效".into()),
        })
        .collect()
}

pub(super) fn read_line(path: &Path, line_number: u64) -> Result<String, String> {
    for (index, line) in super::parse::jsonl_lines(path)?.enumerate() {
        if index % 64 == 0 {
            crate::request_control::check()?;
        }
        let line = line.map_err(|error| format!("读取会话记录失败：{error}"))?;
        if index as u64 + 1 == line_number {
            return Ok(line);
        }
    }
    Err("图片所在记录已不存在，请刷新会话".into())
}

fn navigate<'a>(record: &'a Value, segments: &[Segment]) -> Result<&'a Value, String> {
    let mut current = record;
    for segment in segments {
        current = match segment {
            Segment::Key(key) => current
                .get(key)
                .ok_or_else(|| "图片所在内容已变化，请刷新会话".to_string())?,
            Segment::Index(index) => current
                .get(*index)
                .ok_or_else(|| "图片所在内容已变化，请刷新会话".to_string())?,
        };
    }
    Ok(current)
}

fn image_payload(block: &Value) -> Result<(String, String), String> {
    let kind = block["type"].as_str().unwrap_or_default();
    if matches!(kind, "image" | "input_image" | "image_url")
        && let Some(url) = block["image_url"]
            .as_str()
            .or_else(|| block["image_url"]["url"].as_str())
            .or_else(|| block["imageUrl"]["url"].as_str())
            .or_else(|| block["url"].as_str())
    {
        return parse_data_url(url);
    }
    if kind == "image" {
        let media_type = block["source"]["media_type"]
            .as_str()
            .or_else(|| block["mimeType"].as_str())
            .or_else(|| block["mime_type"].as_str())
            .ok_or_else(|| "图片缺少媒体类型".to_string())?;
        let data = block["source"]["data"]
            .as_str()
            .or_else(|| block["data"].as_str())
            .ok_or_else(|| "图片缺少内嵌数据".to_string())?;
        return Ok((media_type.into(), data.into()));
    }
    let inline = block
        .get("inlineData")
        .or_else(|| block.get("inline_data"))
        .ok_or_else(|| "该附件不是内嵌图片".to_string())?;
    let media_type = inline["mimeType"]
        .as_str()
        .or_else(|| inline["mime_type"].as_str())
        .unwrap_or("image/png");
    let data = inline["data"]
        .as_str()
        .ok_or_else(|| "图片缺少内嵌数据".to_string())?;
    Ok((media_type.into(), data.into()))
}

fn parse_data_url(url: &str) -> Result<(String, String), String> {
    let rest = url
        .strip_prefix("data:")
        .ok_or_else(|| "仅支持内嵌图片，不加载远程地址".to_string())?;
    let (meta, data) = rest
        .split_once(',')
        .ok_or_else(|| "图片数据格式无效".to_string())?;
    let media_type = meta
        .strip_suffix(";base64")
        .ok_or_else(|| "图片数据不是 base64 编码".to_string())?;
    Ok((media_type.to_string(), data.to_string()))
}

fn strip_data_url_prefix(value: &str) -> Result<String, String> {
    if value.starts_with("data:") {
        return parse_data_url(value).map(|(_, data)| data);
    }
    Ok(value.to_string())
}

fn normalize_media_type(value: &str) -> Result<&'static str, String> {
    match value.trim().to_ascii_lowercase().as_str() {
        "image/png" => Ok("image/png"),
        "image/jpeg" | "image/jpg" => Ok("image/jpeg"),
        "image/webp" => Ok("image/webp"),
        "image/gif" => Ok("image/gif"),
        "image/svg+xml" => Err("出于安全考虑不显示 SVG 图片".into()),
        other if other.starts_with("image/") => Err(format!("暂不支持 {other} 图片")),
        _ => Err("附件不是图片".into()),
    }
}

/// 只做格式与体积校验，不在这里解码；浏览器负责最终渲染。
fn validate_base64(data: &str) -> Result<usize, String> {
    if data.is_empty() || data.len() % 4 == 1 {
        return Err("图片数据不是有效的 base64".into());
    }
    let padding = data.bytes().rev().take_while(|byte| *byte == b'=').count();
    if padding > 2 {
        return Err("图片数据不是有效的 base64".into());
    }
    let body = &data[..data.len() - padding];
    if body.contains('=')
        || !(body.len() + padding).is_multiple_of(4)
        || !body
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'+' || byte == b'/')
    {
        return Err("图片数据不是有效的 base64".into());
    }
    let remainder = body.len() % 4;
    if remainder == 1 {
        return Err("图片数据不是有效的 base64".into());
    }
    Ok(body.len() / 4 * 3 + remainder.saturating_sub(1))
}
