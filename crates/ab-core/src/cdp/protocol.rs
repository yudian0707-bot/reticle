//! CDP 协议的少量 typed 包装：只把需要读字段的结构显式建模，其余一律 `Value` 透传。
//!
//! 这样做的原因是 CDP 定义会随内核版本漂移，而我们需要的方法只有十几个；
//! 用 Value 透传可做到零版本耦合。

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// `GET /json/version` 的返回。
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct VersionInfo {
    /// 例如 `Chrome/158.0.8127.109`
    #[serde(default)]
    pub browser: String,
    /// 例如 `HeadlessChrome/158.0.8127.109`
    #[serde(default)]
    pub product: String,
    /// browser 级 WebSocket 调试地址
    #[serde(rename = "webSocketDebuggerUrl", default)]
    pub web_socket_debugger_url: Option<String>,
    /// 协议版本，例如 `1.3`
    #[serde(rename = "Protocol-Version", default)]
    pub protocol_version: Option<String>,
    /// `user-agent` 摘要
    #[serde(rename = "User-Agent", default)]
    pub user_agent: Option<String>,
}

impl VersionInfo {
    /// 从浏览器版本串里抽出裸版本号（`Chrome/158.0.1` → `158.0.1`）。
    pub fn version_number(&self) -> String {
        self.browser
            .rsplit_once('/')
            .map(|(_, v)| v.to_string())
            .unwrap_or_else(|| self.browser.clone())
    }
}

/// `Target.getTargets` 里的单个 target。
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct TargetInfo {
    /// target 唯一 id
    #[serde(rename = "targetId", default)]
    pub target_id: String,
    /// `page` / `iframe` / `service_worker` ...
    #[serde(rename = "type", default)]
    pub kind: String,
    /// 当前 URL
    #[serde(default)]
    pub url: String,
    /// 当前标题
    #[serde(default)]
    pub title: String,
}

/// 从 `Target.getTargets` 响应里取出 target 列表。
pub fn parse_targets(result: &Value) -> Vec<TargetInfo> {
    result
        .get("targetInfos")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|v| serde_json::from_value::<TargetInfo>(v.clone()).ok())
                .collect()
        })
        .unwrap_or_default()
}

/// 从 `Target.attachToTarget` 响应里取 `sessionId`。
pub fn parse_session_id(result: &Value) -> Option<String> {
    result
        .get("sessionId")
        .and_then(Value::as_str)
        .map(str::to_string)
}

/// `Runtime.evaluate` 的返回：取 `result.value`，并在有异常时给出可读错误。
pub fn parse_evaluate(result: &Value) -> crate::error::Result<Value> {
    if let Some(exc) = result.get("exceptionDetails") {
        let text = exc
            .get("exception")
            .and_then(|e| e.get("description"))
            .and_then(Value::as_str)
            .or_else(|| exc.get("text").and_then(Value::as_str))
            .unwrap_or("页面脚本抛出异常");
        return Err(crate::error::AbError::other(format!(
            "页面脚本异常: {}",
            text.lines().next().unwrap_or(text)
        )));
    }
    let inner = result.get("result").cloned().unwrap_or(Value::Null);
    Ok(inner.get("value").cloned().unwrap_or(Value::Null))
}

/// 从 `Page.captureScreenshot` 响应里取 base64 PNG 数据。
pub fn parse_screenshot(result: &Value) -> crate::error::Result<String> {
    result
        .get("data")
        .and_then(Value::as_str)
        .map(str::to_string)
        .ok_or_else(|| crate::error::AbError::cdp("截图响应缺少 data 字段"))
}
