//! 常驻 serve 的客户端：探测 → 转发 → 失败回退。
//!
//! 只用本机 TCP + 极简 HTTP/1.1（`reticle_core::net::http_local`，零额外 HTTP 依赖）。
//! 任何传输层问题都返回 `Ok(None)`，让调用方走直连，绝不把 CLI 变脆。

use std::time::Duration;

use reticle_core::agent::cmd::Op;
use reticle_core::error::AbError;
use reticle_core::kernel::LaunchOptions;
use reticle_core::paths;

/// 单条命令的上限：wait-for 这种本来就慢的命令也不能被 30s 掐死。
const CALL_TIMEOUT: Duration = Duration::from_secs(180);

/// 探测到的 serve 实例。
pub struct ServeClient {
    pub port: u16,
    pub token: Option<String>,
}

/// 转发给常驻 serve 的统一命令信封（0.11.0 替代 9 参数 `try_exec`）。
pub struct ExecEnvelope<'a> {
    pub space: &'a str,
    pub allow: &'a [String],
    pub approve: Option<&'a str>,
    pub op: &'a Op,
    pub want_json: bool,
    pub observe: bool,
    pub launch: &'a LaunchOptions,
    pub block_trackers: bool,
    pub block_private_network: bool,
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
pub async fn try_exec(env: &ExecEnvelope<'_>) -> Result<Option<String>, AbError> {
    let Some(client) = discover() else {
        return Ok(None);
    };
    let body = serde_json::json!({
        "space": env.space,
        "allow": env.allow,
        "approve": env.approve,
        "json": env.want_json,
        "observe": env.observe,
        "block_trackers": env.block_trackers,
        "block_private_network": env.block_private_network,
        "engine": env.launch.engine.as_str(),
        "engine_explicit": env.launch.engine_explicit,
        "obscura": env.launch.obscura_path.as_ref().map(|p| p.display().to_string()),
        "op": env.op,
    })
    .to_string();
    let path = format!("/cmd/{}", env.op.name());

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
