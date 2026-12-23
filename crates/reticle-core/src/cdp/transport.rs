//! CDP 传输层：一条 WebSocket 连接 + 请求 id 关联 + 事件广播。
//!
//! 设计要点：
//! - 单一 WS 连接承载所有命令（browser 级与 page 级共用），page 级靠 `sessionId` 区分；
//! - 发送端独立 task 串行写，避免多任务同时写 sink 需要加锁；
//! - 接收端独立 task 把 `id` 存在的帧派发给等待者，其余作为事件广播；
//! - 连接断开时把所有等待者唤醒为错误，不留下永久挂起。

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tokio::sync::{broadcast, mpsc, oneshot, Mutex};
use tokio_tungstenite::tungstenite::Message;

use crate::error::{AbError, Result};

/// 单条 CDP 命令的默认超时。
const CALL_TIMEOUT: Duration = Duration::from_secs(30);

/// WebSocket 握手超时。
///
/// `tokio_tungstenite::connect_async` 本身没有超时：内核端口已经监听了 TCP，
/// 但 WebSocket 升级被卡住（例如浏览器正在关停、或连接被别的进程抢了端口）时，
/// 它会一直等下去。这里必须自己加一道墙钟。
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// 事件广播缓冲区大小。
const EVENT_BUFFER: usize = 512;

type Responder = oneshot::Sender<std::result::Result<Value, String>>;
type PendingMap = Arc<Mutex<HashMap<u64, Responder>>>;

/// 一条 CDP WebSocket 连接。
pub struct CdpTransport {
    outgoing: mpsc::UnboundedSender<Message>,
    pending: PendingMap,
    events: broadcast::Sender<Value>,
    next_id: AtomicU64,
}

impl CdpTransport {
    /// 连接 `ws://127.0.0.1:<port>/devtools/browser/<id>`。
    pub async fn connect(ws_url: &str) -> Result<Self> {
        let (ws, _resp) =
            tokio::time::timeout(CONNECT_TIMEOUT, tokio_tungstenite::connect_async(ws_url))
                .await
                .map_err(|_| {
                    AbError::cdp(format!(
                        "连接 CDP WebSocket 超时（{}s 内未完成握手）: {ws_url}",
                        CONNECT_TIMEOUT.as_secs()
                    ))
                })?
                .map_err(|e| {
                    // connect_async 的错误里通常带不上 URL，这里补上，排查时才知道连的是谁。
                    AbError::cdp(format!("连接 CDP WebSocket 失败 ({ws_url}): {e}"))
                })?;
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
            let mut guard = reader_pending.lock().await;
            for (_, tx) in guard.drain() {
                let _ = tx.send(Err("CDP 连接已关闭".to_string()));
            }
        });

        Ok(Self {
            outgoing: out_tx,
            pending,
            events,
            next_id: AtomicU64::new(1),
        })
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

        let text = serde_json::to_string(&frame)?;
        if self.outgoing.send(Message::Text(text.into())).is_err() {
            self.pending.lock().await.remove(&id);
            return Err(AbError::cdp("CDP 发送通道已关闭"));
        }

        match tokio::time::timeout(CALL_TIMEOUT, rx).await {
            Ok(Ok(Ok(result))) => Ok(result),
            Ok(Ok(Err(msg))) => Err(AbError::cdp(format!("{method} 失败: {msg}"))),
            Ok(Err(_)) => Err(AbError::cdp(format!("{method} 的响应通道被丢弃"))),
            Err(_) => {
                self.pending.lock().await.remove(&id);
                Err(AbError::cdp(format!("{method} 超时")))
            }
        }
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
