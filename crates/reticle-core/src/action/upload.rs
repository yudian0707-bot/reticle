use super::*;
use crate::cdp::CdpClient;
use crate::error::{AbError, Result};
use serde_json::{json, Value};
use std::path::PathBuf;

/// 文件上传的结果（按 `input.files` 回读）。
#[derive(Debug, Clone)]
pub struct UploadOutcome {
    /// `input.files.length`
    pub count: usize,
    /// 实际挂上的文件名
    pub names: Vec<String>,
    /// 目标是否带 `multiple`
    pub multiple: bool,
}

/// 给 `<input type=file>` 设文件（setInputFiles，走 CDP `DOM.setFileInputFiles`）。
///
/// 路径先转绝对路径：CDP 里的相对路径按**内核进程**的 cwd 解析，不是 CLI 的 cwd。
pub async fn upload(
    client: &CdpClient,
    target: &Target,
    files: &[PathBuf],
    expect_doc: Option<&str>,
) -> Result<UploadOutcome> {
    if files.is_empty() {
        return Err(AbError::BadArg(
            "upload 至少需要一个文件（例：upload 21 ./logo.png）".to_string(),
        ));
    }
    let mut wanted: Vec<String> = Vec::with_capacity(files.len());
    for f in files {
        let path = std::path::absolute(f).unwrap_or_else(|_| f.clone());
        if !path.exists() {
            return Err(AbError::BadArg(format!(
                "upload: 文件不存在: {}",
                path.display()
            )));
        }
        wanted.push(path.display().to_string());
    }

    let probe = client
        .evaluate_isolated(&with_target(UPLOAD_PROBE_JS, target, expect_doc))
        .await?;
    if probe.get("ok").and_then(Value::as_bool) != Some(true) {
        return Err(to_error(&probe, "upload", target));
    }
    let multiple = probe
        .get("multiple")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if !multiple && wanted.len() > 1 {
        return Err(AbError::BadArg(format!(
            "upload {}: 目标 <input type=file> 没有 multiple，只能传 1 个文件（收到 {} 个）",
            target.describe(),
            wanted.len()
        )));
    }

    let object_id = client
        .evaluate_isolated_object(
            &with_target(UPLOAD_OBJECT_JS, target, expect_doc),
            "ab-upload",
        )
        .await?;
    let Some(object_id) = object_id else {
        return Err(AbError::ElementNotFound(format!(
            "upload {}: 拿不到元素句柄（元素可能已从 DOM 移除，请重新 snapshot）",
            target.describe()
        )));
    };

    let result = client
        .page_call(
            "DOM.setFileInputFiles",
            json!({ "files": wanted, "objectId": object_id }),
        )
        .await;
    // 句柄用完就放，别把页面对象一直钉在 CDP 的 objectGroup 里。
    let _ = client
        .page_call(
            "Runtime.releaseObjectGroup",
            json!({ "objectGroup": "ab-upload" }),
        )
        .await;
    result?;

    let read = client
        .evaluate_isolated(&with_target(UPLOAD_READ_JS, target, expect_doc))
        .await?;
    if read.get("ok").and_then(Value::as_bool) != Some(true) {
        return Err(to_error(&read, "upload", target));
    }
    let count = read.get("count").and_then(Value::as_u64).unwrap_or(0) as usize;
    let names: Vec<String> = read
        .get("names")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    if count == 0 {
        return Err(AbError::Other(format!(
            "upload {}: DOM.setFileInputFiles 之后 input.files 仍为空（页面可能立刻清空了它）",
            target.describe()
        )));
    }
    Ok(UploadOutcome {
        count,
        names,
        multiple,
    })
}
