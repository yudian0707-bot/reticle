use super::*;
use crate::cdp::CdpClient;
use crate::error::{AbError, Result};
use serde_json::{json, Value};

/// `fetch <url>` 的结果：状态码 + 正文（JSON 能解析就同时给结构，文本超长会截断）。
#[derive(Debug, Clone)]
pub struct FetchOutcome {
    /// HTTP 状态码
    pub status: i64,
    /// `response.ok`（2xx）
    pub status_ok: bool,
    /// 最终 URL（跟随重定向之后）
    pub url: String,
    /// 响应 `Content-Type`
    pub content_type: String,
    /// 能解析成 JSON 就是 JSON，否则 null
    pub json: Value,
    /// 正文文本（超 `FETCH_MAX_TEXT` 截断）
    pub text: String,
    /// 正文是否被截断
    pub truncated: bool,
}

/// 回传正文的上限（字符数）：接口/页面可能吐几百 KB，整段塞进 CLI 输出没意义。
const FETCH_MAX_TEXT: usize = 100_000;

/// 把 `--header "K: V"` 解析成 (名, 值)；格式不对直接报参数错（退出码 2）。
pub fn parse_headers(raw: &[String]) -> Result<Vec<(String, String)>> {
    let mut out = Vec::with_capacity(raw.len());
    for item in raw {
        let (name, value) = item.split_once(':').ok_or_else(|| {
            AbError::BadArg(format!(
                "--header 需要 \"Key: Value\" 形式（冒号分隔），收到: {item}"
            ))
        })?;
        let name = name.trim();
        if name.is_empty() {
            return Err(AbError::BadArg(format!(
                "--header 的头名字不能为空: {item}"
            )));
        }
        out.push((name.to_string(), value.trim().to_string()));
    }
    Ok(out)
}

/// 在页面上下文里用 `fetch()` 发一次请求。
pub async fn fetch(
    client: &CdpClient,
    url: &str,
    method: &str,
    body: Option<&str>,
    headers: &[String],
    manual_redirect: bool,
) -> Result<FetchOutcome> {
    let pairs = parse_headers(headers)?;
    let mut init = json!({
        "method": method.trim().to_ascii_uppercase(),
        "credentials": "include",
        // allowlist 开启时用 manual：越权重定向在被发出前就拦住（不自动跟随）。
        "redirect": if manual_redirect { "manual" } else { "follow" },
    });
    if !pairs.is_empty() {
        let mut map = serde_json::Map::new();
        for (name, value) in pairs {
            map.insert(name, json!(value));
        }
        init["headers"] = Value::Object(map);
    }
    if let Some(body) = body {
        init["body"] = json!(body);
    }
    let url_lit = serde_json::to_string(url)?;
    let init_lit = serde_json::to_string(&init)?;
    let js = FETCH_JS
        .replace("/*URL*/", &url_lit)
        .replace("/*INIT*/", &init_lit);
    let value = client.evaluate(&js).await?;
    if value.get("ok").and_then(Value::as_bool) != Some(true) {
        let hint = value.get("hint").and_then(Value::as_str).unwrap_or("");
        return Err(AbError::Other(format!(
            "fetch {url} 失败（页面上下文里的 fetch 抛错）: {hint}"
        )));
    }
    let full = value
        .get("text")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let truncated = full.chars().count() > FETCH_MAX_TEXT;
    let text = if truncated {
        full.chars().take(FETCH_MAX_TEXT).collect()
    } else {
        full
    };
    Ok(FetchOutcome {
        status: value.get("status").and_then(Value::as_i64).unwrap_or(0),
        status_ok: value
            .get("status_ok")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        url: value
            .get("url")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        content_type: value
            .get("content_type")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        json: value.get("json").cloned().unwrap_or(Value::Null),
        text,
        truncated,
    })
}
