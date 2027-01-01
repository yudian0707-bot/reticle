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
async fn http_post(client: &ServeClient, path: &str, body: &str) -> std::io::Result<(u16, String)> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", client.port)).await?;
    let _ = stream.set_nodelay(true);
    let mut req = format!(
        "POST {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nContent-Length: {len}\r\nConnection: close\r\n",
        port = client.port,
        len = body.len()
    );
    if let Some(token) = &client.token {
        req.push_str(&format!("Authorization: Bearer {token}\r\n"));
    }
    req.push_str("\r\n");
    req.push_str(body);
    stream.write_all(req.as_bytes()).await?;
    stream.flush().await?;

    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).await?;
    parse_response(&raw)
}

/// 解析响应：支持 Content-Length 与 chunked（axum 对大响应可能用 chunked）。
fn parse_response(raw: &[u8]) -> std::io::Result<(u16, String)> {
    let split = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidData, "响应缺少头部结束"))?;
    let head = String::from_utf8_lossy(&raw[..split]);
    let body = &raw[split + 4..];
    let mut lines = head.lines();
    let status: u16 = lines
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidData, "坏状态行"))?;
    let mut chunked = false;
    let mut length: Option<usize> = None;
    for line in lines {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let key = key.trim().to_ascii_lowercase();
        let value = value.trim();
        match key.as_str() {
            "content-length" => length = value.parse().ok(),
            "transfer-encoding" if value.to_ascii_lowercase().contains("chunked") => chunked = true,
            _ => {}
        }
    }
    let text = if chunked {
        decode_chunked(body)?
    } else if let Some(n) = length {
        String::from_utf8_lossy(&body[..body.len().min(n)]).into_owned()
    } else {
        String::from_utf8_lossy(body).into_owned()
    };
    Ok((status, text))
}

fn decode_chunked(body: &[u8]) -> std::io::Result<String> {
    let mut out = Vec::new();
    let mut rest = body;
    while let Some(pos) = rest.windows(2).position(|w| w == b"\r\n") {
        let size_line = String::from_utf8_lossy(&rest[..pos]);
        let size = usize::from_str_radix(size_line.trim().split(';').next().unwrap_or("0"), 16)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        rest = &rest[pos + 2..];
        if size == 0 {
            break;
        }
        if rest.len() < size {
            out.extend_from_slice(rest);
            break;
        }
        out.extend_from_slice(&rest[..size]);
        rest = &rest[(size + 2).min(rest.len())..];
    }
    Ok(String::from_utf8_lossy(&out).into_owned())
}

#[cfg(test)]
mod tests {
    use super::{decode_chunked, parse_response};

    #[test]
    fn parse_content_length() {
        let raw = b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 7\r\n\r\n{\"a\":1}";
        let (status, body) = parse_response(raw).expect("应能解析");
        assert_eq!(status, 200);
        assert_eq!(body, "{\"a\":1}");
    }

    #[test]
    fn parse_chunked_multiple_chunks() {
        let raw = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n6\r\nhello \r\n5\r\nworld\r\n0\r\n\r\n";
        let (status, body) = parse_response(raw).expect("应能解析 chunked");
        assert_eq!(status, 200);
        assert_eq!(body, "hello world");
    }

    #[test]
    fn parse_lowercase_and_extra_headers() {
        let raw =
            b"HTTP/1.1 503 Service Unavailable\r\ncontent-length:   2\r\nx-note: a: b\r\n\r\nno";
        let (status, body) = parse_response(raw).expect("大小写/多余头不应影响解析");
        assert_eq!(status, 503);
        assert_eq!(body, "no");
    }

    #[test]
    fn parse_missing_header_terminator_is_error() {
        let raw = b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n";
        assert!(parse_response(raw).is_err());
    }

    #[test]
    fn parse_bad_status_line_is_error() {
        let raw = b"NOT-HTTP\r\nContent-Length: 0\r\n\r\n";
        assert!(parse_response(raw).is_err());
    }

    #[test]
    fn truncated_body_returns_partial_not_panic() {
        // Content-Length 说 10，实际只有 3：按现有语义返回能读到的部分（不 panic）。
        let raw = b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\nabc";
        let (_, body) = parse_response(raw).expect("截断不应报错");
        assert_eq!(body, "abc");
    }

    #[test]
    fn decode_chunked_ignores_extensions_and_trailers() {
        let body = b"5;ext=1\r\nhello\r\n0\r\nX-Trailer: v\r\n\r\n";
        assert_eq!(decode_chunked(body).unwrap(), "hello");
    }
}
