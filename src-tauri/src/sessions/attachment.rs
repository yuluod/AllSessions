//! 按需读取会话内嵌图片：详情只带定位信息，这里校验后单独返回 data URL。
use std::fs::{self, File, Metadata};
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::time::SystemTime;

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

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
    if record.source.format == super::SourceFormat::Codex {
        if let Some(image_ref) = codex_external_image_ref(&record_value, locator) {
            return read_codex_image_blob(record, image_ref, limit);
        }
        if block["type"] == "local_image" {
            if !matches!(
                (
                    record_value["type"].as_str(),
                    record_value["payload"]["type"].as_str()
                ),
                (Some("event_msg"), Some("item_completed"))
            ) || record_value["payload"]["item"]["type"] != "UserMessage"
                || !locator["path"].as_array().is_some_and(|path| {
                    path.len() == 4
                        && path[..3] == [json!("payload"), json!("item"), json!("content")]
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

fn pointer_from_locator_path(path: &Value) -> Option<(String, Option<String>)> {
    let items = path.as_array()?;
    let mut full = String::new();
    for item in items {
        full.push('/');
        match item {
            Value::String(key) => {
                full.push_str(&key.replace('~', "~0").replace('/', "~1"));
            }
            Value::Number(num) => full.push_str(&num.to_string()),
            _ => return None,
        }
    }
    let without_payload = full.strip_prefix("/payload").map(str::to_string);
    Some((full, without_payload))
}

/// 识别 Codex v0.180.0 `rollout_image_blobs` 顶层 `images[]` 外置引用，
/// 防止将原始位置写入的 fallback 占位图误当成真实图片展示。
fn codex_external_image_ref<'a>(record_value: &'a Value, locator: &Value) -> Option<&'a Value> {
    let images = record_value
        .get("images")
        .and_then(Value::as_array)
        .filter(|items| !items.is_empty())?;
    let (full_ptr, payload_ptr) = pointer_from_locator_path(&locator["path"])?;
    for entry in images {
        let candidate = entry["pointer"]
            .as_str()
            .or_else(|| entry["json_pointer"].as_str())
            .or_else(|| entry["path"].as_str())
            .or_else(|| entry["target_path"].as_str());
        if let Some(ptr) = candidate {
            let normalized = ptr.trim_end_matches("/image_url").trim_end_matches("/url");
            if normalized == full_ptr || payload_ptr.as_deref().is_some_and(|p| normalized == p) {
                return Some(entry);
            }
        }
    }
    // 若 images[] 未携带 pointer 字段但存在外置记录，则当仅有单条引用时直接按外置引用处理，
    // 避免把 fallback 占位图当作真实原图返回。
    let has_any_pointer = images.iter().any(|entry| {
        entry["pointer"].is_string()
            || entry["json_pointer"].is_string()
            || entry["path"].is_string()
            || entry["target_path"].is_string()
    });
    if !has_any_pointer && images.len() == 1 {
        return images.first();
    }
    None
}

fn is_safe_single_segment(value: &str) -> bool {
    !value.is_empty()
        && value != "."
        && value != ".."
        && !value.contains('/')
        && !value.contains('\\')
        && !value.contains('\0')
}

fn codex_home_dir(root: &Path) -> &Path {
    match root.file_name().and_then(|name| name.to_str()) {
        Some("sessions" | "archived_sessions") => root.parent().unwrap_or(root),
        _ => root,
    }
}

fn read_codex_image_blob(
    record: &StoredSession,
    image_ref: &Value,
    limit: usize,
) -> Result<Value, String> {
    let session_id = record.summary["id"].as_str().unwrap_or_default().trim();
    if !is_safe_single_segment(session_id) {
        return Err("Codex 外置图片缺少有效会话归属信息，无法加载".into());
    }
    if let Some(ref_thread) = image_ref["thread_id"]
        .as_str()
        .or_else(|| image_ref["session_id"].as_str())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        && ref_thread != session_id
    {
        return Err("Codex 外置图片归属与当前会话不匹配，已拒绝读取".into());
    }

    let raw_digest = image_ref["sha256"]
        .as_str()
        .or_else(|| image_ref["digest"].as_str())
        .or_else(|| image_ref["blob_id"].as_str())
        .unwrap_or_default()
        .trim();
    let digest = raw_digest.strip_prefix("sha256:").unwrap_or(raw_digest);
    if digest.len() != 64 || !digest.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("Codex 外置图片引用未加载或缺少有效校验摘要".into());
    }

    let declared_bytes = image_ref["byte_len"]
        .as_u64()
        .or_else(|| image_ref["bytes"].as_u64())
        .or_else(|| image_ref["size"].as_u64());
    if let Some(expected) = declared_bytes
        && (expected == 0 || expected > limit as u64)
    {
        return Err(format!(
            "图片体积超过 {} MB 上限或大小无效",
            limit / 1024 / 1024
        ));
    }

    let media_hint = image_ref["media_type"]
        .as_str()
        .or_else(|| image_ref["mime_type"].as_str());
    let read_limit = declared_bytes
        .and_then(|value| usize::try_from(value).ok())
        .map_or(limit, |expected| expected.min(limit));

    let codex_home = codex_home_dir(&record.source.root);
    // 严格按当前会话/线程归属目录查找，不按 digest 做全局无归属查找。
    let owned_roots = [
        codex_home.join("image_blobs").join(session_id),
        codex_home.join("blobs").join(session_id),
    ];
    for owned_root in &owned_roots {
        if let Ok(bytes) =
            read_local_image_bytes(digest, &[LocalImageRoot::Storage(owned_root)], read_limit)
        {
            if let Some(expected) = declared_bytes
                && bytes.len() as u64 != expected
            {
                return Err("Codex 外置图片体积与引用声明不一致，已拒绝加载".into());
            }
            let actual_digest = crate::maintenance::encode_hex(Sha256::digest(&bytes));
            if !actual_digest.eq_ignore_ascii_case(digest) {
                return Err("Codex 外置图片完整性校验失败，已拒绝加载".into());
            }
            return image_value_from_bytes(&bytes, limit, media_hint);
        }
    }
    Err("Codex 外置图片 blob 未加载或已缺失，无法显示原图".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sessions::{Source, SourceFormat};
    use tempfile::tempdir;

    fn tiny_png() -> Vec<u8> {
        // 合法的最小 PNG 字节头 + 内容
        vec![
            0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, b'I', b'H',
            b'D', b'R', 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00,
            0x00, 0x1F, 0x15, 0xC4, 0x89,
        ]
    }

    fn codex_record(root: &Path, path: &Path, session_id: &str) -> StoredSession {
        StoredSession {
            summary: json!({ "id": session_id, "cwd": root.to_string_lossy() }),
            search_text: String::new(),
            path: path.to_path_buf(),
            source: Source {
                kind: "codex",
                display_name: "Codex",
                root: root.join("sessions"),
                format: SourceFormat::Codex,
                archived: false,
            },
            detail_locator: None,
        }
    }

    #[test]
    fn codex_rollout_image_blobs_缺失时不回退占位图且按线程所有权校验读取() {
        let dir = tempdir().unwrap();
        let sessions_dir = dir.path().join("sessions");
        fs::create_dir_all(&sessions_dir).unwrap();
        let session_file = sessions_dir.join("rollout-test.jsonl");

        let real_png = tiny_png();
        let real_digest = crate::maintenance::encode_hex(Sha256::digest(&real_png));
        // 原始位置被 Codex 写入 fallback 占位图，顶层 images[] 保存真实外置引用。
        let line_value = json!({
            "type": "response_item",
            "payload": {
                "type": "message",
                "role": "user",
                "content": [
                    { "type": "input_image", "image_url": "data:image/png;base64,QUJD" }
                ]
            },
            "images": [
                {
                    "pointer": "/payload/content/0/image_url",
                    "thread_id": "thread-1",
                    "sha256": real_digest,
                    "byte_len": real_png.len(),
                    "media_type": "image/png"
                }
            ]
        });
        fs::write(&session_file, format!("{line_value}\n")).unwrap();

        let stored = codex_record(dir.path(), &session_file, "thread-1");
        let locator = json!({
            "line_number": 1,
            "path": ["payload", "content", 0],
            "record_fingerprint": json_fingerprint(&line_value),
        });

        // 1) 本地无对应线程归属 blob 时：必须报错，绝不能返回 fallback 占位图 QUJD。
        let err = read_image(&stored, &locator).unwrap_err();
        assert!(err.contains("缺失") || err.contains("未加载"));

        // 2) 仅在全局无归属目录放置同 digest 文件时：仍拒绝读取。
        let global_blob = dir.path().join("image_blobs").join(&real_digest);
        fs::create_dir_all(global_blob.parent().unwrap()).unwrap();
        fs::write(&global_blob, &real_png).unwrap();
        assert!(read_image(&stored, &locator).is_err());

        // 3) 放入当前线程归属目录但内容被篡改（摘要不匹配）：拒绝读取。
        let owned_blob = dir
            .path()
            .join("image_blobs")
            .join("thread-1")
            .join(&real_digest);
        fs::create_dir_all(owned_blob.parent().unwrap()).unwrap();
        let mut tampered = real_png.clone();
        let last = tampered.len() - 1;
        tampered[last] ^= 0xFF;
        fs::write(&owned_blob, &tampered).unwrap();
        assert!(
            read_image(&stored, &locator)
                .unwrap_err()
                .contains("完整性")
        );

        // 4) 放入正确归属且完整的 blob：成功返回真实图片（非 fallback QUJD）。
        fs::write(&owned_blob, &real_png).unwrap();
        let payload = read_image(&stored, &locator).unwrap();
        assert_eq!(payload["media_type"], "image/png");
        assert_eq!(payload["bytes"], real_png.len());
        assert_ne!(payload["data_url"], "data:image/png;base64,QUJD");

        // 5) 跨线程会话 ID 尝试读取：拒绝。
        let other_stored = codex_record(dir.path(), &session_file, "thread-other");
        assert!(
            read_image(&other_stored, &locator)
                .unwrap_err()
                .contains("归属")
        );
    }

    #[test]
    fn codex_默认_inline_图片格式保持有效() {
        let dir = tempdir().unwrap();
        let sessions_dir = dir.path().join("sessions");
        fs::create_dir_all(&sessions_dir).unwrap();
        let session_file = sessions_dir.join("rollout-inline.jsonl");
        let line_value = json!({
            "type": "response_item",
            "payload": {
                "type": "message",
                "role": "user",
                "content": [
                    { "type": "input_image", "image_url": "data:image/png;base64,QUJD" }
                ]
            }
        });
        fs::write(&session_file, format!("{line_value}\n")).unwrap();
        let stored = codex_record(dir.path(), &session_file, "thread-inline");
        let locator = json!({
            "line_number": 1,
            "path": ["payload", "content", 0],
            "record_fingerprint": json_fingerprint(&line_value),
        });
        let payload = read_image(&stored, &locator).unwrap();
        assert_eq!(payload["data_url"], "data:image/png;base64,QUJD");
    }
}
