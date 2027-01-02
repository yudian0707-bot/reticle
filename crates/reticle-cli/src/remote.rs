//! 常驻 serve 的客户端：探测 → 转发 → 失败回退。
//!
//! 只用本机 TCP + 极简 HTTP/1.1（没有额外的 HTTP 依赖，也不碰 TLS）。
//! 任何传输层问题都返回 `Ok(None)`，让调用方走直连，绝不把 CLI 变脆。

use std::time::Duration;

use reticle_core::agent::cmd::Op;
use reticle_core::error::AbError;
use reticle_core::paths;

/// 单条命令的上限：wait-for 这种本来就慢的命令也不能被 30s 掐死。
const CALL_TIMEOUT: Duration = Duration::from_secs(180);

/// 探测到的 serve 实例。
pub struct ServeClient {
    pub port: u16,
    pub token: Option<String>,
}

/// 读 `<RETICLE_HOME>/serve.json`。pid 死了 / 数据根不符 → 当作没有 serve。
pub fn discover() -> Option<ServeClient> {
    let path = paths::root_dir().join("serve.json");
    let text = std::fs::read_to_string(&path).ok()?;
    let info: reticle_api::ServeInfo = serde_json::from_str(&text).ok()?;
    let home = paths::root_dir().display().to_string();
    if !info.home.eq_ignore_ascii_case(&home) {
        return None;
    }
    if info.pid == 0 || !reticle_core::proc::pid_alive(info.pid) {
        return None;
    }
    Some(ServeClient {
        port: info.port,
        token: info.token,
    })
}

/// 转发一条命令。
///
/// * `Ok(Some(stdout))`：serve 已完成，stdout 就是 CLI 该原样写出的字节；
/// * `Ok(None)`：没有 serve / 连不上 / 响应不可解析 —— 调用方回退直连；
/// * `Err(e)`：serve 明确执行了命令并失败（不重放，避免副作用跑两遍）。
#[allow(clippy::too_many_arguments)]
pub async fn try_exec(
    space: &str,
    allow: &[String],
    approve: Option<&str>,
    op: &Op,
    want_json: bool,
    observe: bool,
    launch: &reticle_core::kernel::LaunchOptions,
    block_trackers: bool,
    block_private_network: bool,
) -> Result<Option<String>, AbError> {
    let Some(client) = discover() else {
        return Ok(None);
    };
    let body = serde_json::json!({
        "space": space,
        "allow": allow,
        "approve": approve,
        "json": want_json,
        "observe": observe,
        "block_trackers": block_trackers,
        "block_private_network": block_private_network,
        "engine": launch.engine.as_str(),
        "engine_explicit": launch.engine_explicit,
        "obscura": launch.obscura_path.as_ref().map(|p| p.display().to_string()),
        "op": op,
    })
    .to_string();
    let path = format!("/cmd/{}", op.name());

    let exchange = async {
        let (status, text) = http_post(&client, &path, &body).await?;
        Ok::<_, std::io::Error>((status, text))
    };
    let (status, text) = match tokio::time::timeout(CALL_TIMEOUT, exchange).await {
        Ok(Ok(v)) => v,
        Ok(Err(e)) => {
            tracing::debug!(error = %e, "serve 不可用，回退直连");
            return Ok(None);
        }
        Err(_) => {
            tracing::debug!("serve 响应超时，回退直连");
            return Ok(None);
        }
    };

    let value: serde_json::Value = match serde_json::from_str(&text) {
        Ok(v) => v,
        Err(e) => {
            tracing::debug!(error = %e, status, "serve 响应不是 JSON，回退直连");
            return Ok(None);
        }
    };
    if value["ok"].as_bool().unwrap_or(false) {
        let Some(stdout) = value["stdout"].as_str() else {
            tracing::debug!("serve 响应缺少 stdout，回退直连");
            return Ok(None);
        };
        return Ok(Some(stdout.to_string()));
    }
    // 命令级错误（serve 真的跑了命令）：按 kind 还原，交给统一的错误出口。
    let kind = value["kind"].as_str().unwrap_or("error");
    let message = value["error"].as_str().unwrap_or("serve 执行失败");
    Err(AbError::from_kind(kind, message))
}

/// 通知 serve 释放某个 Space 的缓存连接（`space close` 用）。
pub async fn space_close(space: &str) {
    let Some(client) = discover() else { return };
    let body = serde_json::json!({ "space": space }).to_string();
    let _ = tokio::time::timeout(
        Duration::from_millis(500),
        http_post(&client, "/space/close", &body),
    )
    .await;
}

/// 极简 HTTP/1.1 POST（`Connection: close`），返回 (状态码, 响应体)。
///
/// 0.11.0：HTTP 客户端下沉到 `reticle_core::net::http_local`（零依赖，替代 reqwest），
/// 这里只剩「拼头 + 解 JSON」。
async fn http_post(client: &ServeClient, path: &str, body: &str) -> std::io::Result<(u16, String)> {
    let mut headers: Vec<(String, String)> =
        vec![("Content-Type".to_string(), "application/json".to_string())];
    if let Some(token) = &client.token {
        headers.push(("Authorization".to_string(), format!("Bearer {token}")));
    }
    let r = reticle_core::net::http_local::request(
        "127.0.0.1",
        client.port,
        "POST",
        path,
        &headers,
        Some(body.as_bytes()),
        CALL_TIMEOUT,
    )
    .await?;
    Ok((r.status, r.text()))
}
