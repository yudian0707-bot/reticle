//! GUI 本地服务：给前端页面用的 HTTP/WS 接口。
//!
//! 为什么不是纯 tauri command：画面是**持续推流**（≥10 fps），tauri 的 IPC 适合
//! 命令/响应；改成「WebView 直接连 localhost WS」更简单，也让验收脚本能用同一个
//! 端点取帧、发输入（判据 1/2 的可复现性来自这里）。
//!
//! 端点：
//! * `GET  /api/state`      → `{space, url, title, kernel:{pid,port,version}, spaces:[…], fps, last_frame_ms}`
//! * `GET  /api/frame.jpg`  → 最近一帧 JPEG（与 WebSocket 推的是同一帧）
//! * `GET  /ws`             → WebSocket：推 `{"type":"frame","format":"jpeg","data":"<base64>"}`、
//!   `{"type":"log","text":…}`、`{"type":"approval", …}`
//! * `POST /api/input`      → `{type:"mouse"|"key"|"text", …}` 转发到 CDP `Input.dispatch*`
//! * `POST /api/click`      → `{x,y}` 便捷方式（press+release）
//! * `GET  /api/approvals`  → 待审批列表
//! * `POST /api/approval`   → `{id, approved}` 写回答复
//! * `GET  /`               → 前端页面（`ui/index.html`）

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::Engine as _;
use reticle_core::cdp::CdpClient;
use reticle_core::control;
use serde_json::{json, Value};
use tokio::sync::broadcast;

const UI_HTML: &str = include_str!("../ui/index.html");

/// 共享状态：会话句柄 + 最新一帧 + 事件广播。
pub struct Hub {
    pub space: String,
    pub client: Arc<CdpClient>,
    pub frame: std::sync::Mutex<Option<Arc<Vec<u8>>>>,
    pub frame_at_ms: AtomicU64,
    pub events: broadcast::Sender<Value>,
    pub frames_seen: AtomicU64,
    pub running: AtomicBool,
    /// 前端真正把弹窗画出来的那个请求 id（判据 3 要证明「弹窗出现」而不是只有服务端收到）
    pub approval_shown: std::sync::Mutex<Option<String>>,
}

impl Hub {
    pub fn log(&self, text: impl Into<String>) {
        let text = text.into();
        tracing::info!("{text}");
        let _ = self.events.send(json!({"type": "log", "text": text}));
    }

    pub fn push_frame(&self, jpeg: Vec<u8>) {
        let bytes = jpeg.len();
        let arc = Arc::new(jpeg);
        if let Ok(mut slot) = self.frame.lock() {
            *slot = Some(arc.clone());
        }
        self.frame_at_ms
            .store(reticle_core::paths::now_ms(), Ordering::Relaxed);
        self.frames_seen.fetch_add(1, Ordering::Relaxed);
        let data = base64::engine::general_purpose::STANDARD.encode(arc.as_slice());
        let _ = self.events.send(json!({
            "type": "frame",
            "format": "jpeg",
            "bytes": bytes,
            "data": data,
        }));
    }
}

type Shared = Arc<Hub>;

#[derive(Clone)]
struct AppState {
    hub: Shared,
    control_dir: std::path::PathBuf,
}

/// 建好 Hub（连 Space）并阻塞在本地 HTTP 服务上；返回时表示服务退出。
pub fn serve(hub: Shared, port: u16, control_dir: std::path::PathBuf) -> reticle_core::Result<()> {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|e| reticle_core::AbError::other(format!("GUI HTTP 运行时启动失败: {e}")))?;

    let state = AppState {
        hub: hub.clone(),
        control_dir: control_dir.clone(),
    };
    rt.block_on(async move {
        let app = Router::new()
            .route("/", get(ui))
            .route("/api/state", get(api_state))
            .route("/api/frame.jpg", get(api_frame))
            .route("/api/input", post(api_input))
            .route("/api/click", post(api_click))
            .route("/api/typing", post(api_typing))
            .route("/api/approvals", get(api_approvals))
            .route("/api/approval", post(api_approval))
            .route("/api/approval-seen", post(api_approval_seen))
            .route("/ws", get(ws))
            .with_state(state.clone());

        let listener = tokio::net::TcpListener::bind(("127.0.0.1", port))
            .await
            .map_err(|e| {
                reticle_core::AbError::other(format!("GUI 绑定 127.0.0.1:{port} 失败: {e}"))
            })?;
        hub.log(format!(
            "GUI 服务: http://127.0.0.1:{port}  (Space: {})",
            hub.space
        ));

        // 心跳 + 审批轮询
        let beat_hub = hub.clone();
        let beat_dir = control_dir.clone();
        tokio::spawn(async move {
            loop {
                if let Err(e) = control::heartbeat(&beat_dir) {
                    tracing::warn!("写心跳失败: {e}");
                }
                beat_hub.running.store(true, Ordering::Relaxed);
                tokio::time::sleep(Duration::from_secs(2)).await;
            }
        });

        axum::serve(listener, app)
            .await
            .map_err(|e| reticle_core::AbError::other(format!("GUI 服务退出: {e}")))?;
        Ok(())
    })
}

async fn ui() -> Html<&'static str> {
    Html(UI_HTML)
}

async fn api_state(State(state): State<AppState>) -> Json<Value> {
    let hub = &state.hub;
    let url = hub.client.current_url().await.unwrap_or_default();
    let title = hub.client.current_title().await.unwrap_or_default();
    let spaces = reticle_core::space::SpaceState::list_all()
        .into_iter()
        .map(|s| {
            json!({
                "name": s.name,
                "pid": s.pid,
                "port": s.port,
                "alive": reticle_core::proc::pid_alive(s.pid),
            })
        })
        .collect::<Vec<_>>();
    let last = hub.frame_at_ms.load(Ordering::Relaxed);
    Json(json!({
        "ok": true,
        "space": hub.space,
        "url": url,
        "title": title,
        "kernel": {"pid": hub_client_pid(hub).await, "port": port_of(hub)},
        "spaces": spaces,
        "frames": hub.frames_seen.load(Ordering::Relaxed),
        "approval_shown": hub.approval_shown.lock().ok().and_then(|v| v.clone()),
        "last_frame_ms": last,
        "frame_age_ms": if last == 0 { Value::Null } else { json!(reticle_core::paths::now_ms().saturating_sub(last)) },
    }))
}

fn port_of(hub: &Arc<Hub>) -> u16 {
    // ws_url 形如 ws://127.0.0.1:9231/devtools/browser/…
    hub.client
        .ws_url()
        .split("://")
        .nth(1)
        .and_then(|rest| rest.split('/').next())
        .and_then(|authority| authority.rsplit_once(':'))
        .and_then(|(_, port)| port.parse().ok())
        .unwrap_or(0)
}

async fn hub_client_pid(hub: &Arc<Hub>) -> u32 {
    hub.client.browser_process_id().await.unwrap_or(0)
}

async fn api_frame(State(state): State<AppState>) -> Response {
    let frame = state.hub.frame.lock().ok().and_then(|f| f.clone());
    match frame {
        Some(bytes) => (
            StatusCode::OK,
            [
                ("content-type", "image/jpeg"),
                ("cache-control", "no-store"),
            ],
            bytes.as_ref().clone(),
        )
            .into_response(),
        None => (StatusCode::NO_CONTENT, "no frame yet").into_response(),
    }
}

fn arg_i64(value: &Value, key: &str) -> Option<i64> {
    value.get(key).and_then(Value::as_i64)
}

fn arg_f64(value: &Value, key: &str) -> Option<f64> {
    value.get(key).and_then(Value::as_f64)
}

async fn api_input(State(state): State<AppState>, Json(body): Json<Value>) -> Response {
    let hub = &state.hub;
    let kind = body.get("type").and_then(Value::as_str).unwrap_or("");
    let result = match kind {
        "mouse" => {
            let event = body
                .get("event")
                .and_then(Value::as_str)
                .unwrap_or("mouseMoved");
            let x = arg_f64(&body, "x").unwrap_or(0.0);
            let y = arg_f64(&body, "y").unwrap_or(0.0);
            forward_mouse(&hub.client, event, x, y).await
        }
        "key" => {
            let event = body
                .get("event")
                .and_then(Value::as_str)
                .unwrap_or("keyDown");
            let key = body.get("key").and_then(Value::as_str).unwrap_or("");
            let code = body.get("code").and_then(Value::as_str).unwrap_or(key);
            let text = body.get("text").and_then(Value::as_str).unwrap_or("");
            forward_key(&hub.client, event, key, code, text, &body).await
        }
        "text" => {
            let text = body.get("text").and_then(Value::as_str).unwrap_or("");
            hub.client
                .page_call("Input.insertText", json!({"text": text}))
                .await
                .map(|_| ())
        }
        other => Err(reticle_core::AbError::BadArg(format!(
            "未知输入类型: {other}"
        ))),
    };
    match result {
        Ok(_) => Json(json!({"ok": true})).into_response(),
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(json!({"ok": false, "error": e.to_string()})),
        )
            .into_response(),
    }
}

async fn api_click(State(state): State<AppState>, Json(body): Json<Value>) -> Response {
    let x = arg_f64(&body, "x").unwrap_or(0.0);
    let y = arg_f64(&body, "y").unwrap_or(0.0);
    let click_count = arg_i64(&body, "click_count").unwrap_or(1);
    let mut errors = Vec::new();
    for (event, buttons) in [("mouseMoved", 0), ("mousePressed", 1), ("mouseReleased", 0)] {
        let params = json!({
            "type": event,
            "x": x,
            "y": y,
            "button": if event == "mouseMoved" { "none" } else { "left" },
            "buttons": buttons,
            "clickCount": if event == "mouseMoved" { 0 } else { click_count },
            "pointerType": "mouse",
        });
        if let Err(e) = state
            .hub
            .client
            .page_call("Input.dispatchMouseEvent", params)
            .await
        {
            errors.push(format!("{event}: {e}"));
        }
    }
    if errors.is_empty() {
        state.hub.log(format!("GUI 点击 ({x:.0},{y:.0})"));
        Json(json!({"ok": true, "x": x, "y": y})).into_response()
    } else {
        (
            StatusCode::BAD_REQUEST,
            Json(json!({"ok": false, "errors": errors})),
        )
            .into_response()
    }
}

async fn api_typing(State(state): State<AppState>, Json(body): Json<Value>) -> Response {
    let text = body.get("text").and_then(Value::as_str).unwrap_or("");
    match state
        .hub
        .client
        .page_call("Input.insertText", json!({"text": text}))
        .await
    {
        Ok(_) => {
            state
                .hub
                .log(format!("GUI 输入 {} 个字符", text.chars().count()));
            Json(json!({"ok": true, "len": text.chars().count()})).into_response()
        }
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(json!({"ok": false, "error": e.to_string()})),
        )
            .into_response(),
    }
}

/// 前端弹窗渲染完成后回调一次；验收据此确认「弹窗真的出现了」。
async fn api_approval_seen(State(state): State<AppState>, Json(body): Json<Value>) -> Response {
    let id = body
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    if id.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"ok": false, "error": "缺少 id"})),
        )
            .into_response();
    }
    if let Ok(mut slot) = state.hub.approval_shown.lock() {
        *slot = Some(id.clone());
    }
    state.hub.log(format!("审批弹窗已显示: {id}"));
    Json(json!({"ok": true, "id": id})).into_response()
}

async fn api_approvals(State(state): State<AppState>) -> Json<Value> {
    let list = control::pending(&state.control_dir);
    Json(json!({"ok": true, "pending": list}))
}

async fn api_approval(State(state): State<AppState>, Json(body): Json<Value>) -> Response {
    let id = body.get("id").and_then(Value::as_str).unwrap_or("");
    let approved = body
        .get("approved")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let list = control::pending(&state.control_dir);
    let Some(request) = list.iter().find(|r| r.id == id) else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({"ok": false, "error": "没有这个待审批请求"})),
        )
            .into_response();
    };
    match control::answer(&state.control_dir, request, approved, "gui") {
        Ok(_) => {
            state.hub.log(format!(
                "审批 {}: {}（{}）",
                if approved { "批准" } else { "拒绝" },
                request.target,
                request.space
            ));
            Json(json!({"ok": true, "id": id, "approved": approved})).into_response()
        }
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"ok": false, "error": e.to_string()})),
        )
            .into_response(),
    }
}

async fn ws(State(state): State<AppState>, upgrade: WebSocketUpgrade) -> Response {
    upgrade.on_upgrade(move |socket| ws_loop(state, socket))
}

async fn ws_loop(state: AppState, mut socket: WebSocket) {
    let mut rx = state.hub.events.subscribe();
    // 连上先补发当前状态 + 最近一帧，避免前端等下一次推流。
    let hello = json!({"type": "hello", "space": state.hub.space, "port": 0});
    let _ = socket.send(Message::Text(hello.to_string().into())).await;
    if let Some(bytes) = state.hub.frame.lock().ok().and_then(|f| f.clone()) {
        let data = base64::engine::general_purpose::STANDARD.encode(bytes.as_slice());
        let msg = json!({"type": "frame", "format": "jpeg", "data": data});
        let _ = socket.send(Message::Text(msg.to_string().into())).await;
    }
    loop {
        tokio::select! {
            event = rx.recv() => match event {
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

/// 鼠标转发。`clickCount` / `button` 由调用方决定。
async fn forward_mouse(
    client: &CdpClient,
    event: &str,
    x: f64,
    y: f64,
) -> reticle_core::Result<()> {
    let is_button = event == "mousePressed" || event == "mouseReleased";
    let mut params = json!({
        "type": event,
        "x": x,
        "y": y,
        "button": if is_button { "left" } else { "none" },
        "buttons": if event == "mousePressed" { 1 } else { 0 },
        "clickCount": if is_button { 1 } else { 0 },
        "pointerType": "mouse",
    });
    if let Some(modifiers) = params.get_mut("modifiers") {
        *modifiers = json!(0);
    }
    client.page_call("Input.dispatchMouseEvent", params).await?;
    Ok(())
}

/// 键盘转发：前端用的是 DOM `KeyboardEvent.key/code`，直接映射到 CDP 字段。
async fn forward_key(
    client: &CdpClient,
    event: &str,
    key: &str,
    code: &str,
    text: &str,
    body: &Value,
) -> reticle_core::Result<()> {
    let mut params = json!({
        "type": event,
        "key": key,
        "code": code,
        "windowsVirtualKeyCode": arg_i64(body, "windowsVirtualKeyCode").unwrap_or(0),
        "nativeVirtualKeyCode": arg_i64(body, "nativeVirtualKeyCode").unwrap_or(0),
    });
    if !text.is_empty() {
        params["text"] = json!(text);
    }
    if let Some(mods) = arg_i64(body, "modifiers") {
        params["modifiers"] = json!(mods);
    }
    client.page_call("Input.dispatchKeyEvent", params).await?;
    Ok(())
}
