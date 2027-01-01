//! `reticle links`：安全抽取页面全部 `<a href>`（绝对 URL、去重、可选同源/root/limit）。

use super::*;
use crate::cdp::CdpClient;
use crate::error::{AbError, Result};
use serde_json::Value;

const LINKS_JS: &str = include_str!("links.js");

/// 单条链接。
#[derive(Debug, Clone, serde::Serialize)]
pub struct LinkItem {
    pub href: String,
    pub text: String,
    pub rel: String,
    pub title: String,
    pub external: bool,
}

/// 抽取结果。
pub struct LinksOutcome {
    pub url: String,
    pub links: Vec<LinkItem>,
    pub total: usize,
}

fn origin_of(url: &str) -> Option<String> {
    let (scheme, rest) = url.split_once("://")?;
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    Some(format!(
        "{}://{}",
        scheme.to_ascii_lowercase(),
        host.to_ascii_lowercase()
    ))
}

/// 抽取当前页（或 root 子树）链接；`limit` 为 0 取默认 200。
pub async fn links(
    client: &CdpClient,
    root: Option<&Target>,
    same_origin: bool,
    limit: u32,
) -> Result<LinksOutcome> {
    if root.is_some() {
        ensure_query_api(client).await?;
    }
    let spec = match root {
        Some(t) => target_spec(t),
        None => "null".to_string(),
    };
    let js = LINKS_JS.replace("/*ROOT*/", &spec);
    let value = client.evaluate_isolated(&js).await?;
    if value.get("ok").and_then(Value::as_bool) != Some(true) {
        let reason = value
            .get("reason")
            .and_then(Value::as_str)
            .unwrap_or("links-failed");
        return Err(if reason == "bad-selector" {
            AbError::BadArg(format!("links root 非法: {reason}"))
        } else {
            AbError::ElementNotFound(format!("links 失败: {reason}"))
        });
    }
    let page_url = value
        .get("url")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let page_origin = origin_of(&page_url);
    let mut seen = std::collections::HashSet::new();
    let mut out: Vec<LinkItem> = Vec::new();
    let mut total = 0usize;
    if let Some(arr) = value.get("links").and_then(Value::as_array) {
        for it in arr {
            let href = it.get("href").and_then(Value::as_str).unwrap_or("");
            if href.is_empty() || !seen.insert(href.to_string()) {
                continue;
            }
            let external = match (&page_origin, origin_of(href)) {
                (Some(a), Some(b)) => a != &b,
                _ => false,
            };
            if same_origin && external {
                continue;
            }
            total += 1;
            out.push(LinkItem {
                href: href.to_string(),
                text: it
                    .get("text")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                rel: it
                    .get("rel")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                title: it
                    .get("title")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                external,
            });
        }
    }
    let cap = if limit == 0 { 200 } else { limit } as usize;
    out.truncate(cap);
    Ok(LinksOutcome {
        url: page_url,
        links: out,
        total,
    })
}
