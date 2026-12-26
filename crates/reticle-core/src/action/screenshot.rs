use super::*;
use crate::cdp::CdpClient;
use crate::error::{AbError, Result};
use crate::paths;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

/// 截屏并落盘 PNG，返回绝对路径。
pub async fn screenshot(client: &CdpClient, out: Option<&Path>, label: &str) -> Result<PathBuf> {
    // 让受控 tab 处于前台，避免后台 tab 截出空白帧。
    let _ = client.page_call("Page.bringToFront", Value::Null).await;
    let result = client
        .page_call(
            "Page.captureScreenshot",
            json!({
                "format": "png",
                "fromSurface": true,
                "captureBeyondViewport": false,
            }),
        )
        .await?;
    let data = crate::cdp::protocol::parse_screenshot(&result)?;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(data.as_bytes())
        .map_err(|e| AbError::Other(format!("截图 base64 解码失败: {e}")))?;

    let path = match out {
        Some(p) => std::path::absolute(p)?,
        None => {
            paths::ensure_dir(&paths::screenshots_dir())?;
            paths::screenshots_dir().join(format!(
                "{}-{}.png",
                paths::sanitize(label),
                paths::now_ms()
            ))
        }
    };
    if let Some(parent) = path.parent() {
        paths::ensure_dir(parent)?;
    }
    std::fs::write(&path, &bytes)?;
    tracing::info!(path = %path.display(), bytes = bytes.len(), "截图已落盘");
    Ok(path)
}
