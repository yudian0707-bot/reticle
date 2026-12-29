//! WebSocket 推送（帧 watch 最新 + 日志/事件/涟漪）与 events.jsonl 尾随。

use std::time::Duration;

use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::State;
use axum::response::Response;
use base64::Engine as _;
use serde_json::{json, Value};
use tokio::sync::broadcast;

use crate::hub::{AppState, Hub, Shared};

pub(crate) async fn ws(State(state): State<AppState>, upgrade: WebSocketUpgrade) -> Response {
    upgrade.on_upgrade(move |socket| ws_loop(state, socket))
}

/// 一帧 WS 消息：JPEG base64 + 当前视口（deviceWidth/Height）元数据。
pub(crate) fn frame_msg(hub: &Hub, bytes: &[u8]) -> Value {
    let data = base64::engine::general_purpose::STANDARD.encode(bytes);
    let mut msg = json!({"type": "frame", "format": "jpeg", "data": data});
    if let Some((w, h)) = hub.viewport_pair() {
        msg["vw"] = json!(w);
        msg["vh"] = json!(h);
    }
    msg
}

async fn ws_loop(state: AppState, mut socket: WebSocket) {
    let mut frame_rx = state.hub.frame_tx.subscribe();
    let mut events = state.hub.events.subscribe();
    let hello = json!({
        "type": "hello",
        "space": state.hub.space(),
        "paused": reticle_core::pause::is_paused(&state.hub.space()),
        "viewport": state.hub.viewport_json(),
    });
    if socket
        .send(Message::Text(hello.to_string().into()))
        .await
        .is_err()
    {
        return;
    }
    // 连接时补发最近的历史事件：右栏不该只在「连上之后」才有内容，重连也不丢上下文。
    if let Ok(past) = reticle_core::events::read(&state.hub.space(), None, 200) {
        for event in past {
            if socket
                .send(Message::Text(
                    event_message(&state.hub.space(), &event).to_string().into(),
                ))
                .await
                .is_err()
            {
                return;
            }
        }
    }
    let initial = { frame_rx.borrow().clone() };
    if let Some(bytes) = initial {
        if socket
            .send(Message::Text(
                frame_msg(&state.hub, &bytes).to_string().into(),
            ))
            .await
            .is_err()
        {
            return;
        }
    }
    loop {
        tokio::select! {
            changed = frame_rx.changed() => {
                if changed.is_err() {
                    break;
                }
                let frame = {
                    let guard = frame_rx.borrow_and_update();
                    guard.clone()
                };
                if let Some(bytes) = frame {
                    let msg = frame_msg(&state.hub, &bytes);
                    if socket.send(Message::Text(msg.to_string().into())).await.is_err() {
                        break;
                    }
                }
            }
            event = events.recv() => match event {
                Ok(value) => {
                    if socket.send(Message::Text(value.to_string().into())).await.is_err() {
                        break;
                    }
                }
                Err(broadcast::error::RecvError::Lagged(_)) => {}
                Err(_) => break,
            },
            incoming = socket.recv() => match incoming {
                Some(Ok(Message::Close(_))) | None => break,
                Some(Err(_)) => break,
                Some(Ok(_)) => {}
            },
        }
    }
}

fn max_seq_of(space: &str) -> u64 {
    reticle_core::events::read(space, None, reticle_core::events::CAP)
        .unwrap_or_default()
        .iter()
        .filter_map(|e| e.get("seq").and_then(Value::as_u64))
        .max()
        .unwrap_or(0)
}

/// 事件流：每秒读一次当前 Space 的 events.jsonl，把 `seq` 更大的新事件广播出去。
pub(crate) async fn tail_events(hub: Shared) {
    // 启动时先把「历史」的 seq 记下来（不灌进右栏），之后只推新事件。
    let mut last_seq = max_seq_of(&hub.space());
    let mut tail_space = hub.space();
    loop {
        let space = hub.space();
        if space != tail_space {
            // 切 Space：事件文件换了，seq 各自从 1 开始；重置到新文件当前最大 seq。
            tail_space = space.clone();
            last_seq = max_seq_of(&space);
        }
        if let Ok(events) = reticle_core::events::read(&space, None, reticle_core::events::CAP) {
            let max_now = events
                .iter()
                .filter_map(|e| e.get("seq").and_then(Value::as_u64))
                .max()
                .unwrap_or(0);
            if max_now < last_seq {
                // 文件被清空 / 重建（如 `network --clear`）：不重置的话事件流会永久停摆。
                last_seq = 0;
            }
            let fresh: Vec<&Value> = events
                .iter()
                .filter(|e| e.get("seq").and_then(Value::as_u64).unwrap_or(0) > last_seq)
                .collect();
            for event in fresh.iter().take(50) {
                if let Some(seq) = event.get("seq").and_then(Value::as_u64) {
                    last_seq = last_seq.max(seq);
                }
                let _ = hub.events.send(event_message(&space, event));
            }
        }
        tokio::time::sleep(Duration::from_millis(1000)).await;
    }
}

/// 把一条 `events.jsonl` 记录翻译成前端事件消息（网络行带 method/url/status/ms）。
fn event_message(space: &str, event: &Value) -> Value {
    let kind = event.get("kind").and_then(Value::as_str).unwrap_or("");
    let text = summarize_event(kind, event);
    let level = event.get("level").and_then(Value::as_str).unwrap_or("");
    let status = event.get("status").and_then(Value::as_u64);
    let bad = (kind == "network"
        && (event.get("error").is_some() || status.map(|s| s >= 400).unwrap_or(false)))
        || (kind == "console" && level == "error")
        || kind == "error";
    let mut msg = json!({
        "type": "event",
        "kind": kind,
        "bad": bad,
        "text": text,
        "seq": event.get("seq").cloned().unwrap_or(Value::Null),
        "ts": event.get("ts").cloned().unwrap_or(Value::Null),
        "space": space,
    });
    if kind == "network" {
        if let Some(m) = event.get("method").and_then(Value::as_str) {
            msg["method"] = json!(m);
        }
        if let Some(u) = event.get("url").and_then(Value::as_str) {
            msg["url"] = json!(u);
        }
        if let Some(s) = event.get("status").and_then(Value::as_u64) {
            msg["status"] = json!(s);
        }
        if let Some(ms) = event.get("ms").and_then(Value::as_u64) {
            msg["ms"] = json!(ms);
        }
    }
    msg
}

fn summarize_event(kind: &str, e: &Value) -> String {
    match kind {
        "network" => {
            let method = e.get("method").and_then(Value::as_str).unwrap_or("");
            let url = e.get("url").and_then(Value::as_str).unwrap_or("");
            let status = e.get("status").and_then(Value::as_u64);
            let error = e.get("error").and_then(Value::as_str);
            match (status, error) {
                (Some(s), _) => format!("{method} {url} → {s}"),
                (_, Some(err)) => format!("{method} {url} 失败: {err}"),
                _ => format!("{method} {url}"),
            }
        }
        "console" => {
            let level = e.get("level").and_then(Value::as_str).unwrap_or("log");
            let text = e.get("text").and_then(Value::as_str).unwrap_or("");
            format!("console.{level}: {text}")
        }
        "error" => {
            let text = e
                .get("message")
                .or_else(|| e.get("text"))
                .and_then(Value::as_str)
                .unwrap_or("页面异常");
            format!("page error: {text}")
        }
        _ => e.to_string(),
    }
}
