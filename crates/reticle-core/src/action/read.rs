//! `reticle read`：isolated world 干净 Markdown 正文抽取（0.9.0）。
//!
//! 抽取脚本在 `read.js`（纯 isolated world，零主世界 DOM 注入）。

use super::*;
use crate::cdp::CdpClient;
use crate::error::{AbError, Result};
use serde_json::Value;

const READ_JS: &str = include_str!("read.js");

/// 抽取结果。
pub struct ReadOutcome {
    pub markdown: String,
    pub title: String,
    pub url: String,
    pub truncated: bool,
    pub total_chars: usize,
    pub container: String,
}

/// 抽取当前页面（或 `root` 子树）的正文为紧凑 Markdown。
///
/// `max_chars` 超过时截断并在结果里标 `truncated: true` / `total_chars`。
pub async fn read(
    client: &CdpClient,
    root: Option<&Target>,
    max_chars: u32,
) -> Result<ReadOutcome> {
    ensure_query_api(client).await?;
    let spec = match root {
        Some(t) => target_spec(t),
        None => "null".to_string(),
    };
    let js = READ_JS
        .replace("/*ROOT*/", &spec)
        .replace("/*MAX*/", &max_chars.to_string());
    let value = client.evaluate_isolated(&js).await?;
    if value.get("ok").and_then(Value::as_bool) != Some(true) {
        let reason = value
            .get("reason")
            .and_then(Value::as_str)
            .unwrap_or("read-failed");
        let hint = value.get("hint").and_then(Value::as_str).unwrap_or("");
        return Err(if reason == "bad-selector" {
            AbError::BadArg(format!("read root 非法: {hint}"))
        } else {
            AbError::ElementNotFound(format!("read 失败: {reason} {hint}"))
        });
    }
    let s = |k: &str| {
        value
            .get(k)
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string()
    };
    Ok(ReadOutcome {
        markdown: s("markdown"),
        title: s("title"),
        url: s("url"),
        truncated: value
            .get("truncated")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        total_chars: value
            .get("total_chars")
            .and_then(Value::as_u64)
            .unwrap_or(0) as usize,
        container: s("container"),
    })
}
