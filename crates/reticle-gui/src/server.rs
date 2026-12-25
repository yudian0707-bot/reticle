//! GUI 本地服务（v2.0）：给前端页面用的 HTTP/WS 接口。
//!
//! 端点（0.6.0 起）：
//! * `GET  /api/state`      → space/url/title/pid/spaces(含 mode/attached/pinned)/paused/frame_age/screencast_starts
//! * `GET  /api/frame.jpg`  → 最近一帧 JPEG（watch 只留最新一帧，不积压）
//! * `POST /api/switch`     → `{space}` 切换所监控的 Space（重开会话 + 重启推流）
//! * `POST /api/pause`      → `{paused}` 人工接管（写/删 `spaces/<space>.paused`）
//! * `POST /api/ripple`     → `{x,y,kind?}` 广播一次准星涟漪（前端画 300ms）
//! * `POST /api/input`      → 鼠标/键盘/滚轮/文本转发到 CDP
//! * `POST /api/click`      → `{x,y,button?}` 便捷点击（含右键）
//! * `GET  /api/approvals` / `POST /api/approval` / `POST /api/approval-seen` → 审批
//! * `GET  /ws`             → 帧（watch 最新）+ 日志 + 事件流（events.jsonl）+ 涟漪
//! * `GET  /`               → 前端页面

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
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
use reticle_core::kernel::LaunchOptions;
use reticle_core::space::Session;
use serde_json::{json, Value};
use tokio::sync::{broadcast, watch};

const UI_HTML: &str = include_str!("../ui/index.html");

/// 共享状态：当前 Space + 会话句柄 + 最新一帧（watch）+ 事件广播。
pub struct Hub {
    space: RwLock<String>,
    client: RwLock<Arc<CdpClient>>,
    pub launch: LaunchOptions,
    /// 只保最新一帧；`watch` 天然合并积压，慢消费者不会把 60MB 的帧堆在内存里。
    pub frame_tx: watch::Sender<Option<Arc<Vec<u8>>>>,
    /// 日志 / 审批 / 涟漪 / 观测事件（小消息）。
    pub events: broadcast::Sender<Value>,
    pub frame_at_ms: AtomicU64,
    pub frames_seen: AtomicU64,
    pub running: AtomicBool,
    pub approval_shown: Mutex<Option<String>>,
    /// `Page.startScreencast` 被调用过几次（验收：挂机时不许重复重启）。
    pub screencast_starts: AtomicU64,
    /// 递增表示「请重启推流」（切 Space / resize / 手动）。
    pub screencast_gen: AtomicU64,
}

impl Hub {
    pub fn new(
        space: String,
        client: CdpClient,
        launch: LaunchOptions,
        frame_tx: watch::Sender<Option<Arc<Vec<u8>>>>,
        events: broadcast::Sender<Value>,
    ) -> Arc<Self> {
        Arc::new(Self {
            space: RwLock::new(space),
            client: RwLock::new(Arc::new(client)),
            launch,
            frame_tx,
            events,
            frame_at_ms: AtomicU64::new(0),
            frames_seen: AtomicU64::new(0),
            running: AtomicBool::new(false),
            approval_shown: Mutex::new(None),
            screencast_starts: AtomicU64::new(0),
            screencast_gen: AtomicU64::new(0),
        })
    }

    pub fn space(&self) -> String {
        self.space
            .read()
            .map(|s| s.clone())
            .unwrap_or_else(|e| e.into_inner().clone())
    }

    pub fn client(&self) -> Arc<CdpClient> {
        self.client
            .read()
            .map(|c| c.clone())
            .unwrap_or_else(|e| e.into_inner().clone())
    }

    pub fn log(&self, text: impl Into<String>) {
        let text = text.into();
        tracing::info!("{text}");
        let _ = self.events.send(json!({"type": "log", "text": text}));
    }

    pub fn push_frame(&self, jpeg: Vec<u8>) {
        let bytes = jpeg.len();
        let arc = Arc::new(jpeg);
        // watch::Sender::send 在没有接收者时会失败；有 GUI/验收连着就够了，失败不影响推流。
        let _ = self.frame_tx.send(Some(arc));
        self.frame_at_ms
            .store(reticle_core::paths::now_ms(), Ordering::Relaxed);
        self.frames_seen.fetch_add(1, Ordering::Relaxed);
        let _ = bytes;
    }

    pub fn ripple(&self, x: f64, y: f64, kind: &str) {
        let _ = self.events.send(json!({
            "type": "ripple",
            "x": x,
            "y": y,
            "kind": kind,
        }));
    }

    pub fn restart_screencast(&self, reason: &str) {
        self.screencast_gen.fetch_add(1, Ordering::Relaxed);
        self.log(format!("重启推流（{reason}）"));
    }
}

type Shared = Arc<Hub>;

#[derive(Clone)]
struct AppState {
    hub: Shared,
    control_dir: std::path::PathBuf,
}

/// 阻塞在本地 HTTP 服务上；返回时表示服务退出。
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
            .route("/api/switch", post(api_switch))
            .route("/api/pause", post(api_pause))
            .route("/api/ripple", post(api_ripple))
            .route("/api/screencast/restart", post(api_screencast_restart))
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
            hub.space()
        ));

        // 心跳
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

        // 事件流：把 `spaces/<space>.events.jsonl` 的新条目广播给前端。
        let tail_hub = hub.clone();
        tokio::spawn(async move { tail_events(tail_hub).await });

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
    let client = hub.client();
    let space = hub.space();
    let url = client.current_url().await.unwrap_or_default();
    let title = client.current_title().await.unwrap_or_default();
    let spaces = reticle_core::space::SpaceState::list_all()
        .into_iter()
        .map(|s| {
            json!({
                "name": s.name,
                "mode": s.mode,
                "attached": s.is_attached(),
                "pinned": s.pinned,
                "pid": s.pid,
                "port": s.port,
                "alive": reticle_core::proc::pid_alive(s.pid),
            })
        })
        .collect::<Vec<_>>();
    let last = hub.frame_at_ms.load(Ordering::Relaxed);
    Json(json!({
        "ok": true,
        "space": space,
        "url": url,
        "title": title,
        "paused": reticle_core::pause::is_paused(&space),
        "pid": client.browser_process_id().await.unwrap_or(0),
        "port": port_of(&client),
        "spaces": spaces,
        "frames": hub.frames_seen.load(Ordering::Relaxed),
        "screencast_starts": hub.screencast_starts.load(Ordering::Relaxed),
        "approval_shown": hub.approval_shown.lock().ok().and_then(|v| v.clone()),
        "last_frame_ms": last,
        "frame_age_ms": if last == 0 { Value::Null } else { json!(reticle_core::paths::now_ms().saturating_sub(last)) },
    }))
}

fn port_of(client: &CdpClient) -> u16 {
    client
        .ws_url()
        .split("://")
        .nth(1)
        .and_then(|rest| rest.split('/').next())
        .and_then(|authority| authority.rsplit_once(':'))
        .and_then(|(_, port)| port.parse().ok())
        .unwrap_or(0)
}

async fn api_frame(State(state): State<AppState>) -> Response {
    let frame = state.hub.frame_tx.borrow().clone();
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

/// 切换所监控的 Space：重开会话 + 换 client + 重启推流。
async fn api_switch(State(state): State<AppState>, Json(body): Json<Value>) -> Response {
    let hub = &state.hub;
    let Some(space) = body.get("space").and_then(Value::as_str) else {
        return bad_request("缺少 space");
    };
    let space = space.to_string();
    let launch = hub.launch.clone();
    let session = match Session::open(&space, &launch).await {
        Ok(session) => session,
        Err(e) => return runtime_error(e),
    };
    let client =
        match CdpClient::connect_page(session.client.ws_url(), Some(session.client.target_id()))
            .await
        {
            Ok(client) => client,
            Err(e) => return runtime_error(e),
        };
    if let Ok(mut slot) = hub.space.write() {
        *slot = space.clone();
    }
    if let Ok(mut slot) = hub.client.write() {
        *slot = Arc::new(client);
    }
    hub.restart_screencast("切换 Space");
    hub.log(format!("已切换到 Space `{space}`"));
    let _ = hub.events.send(json!({"type": "space", "space": space}));
    Json(json!({"ok": true, "space": space})).into_response()
}

/// 人工接管：写/删 `spaces/<space>.paused`。
async fn api_pause(State(state): State<AppState>, Json(body): Json<Value>) -> Response {
    let hub = &state.hub;
    let paused = body.get("paused").and_then(Value::as_bool).unwrap_or(true);
    let space = body
        .get("space")
        .and_then(Value::as_str)
        .map(str::to_string)
        .unwrap_or_else(|| hub.space());
    match reticle_core::pause::set_paused(&space, paused) {
        Ok(()) => {
            hub.log(if paused {
                format!("人工接管：Space `{space}` 已暂停（agent 动作会等待交还）")
            } else {
                format!("已交还 Agent：Space `{space}`")
            });
            let _ = hub.events.send(json!({
                "type": "paused",
                "space": space,
                "paused": paused,
            }));
            Json(json!({"ok": true, "space": space, "paused": paused})).into_response()
        }
        Err(e) => runtime_error(reticle_core::AbError::other(format!("写暂停标记失败: {e}"))),
    }
}

async fn api_ripple(State(state): State<AppState>, Json(body): Json<Value>) -> Response {
    let x = arg_f64(&body, "x").unwrap_or(0.0);
    let y = arg_f64(&body, "y").unwrap_or(0.0);
    let kind = body.get("kind").and_then(Value::as_str).unwrap_or("click");
    state.hub.ripple(x, y, kind);
    Json(json!({"ok": true, "x": x, "y": y, "kind": kind})).into_response()
}

async fn api_screencast_restart(State(state): State<AppState>) -> Response {
    state.hub.restart_screencast("手动/resize");
    Json(json!({"ok": true})).into_response()
}

fn bad_request(message: &str) -> Response {
    (
        StatusCode::BAD_REQUEST,
        Json(json!({"ok": false, "error": message})),
    )
        .into_response()
}

fn runtime_error(e: reticle_core::AbError) -> Response {
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        Json(json!({"ok": false, "error": e.to_string()})),
    )
        .into_response()
}

/// 事件流：每秒读一次当前 Space 的 events.jsonl，把 `seq` 更大的新事件广播出去。
async fn tail_events(hub: Shared) {
    // 启动时先把「历史」的 seq 记下来（不灌进右栏），之后只推新事件。
    let mut last_seq: u64 = {
        let space = hub.space();
        reticle_core::events::read(&space, None, reticle_core::events::CAP)
            .unwrap_or_default()
            .iter()
            .filter_map(|e| e.get("seq").and_then(Value::as_u64))
            .max()
            .unwrap_or(0)
    };
    loop {
        let space = hub.space();
        if let Ok(events) = reticle_core::events::read(&space, None, reticle_core::events::CAP) {
            let fresh: Vec<&Value> = events
                .iter()
                .filter(|e| e.get("seq").and_then(Value::as_u64).unwrap_or(0) > last_seq)
                .collect();
            for event in fresh.iter().take(50) {
                if let Some(seq) = event.get("seq").and_then(Value::as_u64) {
                    last_seq = last_seq.max(seq);
                }
                let kind = event.get("kind").and_then(Value::as_str).unwrap_or("");
                let text = summarize_event(kind, event);
                let level = event.get("level").and_then(Value::as_str).unwrap_or("");
                let bad = (kind == "network" && event.get("error").is_some())
                    || (kind == "console" && level == "error")
                    || kind == "error";
                let _ = hub.events.send(json!({
                    "type": "event",
                    "kind": kind,
                    "bad": bad,
                    "text": text,
                }));
            }
        }
        tokio::time::sleep(Duration::from_millis(1000)).await;
    }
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

fn arg_i64(value: &Value, key: &str) -> Option<i64> {
    value.get(key).and_then(Value::as_i64)
}

fn arg_f64(value: &Value, key: &str) -> Option<f64> {
    value.get(key).and_then(Value::as_f64)
}

fn arg_str<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str)
}

async fn api_input(State(state): State<AppState>, Json(body): Json<Value>) -> Response {
    let hub = &state.hub;
    let client = hub.client();
    let kind = arg_str(&body, "type").unwrap_or("");
    let result = match kind {
        "mouse" => {
            let event = arg_str(&body, "event").unwrap_or("mouseMoved");
            let x = arg_f64(&body, "x").unwrap_or(0.0);
            let y = arg_f64(&body, "y").unwrap_or(0.0);
            let button = arg_str(&body, "button").unwrap_or("left");
            let buttons =
                arg_i64(&body, "buttons").unwrap_or(if event == "mousePressed" { 1 } else { 0 });
            let click_count =
                arg_i64(&body, "clickCount").unwrap_or(if event == "mouseMoved" { 0 } else { 1 });
            forward_mouse(&client, event, x, y, button, buttons, click_count).await
        }
        "wheel" => {
            let x = arg_f64(&body, "x").unwrap_or(0.0);
            let y = arg_f64(&body, "y").unwrap_or(0.0);
            let dx = arg_f64(&body, "deltaX").unwrap_or(0.0);
            let dy = arg_f64(&body, "deltaY").unwrap_or(0.0);
            client
                .page_call(
                    "Input.dispatchMouseEvent",
                    json!({
                        "type": "mouseWheel",
                        "x": x,
                        "y": y,
                        "deltaX": dx,
                        "deltaY": dy,
                        "pointerType": "mouse",
                    }),
                )
                .await
                .map(|_| ())
        }
        "key" => {
            let event = arg_str(&body, "event").unwrap_or("keyDown");
            let key = arg_str(&body, "key").unwrap_or("");
            let code = arg_str(&body, "code").unwrap_or(key);
            let text = arg_str(&body, "text").unwrap_or("");
            forward_key(&client, event, key, code, text, &body).await
        }
        "text" => {
            let text = arg_str(&body, "text").unwrap_or("");
            client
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
    let client = state.hub.client();
    let x = arg_f64(&body, "x").unwrap_or(0.0);
    let y = arg_f64(&body, "y").unwrap_or(0.0);
    let button = arg_str(&body, "button").unwrap_or("left");
    let click_count = arg_i64(&body, "click_count").unwrap_or(1);
    let buttons = if button == "right" { 2 } else { 1 };
    let mut errors = Vec::new();
    for (event, mask) in [
        ("mouseMoved", 0),
        ("mousePressed", buttons),
        ("mouseReleased", 0),
    ] {
        let params = json!({
            "type": event,
            "x": x,
            "y": y,
            "button": if event == "mouseMoved" { "none" } else { button },
            "buttons": mask,
            "clickCount": if event == "mouseMoved" { 0 } else { click_count },
            "pointerType": "mouse",
        });
        if let Err(e) = client.page_call("Input.dispatchMouseEvent", params).await {
            errors.push(format!("{event}: {e}"));
        }
    }
    if errors.is_empty() {
        state.hub.log(format!("GUI 点击 ({x:.0},{y:.0}) {button}"));
        state.hub.ripple(x, y, "click");
        Json(json!({"ok": true, "x": x, "y": y, "button": button})).into_response()
    } else {
        (
            StatusCode::BAD_REQUEST,
            Json(json!({"ok": false, "errors": errors})),
        )
            .into_response()
    }
}

async fn api_typing(State(state): State<AppState>, Json(body): Json<Value>) -> Response {
    let text = arg_str(&body, "text").unwrap_or("");
    match state
        .hub
        .client()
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

async fn api_approval_seen(State(state): State<AppState>, Json(body): Json<Value>) -> Response {
    let id = arg_str(&body, "id").unwrap_or("").to_string();
    if id.is_empty() {
        return bad_request("缺少 id");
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
    let id = arg_str(&body, "id").unwrap_or("");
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
    let mut frame_rx = state.hub.frame_tx.subscribe();
    let mut events = state.hub.events.subscribe();
    let hello = json!({
        "type": "hello",
        "space": state.hub.space(),
        "paused": reticle_core::pause::is_paused(&state.hub.space()),
    });
    if socket
        .send(Message::Text(hello.to_string().into()))
        .await
        .is_err()
    {
        return;
    }
    let initial = { frame_rx.borrow().clone() };
    if let Some(bytes) = initial {
        let data = base64::engine::general_purpose::STANDARD.encode(bytes.as_slice());
        let msg = json!({"type": "frame", "format": "jpeg", "data": data});
        if socket
            .send(Message::Text(msg.to_string().into()))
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
                    let data = base64::engine::general_purpose::STANDARD.encode(bytes.as_slice());
                    let msg = json!({"type": "frame", "format": "jpeg", "data": data});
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

/// 鼠标转发。`button` / `buttons` / `clickCount` 由调用方决定（支持右键）。
async fn forward_mouse(
    client: &CdpClient,
    event: &str,
    x: f64,
    y: f64,
    button: &str,
    buttons: i64,
    click_count: i64,
) -> reticle_core::Result<()> {
    let params = json!({
        "type": event,
        "x": x,
        "y": y,
        "button": if event == "mouseMoved" { "none" } else { button },
        "buttons": if event == "mouseMoved" { 0 } else { buttons },
        "clickCount": if event == "mouseMoved" { 0 } else { click_count },
        "pointerType": "mouse",
    });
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
