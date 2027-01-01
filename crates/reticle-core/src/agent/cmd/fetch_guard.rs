//! `--block-private-network` 下的 fetch 逐跳防护（0.10.0 Wave 2）。
//!
//! 开启 CDP `Fetch` 域拦截每个请求（requestStage=Request）：初始 URL、每一次
//! 302 重定向的落点都会先过 `ssrf::check_url`（scheme + 主机 + DNS 全地址）——
//! 任一跳指向内网 / 保留地址 / 云元数据即 `Fetch.failRequest(BlockedByClient)`。

use crate::action::{self, FetchOutcome};
use crate::cdp::CdpClient;
use crate::error::{AbError, Result};
use crate::net::ssrf;
use serde_json::{json, Value};

async fn handle_paused(client: &CdpClient, params: &Value, blocked: &mut Option<String>) -> bool {
    let rid = params
        .get("requestId")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    if rid.is_empty() {
        return false;
    }
    let url = params
        .get("request")
        .and_then(|r| r.get("url"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let bad = if url.starts_with("http://") || url.starts_with("https://") {
        ssrf::check_url(&url).await.err()
    } else {
        None
    };
    if let Some(err) = bad {
        if blocked.is_none() {
            *blocked = Some(err.to_string());
        }
        let _ = client
            .page_call(
                "Fetch.failRequest",
                json!({"requestId": rid, "errorReason": "BlockedByClient"}),
            )
            .await;
        true
    } else {
        let _ = client
            .page_call("Fetch.continueRequest", json!({"requestId": rid}))
            .await;
        false
    }
}

/// 带逐跳 SSRF 拦截的 fetch（追随重定向，但每一跳先校验再放行）。
pub(crate) async fn guarded_fetch(
    client: &CdpClient,
    url: &str,
    method: &str,
    body: Option<&str>,
    headers: &[String],
) -> Result<FetchOutcome> {
    ssrf::check_url(url).await?;
    let mut rx = client.subscribe();
    client
        .page_call(
            "Fetch.enable",
            json!({"patterns": [{"urlPattern": "*", "requestStage": "Request"}]}),
        )
        .await?;
    let fut = action::fetch(client, url, method, body, headers, false);
    tokio::pin!(fut);
    let mut blocked: Option<String> = None;
    let outcome: Result<FetchOutcome> = loop {
        tokio::select! {
            out = &mut fut => break out,
            ev = rx.recv() => {
                match ev {
                    Ok(v) => {
                        if v.get("method").and_then(Value::as_str) == Some("Fetch.requestPaused") {
                            let params = v.get("params").cloned().unwrap_or(Value::Null);
                            let _ = handle_paused(client, &params, &mut blocked).await;
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(_) => break fut.await,
                }
            }
        }
    };
    let _ = client.page_call("Fetch.disable", Value::Null).await;
    if let Some(msg) = blocked {
        return Err(AbError::Policy(msg));
    }
    outcome
}
