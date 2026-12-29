//! CDP 传输层：一条 WebSocket 连接 + 请求 id 关联 + 事件广播。
//!
//! 设计要点：
//! - 单一 WS 连接承载所有命令（browser 级与 page 级共用），page 级靠 `sessionId` 区分；
//! - 发送端独立 task 串行写，避免多任务同时写 sink 需要加锁；
//! - 接收端独立 task 把 `id` 存在的帧派发给等待者，其余作为事件广播；
//! - 连接断开时把所有等待者唤醒为错误，不留下永久挂起。

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tokio::sync::{broadcast, mpsc, oneshot, Mutex};
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::Message;

use crate::error::{AbError, Result};

/// 单条 CDP 命令的默认超时。
const CALL_TIMEOUT: Duration = Duration::from_secs(30);

/// WebSocket 握手超时。
///
/// `tokio_tungstenite::connect_async` 本身没有超时：内核端口已经监听了 TCP，
/// 但 WebSocket 升级被卡住（例如浏览器正在关停、或连接被别的进程抢了端口）时，
/// 它会一直等下去。这里必须自己加一道墙钟。
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// Chrome 144+ 远程调试授权用的请求头：Chrome 在第一次「允许远程调试」批准后，
/// 会在 WebSocket 升级响应里回这个头（token），客户端接着在后续连接的请求里带上它，
/// 就不用每次都弹确认框。
pub const AUTH_TOKEN_HEADER: &str = "X-DevTools-Auth-Token";

/// WebSocket 握手失败的细分类型（attach 层要靠它区分「授权超时 / 被拒 / 其他」）。
#[derive(Debug, Clone)]
pub enum WsConnectError {
    /// 在给定墙钟内没完成握手。Chrome 144+ 的授权确认框开着时就是这个表现。
    Timeout { secs: u64 },
    /// 服务端以 HTTP 403 拒绝升级（用户点了拒绝，或缓存的 auth token 失效）。
    Forbidden(String),
    /// 其他失败（连接被拒、地址非法、协议错误……）。
    Other(String),
}

impl WsConnectError {
    /// 转成统一的 [`AbError`]（沿用原有的 CDP 错误文案风格）。
    pub fn into_ab_error(self, ws_url: &str) -> AbError {
        match self {
            WsConnectError::Timeout { secs } => AbError::cdp(format!(
                "连接 CDP WebSocket 超时（{secs}s 内未完成握手）: {ws_url}"
            )),
            WsConnectError::Forbidden(detail) => AbError::cdp(format!(
                "连接 CDP WebSocket 失败 ({ws_url}): HTTP 403 {detail}"
            )),
            WsConnectError::Other(msg) => {
                AbError::cdp(format!("连接 CDP WebSocket 失败 ({ws_url}): {msg}"))
            }
        }
    }
}

/// 事件广播缓冲区大小。
const EVENT_BUFFER: usize = 512;

type Responder = oneshot::Sender<std::result::Result<Value, String>>;
type PendingMap = Arc<Mutex<HashMap<u64, Responder>>>;

/// 等待响应期间被 drop（任务被取消 / abort）时清掉 pending 条目：
/// 否则取消掉的请求会一直留在 map 里（长跑的 serve/MCP 会线性泄漏）。
struct PendingGuard {
    pending: PendingMap,
    id: u64,
    armed: bool,
}

impl PendingGuard {
    fn new(pending: PendingMap, id: u64) -> Self {
        Self {
            pending,
            id,
            armed: true,
        }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for PendingGuard {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        if let Ok(mut map) = self.pending.try_lock() {
            map.remove(&self.id);
            return;
        }
        // 锁正好被占用：交给运行时异步清理（不阻塞 drop）。
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            let pending = Arc::clone(&self.pending);
            let id = self.id;
            handle.spawn(async move {
                pending.lock().await.remove(&id);
            });
        }
    }
}

/// 一条 CDP WebSocket 连接。
///
/// `Clone` 共享同一条 WS（pending / outgoing / events / next_id 都是 Arc）——
/// serve / MCP 的会话池用它把「同一个连接」借给 dialog 快通道，
/// 不必再为一次 `Page.handleJavaScriptDialog` 重连。
#[derive(Clone)]
pub struct CdpTransport {
    outgoing: mpsc::UnboundedSender<Message>,
    pending: PendingMap,
    events: broadcast::Sender<Value>,
    next_id: Arc<AtomicU64>,
    /// 读任务结束时置 true：连接已断，会话池据此直接淘汰。
    closed: Arc<AtomicBool>,
}

impl CdpTransport {
    /// 连接 `ws://127.0.0.1:<port>/devtools/browser/<id>`（默认 10s 握手超时、不带额外头）。
    pub async fn connect(ws_url: &str) -> Result<Self> {
        match Self::connect_with(ws_url, CONNECT_TIMEOUT, None).await {
            Ok((transport, _)) => Ok(transport),
            Err(e) => Err(e.into_ab_error(ws_url)),
        }
    }

    /// 带墙钟 / 鉴权头连接。
    ///
    /// * `auth_token`：`Some(t)` 时在升级请求里带 `X-DevTools-Auth-Token: t`
    ///   （Chrome 144+ 授权过的连接 token，带上就不用再弹确认框）；
    /// * 返回 `(transport, 新的 token)`：Chrome 在升级响应里回了 `X-DevTools-Auth-Token`
    ///   时给 `Some(..)`（首次批准或轮换），调用方负责缓存。
    pub async fn connect_with(
        ws_url: &str,
        timeout: Duration,
        auth_token: Option<&str>,
    ) -> std::result::Result<(Self, Option<String>), WsConnectError> {
        let mut request = ws_url
            .into_client_request()
            .map_err(|e| WsConnectError::Other(format!("非法 WebSocket 地址: {e}")))?;
        if let Some(token) = auth_token.filter(|t| !t.trim().is_empty()) {
            let value = tokio_tungstenite::tungstenite::http::HeaderValue::from_str(token.trim())
                .map_err(|e| {
                WsConnectError::Other(format!("auth token 不是合法请求头值: {e}"))
            })?;
            request.headers_mut().insert(AUTH_TOKEN_HEADER, value);
        }
        let (ws, resp) = tokio::time::timeout(timeout, tokio_tungstenite::connect_async(request))
            .await
            .map_err(|_| WsConnectError::Timeout {
                secs: timeout.as_secs(),
            })?
            .map_err(|e| match &e {
                tokio_tungstenite::tungstenite::Error::Http(response)
                    if response.status().as_u16() == 403 =>
                {
                    WsConnectError::Forbidden(format!("({})", response.status()))
                }
                other => WsConnectError::Other(other.to_string()),
            })?;
        let issued_token = resp
            .headers()
            .get(AUTH_TOKEN_HEADER)
            .and_then(|v| v.to_str().ok())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let (mut sink, mut stream) = ws.split();

        let (out_tx, mut out_rx) = mpsc::unbounded_channel::<Message>();
        tokio::spawn(async move {
            while let Some(msg) = out_rx.recv().await {
                if sink.send(msg).await.is_err() {
                    break;
                }
            }
            let _ = sink.close().await;
        });

        let pending: PendingMap = Arc::new(Mutex::new(HashMap::new()));
        let (events, _) = broadcast::channel(EVENT_BUFFER);

        let reader_pending = Arc::clone(&pending);
        let reader_events = events.clone();
        let closed = Arc::new(AtomicBool::new(false));
        let reader_closed = Arc::clone(&closed);
        tokio::spawn(async move {
            while let Some(item) = stream.next().await {
                match item {
                    Ok(Message::Text(text)) => {
                        dispatch(text.as_str(), &reader_pending, &reader_events).await;
                    }
                    Ok(Message::Binary(bin)) => {
                        if let Ok(text) = std::str::from_utf8(&bin) {
                            dispatch(text, &reader_pending, &reader_events).await;
                        }
                    }
                    Ok(Message::Close(_)) => break,
                    Ok(_) => {}
                    Err(e) => {
                        tracing::debug!("CDP WebSocket 读取结束: {e}");
                        break;
                    }
                }
            }
            // 连接已断：唤醒所有等待者，避免调用方永久挂起。
            reader_closed.store(true, Ordering::SeqCst);
            let mut guard = reader_pending.lock().await;
            for (_, tx) in guard.drain() {
                let _ = tx.send(Err("CDP 连接已关闭".to_string()));
            }
        });

        Ok((
            Self {
                outgoing: out_tx,
                pending,
                events,
                next_id: Arc::new(AtomicU64::new(1)),
                closed,
            },
            issued_token,
        ))
    }

    /// 连接是否已经关闭（读任务结束 / 发送通道断开）。会话池据此直接淘汰，
    /// 不再把 touch() 后的 TTL 当成「还活着」。
    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }

    /// 订阅事件流（`Page.loadEventFired` 等）。
    pub fn subscribe(&self) -> broadcast::Receiver<Value> {
        self.events.subscribe()
    }

    /// 发送一条 CDP 命令并等待响应。
    ///
    /// `session_id` 为 `None` 时是 browser 级命令；`Some` 时是 page 级命令。
    pub async fn call(
        &self,
        method: &str,
        params: Value,
        session_id: Option<&str>,
    ) -> Result<Value> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let mut frame = json!({ "id": id, "method": method });
        if !params.is_null() {
            frame["params"] = params;
        }
        if let Some(sid) = session_id {
            frame["sessionId"] = Value::String(sid.to_string());
        }

        let (tx, rx) = oneshot::channel();
        self.pending.lock().await.insert(id, tx);
        let mut guard = PendingGuard::new(Arc::clone(&self.pending), id);

        let text = serde_json::to_string(&frame)?;
        if self.outgoing.send(Message::Text(text.into())).is_err() {
            self.closed.store(true, Ordering::SeqCst);
            self.pending.lock().await.remove(&id);
            guard.disarm();
            return Err(AbError::cdp("CDP 发送通道已关闭"));
        }

        let outcome = match tokio::time::timeout(CALL_TIMEOUT, rx).await {
            Ok(Ok(Ok(result))) => Ok(result),
            Ok(Ok(Err(msg))) => Err(AbError::cdp(format!("{method} 失败: {msg}"))),
            Ok(Err(_)) => Err(AbError::cdp(format!("{method} 的响应通道被丢弃"))),
            Err(_) => {
                self.pending.lock().await.remove(&id);
                Err(AbError::cdp(format!("{method} 超时")))
            }
        };
        guard.disarm();
        outcome
    }
}

/// 处理一条入站帧：有 `id` 的是命令响应，否则是事件。
async fn dispatch(text: &str, pending: &PendingMap, events: &broadcast::Sender<Value>) {
    let value: Value = match serde_json::from_str(text) {
        Ok(v) => v,
        Err(e) => {
            tracing::debug!("CDP 帧不是合法 JSON: {e}");
            return;
        }
    };

    if let Some(id) = value.get("id").and_then(Value::as_u64) {
        let responder = pending.lock().await.remove(&id);
        if let Some(tx) = responder {
            let outcome = match value.get("error") {
                Some(err) => {
                    let code = err.get("code").and_then(Value::as_i64).unwrap_or(0);
                    let message = err
                        .get("message")
                        .and_then(Value::as_str)
                        .unwrap_or("unknown")
                        .to_string();
                    Err(format!("code={code} {message}"))
                }
                None => Ok(value.get("result").cloned().unwrap_or(Value::Null)),
            };
            let _ = tx.send(outcome);
        }
        return;
    }

    // 事件：没人订阅时发送失败是正常情况，忽略即可。
    let _ = events.send(value);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    /// 极简 WS 服务端：接一次握手，回 `X-DevTools-Auth-Token: srv-token-1`，
    /// 并把收到的请求头里的 token 记下来。
    async fn spawn_token_server() -> (u16, Arc<Mutex<Vec<Option<String>>>>) {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let port = listener.local_addr().unwrap().port();
        let seen: Arc<Mutex<Vec<Option<String>>>> = Arc::new(Mutex::new(Vec::new()));
        let seen_clone = Arc::clone(&seen);
        tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                let seen = Arc::clone(&seen_clone);
                tokio::spawn(async move {
                    let callback = move |req: &tokio_tungstenite::tungstenite::handshake::server::Request,
                                         mut resp: tokio_tungstenite::tungstenite::handshake::server::Response| {
                        let got = req
                            .headers()
                            .get(AUTH_TOKEN_HEADER)
                            .and_then(|v| v.to_str().ok())
                            .map(str::to_string);
                        let n = {
                            let mut guard = seen.lock().unwrap();
                            guard.push(got);
                            guard.len()
                        };
                        let value = tokio_tungstenite::tungstenite::http::HeaderValue::from_str(
                            &format!("srv-token-{n}"),
                        )
                        .unwrap();
                        resp.headers_mut().insert(AUTH_TOKEN_HEADER, value);
                        Ok(resp)
                    };
                    if let Ok(mut ws) = tokio_tungstenite::accept_hdr_async(stream, callback).await
                    {
                        // 握手完成后客户端的 `connect_with` 就返回了；这里保持连接直到对方关。
                        while let Some(Ok(_)) = ws.next().await {}
                    }
                });
            }
        });
        (port, seen)
    }

    #[tokio::test]
    async fn connect_with_sends_token_and_captures_issued_token() {
        let (port, seen) = spawn_token_server().await;
        let url = format!("ws://127.0.0.1:{port}/devtools/browser/test");

        // 第一次：不带 token（等于首次授权，Chrome 会弹确认框）→ 服务端发 token。
        let (_t1, issued1) = CdpTransport::connect_with(&url, Duration::from_secs(3), None)
            .await
            .expect("first connect");
        assert_eq!(issued1.as_deref(), Some("srv-token-1"));

        // 第二次：带上上一次的 token → 服务端看得到它，并轮换新 token。
        let (_t2, issued2) =
            CdpTransport::connect_with(&url, Duration::from_secs(3), Some("srv-token-1"))
                .await
                .expect("second connect");
        assert_eq!(issued2.as_deref(), Some("srv-token-2"));

        let got = seen.lock().unwrap().clone();
        assert_eq!(got, vec![None, Some("srv-token-1".to_string())]);
    }

    #[tokio::test]
    async fn connect_with_times_out_when_upgrade_is_left_unanswered() {
        // 模拟 Chrome 144+ 的「允许远程调试」确认框开着：TCP 接受，但升级请求不回应。
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            let mut held = Vec::new();
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                tokio::spawn(async move {
                    let mut buf = [0u8; 2048];
                    let _ = tokio::io::AsyncReadExt::read(&mut stream, &mut buf).await;
                    tokio::time::sleep(Duration::from_secs(30)).await;
                });
                held.push(());
                if held.len() > 16 {
                    break;
                }
            }
        });
        let url = format!("ws://127.0.0.1:{port}/devtools/browser/test");
        let err = CdpTransport::connect_with(&url, Duration::from_millis(250), None)
            .await
            .err()
            .expect("must time out");
        assert!(matches!(err, WsConnectError::Timeout { .. }), "{err:?}");
    }

    #[tokio::test]
    async fn connect_with_maps_http_403_to_forbidden() {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            if let Ok((mut stream, _)) = listener.accept().await {
                let mut buf = [0u8; 2048];
                let _ = tokio::io::AsyncReadExt::read(&mut stream, &mut buf).await;
                let _ = tokio::io::AsyncWriteExt::write_all(
                    &mut stream,
                    b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                )
                .await;
            }
        });
        let url = format!("ws://127.0.0.1:{port}/devtools/browser/test");
        let err = CdpTransport::connect_with(&url, Duration::from_secs(2), Some("stale-token"))
            .await
            .err()
            .expect("must fail with 403");
        assert!(matches!(err, WsConnectError::Forbidden(_)), "{err:?}");
    }

    #[tokio::test]
    async fn connect_with_other_error_when_peer_drops_connection() {
        // 服务端接受 TCP 后立刻断开：不是授权超时也不是 403，归 Other。
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            if let Ok((stream, _)) = listener.accept().await {
                drop(stream);
            }
        });
        let url = format!("ws://127.0.0.1:{port}/devtools/browser/test");
        let err = CdpTransport::connect_with(&url, Duration::from_secs(2), None)
            .await
            .err()
            .expect("must fail");
        assert!(matches!(err, WsConnectError::Other(_)), "{err:?}");
    }
}

#[cfg(test)]
mod closed_flag_tests {
    use super::*;

    async fn spawn_closing_server() -> u16 {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                tokio::spawn(async move {
                    if let Ok(mut ws) = tokio_tungstenite::accept_async(stream).await {
                        let _ = ws.close(None).await;
                    }
                });
            }
        });
        port
    }

    #[tokio::test]
    async fn closed_flag_flips_when_the_socket_ends() {
        let port = spawn_closing_server().await;
        let url = format!("ws://127.0.0.1:{port}/devtools/browser/test");
        let t = CdpTransport::connect(&url).await.expect("connect");
        assert!(!t.is_closed());
        for _ in 0..50 {
            if t.is_closed() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("transport never reported closed");
    }
}
