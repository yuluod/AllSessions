use super::ApiError;
use crate::deletion_backup;
use serde_json::{Value, json};

pub(super) fn decrypt(mut body: Value) -> Result<Value, ApiError> {
    let passphrase = deletion_backup::passphrase(body["passphrase"].take(), true)
        .map_err(ApiError::invalid)?
        .ok_or_else(|| ApiError::invalid("请输入备份口令"))?;
    let name = body["name"]
        .as_str()
        .ok_or_else(|| ApiError::invalid("缺少备份名称"))?;
    let directory = body["directory"]
        .as_str()
        .ok_or_else(|| ApiError::invalid("缺少归档保存目录"))?;
    let path = deletion_backup::decrypt(name, std::path::Path::new(directory), passphrase)
        .map_err(ApiError::invalid)?;
    Ok(json!({"path": path.to_string_lossy()}))
}

pub(super) fn remove(body: &Value, cleanup: bool) -> Result<Value, ApiError> {
    if body.get("confirmed").and_then(Value::as_bool) != Some(true) {
        return Err(ApiError::new(
            ApiError::CONFIRMATION_REQUIRED,
            "删除备份需要显式确认",
        ));
    }
    let result = if cleanup {
        let keep = match body.get("keep_latest") {
            Some(value) => value
                .as_u64()
                .and_then(|keep| usize::try_from(keep).ok())
                .ok_or_else(|| ApiError::invalid("备份保留数量无效"))?,
            None => deletion_backup::KEEP_LATEST,
        };
        let names = body
            .get("names")
            .map(|value| {
                serde_json::from_value::<Vec<String>>(value.clone())
                    .map_err(|_| ApiError::invalid("待清理备份列表无效"))
            })
            .transpose()?;
        deletion_backup::cleanup(keep, names.as_deref())
    } else {
        let name = body
            .get("name")
            .and_then(Value::as_str)
            .ok_or_else(|| ApiError::invalid("缺少备份名称"))?;
        deletion_backup::delete(name)
    };
    Ok(json!({
        "deletion_backup": deletion_backup::storage_info(),
        "error": result.err(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 删除与清理均要求明确确认且校验清理参数() {
        for cleanup in [false, true] {
            assert_eq!(
                remove(&json!({}), cleanup).unwrap_err().code,
                ApiError::CONFIRMATION_REQUIRED
            );
        }
        for body in [
            json!({"confirmed":true, "keep_latest":-1}),
            json!({"confirmed":true, "names":[1]}),
        ] {
            assert_eq!(
                remove(&body, true).unwrap_err().code,
                ApiError::INVALID_REQUEST
            );
        }
    }
}
