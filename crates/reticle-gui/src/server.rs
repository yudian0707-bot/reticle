//! GUI 本地服务：路由装配 + 会话鉴权（Host / Origin / token）+ 审批端点 + 后台任务。
//!
//! 安全模型（GUI 3.0）：
//! * 每个 GUI 会话生成随机 32-byte hex token：`GET /` 把 token 内联给同源前端并种
//!   `HttpOnly; SameSite=Strict` cookie；`/api/*` 与 `/ws` 必须带 `X-Reticle-Token`
//!   头、cookie 或 `?token=`；
//! * 所有请求的 `Host` 必须是 `127.0.0.1:<port>` 或 `localhost:<port>`（拦 DNS rebinding）；
//! * 带 `Origin` 的请求必须精确等于 `http://127.0.0.1:<port>` / `http://localhost:<port>`
//!   （跨站网页读不到截屏与事件流 → 403）；
//! * token 同时写入 `<control_dir>/gui.token`，供 `--no-window` 验收脚本读取。

use std::time::Duration;

use axum::extract::State;
use axum::http::{header, HeaderMap, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use reticle_core::control;
use serde_json::{json, Value};

use crate::hub::{arg_str, AppState, Shared};
use crate::{input, routes, ws};

/// 32 字节随机数 → 64 位小写 hex。
pub(crate) fn fresh_token() -> String {
    let mut buf = [0u8; 32];
    if getrandom::fill(&mut buf).is_err() {
        // 极端兜底：系统随机源不可用时退化为时间 + pid 混洗（仍保证非空）。
        let seed = reticle_core::paths::now_ms() ^ ((std::process::id() as u64) << 17);
        for (i, b) in buf.iter_mut().enumerate() {
            *b = (seed.rotate_left((i % 32) as u32) >> ((i % 8) * 8)) as u8
                ^ (i as u8).wrapping_mul(31);
        }
    }
    buf.iter().map(|b| format!("{b:02x}")).collect()
}

fn host_allowed(host: &str, port: u16) -> bool {
    let h = host.trim();
    h.eq_ignore_ascii_case(&format!("127.0.0.1:{port}"))
        || h.eq_ignore_ascii_case(&format!("localhost:{port}"))
}

fn origin_allowed(origin: &str, port: u16) -> bool {
    let o = origin.trim();
    o.eq_ignore_ascii_case(&format!("http://127.0.0.1:{port}"))
        || o.eq_ignore_ascii_case(&format!("http://localhost:{port}"))
}

fn cookie_token(headers: &HeaderMap) -> Option<String> {
    for v in headers.get_all(header::COOKIE).iter() {
        let raw = v.to_str().ok()?;
        for part in raw.split(';') {
            if let Some(tok) = part.trim().strip_prefix("reticle_session=") {
                return Some(tok.trim().to_string());
            }
        }
    }
    None
}

fn query_token(uri: &axum::http::Uri) -> Option<String> {
    let q = uri.query()?;
    for pair in q.split('&') {
        if let Some(tok) = pair.strip_prefix("token=") {
            return Some(tok.to_string());
        }
    }
    None
}

fn denied(code: StatusCode, msg: &str) -> Response {
    (code, Json(json!({"ok": false, "error": msg}))).into_response()
}

/// 全局守卫：Host 白名单 → `/` 放行 → Origin 精确匹配 → token 校验。
async fn guard(State(state): State<AppState>, req: axum::extract::Request, next: Next) -> Response {
    let headers = req.headers();
    let host = headers
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if !host_allowed(host, state.port) {
        return denied(StatusCode::FORBIDDEN, "host not allowed");
    }
    if req.uri().path() == "/" {
        return next.run(req).await;
    }
    if let Some(origin) = headers.get(header::ORIGIN).and_then(|v| v.to_str().ok()) {
        if !origin_allowed(origin, state.port) {
            return denied(StatusCode::FORBIDDEN, "origin not allowed");
        }
    }
    let want = &state.hub.token;
    let header_ok = headers
        .get("x-reticle-token")
        .and_then(|v| v.to_str().ok())
        .map(|t| t == want)
        .unwrap_or(false);
    let cookie_ok = cookie_token(headers).map(|t| &t == want).unwrap_or(false);
    let query_ok = query_token(req.uri()).map(|t| &t == want).unwrap_or(false);
    if !(header_ok || cookie_ok || query_ok) {
        return denied(StatusCode::UNAUTHORIZED, "missing or invalid token");
    }
    next.run(req).await
}

/// 阻塞在本地 HTTP 服务上；返回时表示服务退出。
pub fn serve(hub: Shared, port: u16, control_dir: std::path::PathBuf) -> reticle_core::Result<()> {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|e| reticle_core::AbError::other(format!("GUI HTTP 运行时启动失败: {e}")))?;

    // token 文件：`--no-window` 验收脚本从这里读 token（不打印到日志）。
    let token_path = control_dir.join("gui.token");
    let _ = std::fs::create_dir_all(&control_dir);
    if std::fs::write(&token_path, &hub.token).is_ok() {
        restrict_token_file(&token_path);
    }

    let state = AppState {
        hub: hub.clone(),
        control_dir: control_dir.clone(),
        port,
    };
    rt.block_on(async move {
        let app = Router::new()
            .route("/", get(routes::ui))
            .route("/api/state", get(routes::api_state))
            .route("/api/frame.jpg", get(routes::api_frame))
            .route("/api/switch", post(routes::api_switch))
            .route("/api/navigate", post(routes::api_navigate))
            .route(
                "/api/tabs",
                get(routes::api_tabs_list).post(routes::api_tabs),
            )
            .route("/api/inspect", post(routes::api_inspect))
            .route("/api/inspect/clear", post(routes::api_inspect_clear))
            .route("/api/flow/append", post(routes::api_flow_append))
            .route("/api/pause", post(routes::api_pause))
            .route("/api/ripple", post(routes::api_ripple))
            .route("/api/capture", post(crate::routes_probe::api_capture))
            .route("/api/probe", post(crate::routes_probe::api_probe))
            .route(
                "/api/screencast/restart",
                post(routes::api_screencast_restart),
            )
            .route("/api/input", post(input::api_input))
            .route("/api/click", post(input::api_click))
            .route("/api/typing", post(input::api_typing))
            .route("/api/approvals", get(api_approvals))
            .route("/api/approval", post(api_approval))
            .route("/api/approval-seen", post(api_approval_seen))
            .route("/ws", get(ws::ws))
            .layer(middleware::from_fn_with_state(state.clone(), guard))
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
        let beat_dir = control_dir.clone();
        tokio::spawn(async move {
            loop {
                if let Err(e) = control::heartbeat(&beat_dir) {
                    tracing::warn!("写心跳失败: {e}");
                }
                tokio::time::sleep(Duration::from_secs(2)).await;
            }
        });

        // 事件流：把 `spaces/<space>.events.jsonl` 的新条目广播给前端。
        let tail_hub = hub.clone();
        tokio::spawn(async move { ws::tail_events(tail_hub).await });

        axum::serve(listener, app)
            .await
            .map_err(|e| reticle_core::AbError::other(format!("GUI 服务退出: {e}")))?;
        Ok(())
    })
}

/// token 文件权限收紧：Windows 下用 icacls 去掉继承、只给当前用户；失败则忽略（文件在用户目录内）。
fn restrict_token_file(path: &std::path::Path) {
    #[cfg(windows)]
    {
        if let Ok(user) = std::env::var("USERNAME") {
            let p = path.to_string_lossy().to_string();
            let _ = std::process::Command::new("icacls")
                .args([&p, "/inheritance:r", "/grant:r"])
                .arg(format!("{user}:F"))
                .output();
        }
    }
    #[cfg(not(windows))]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
    }
}

async fn api_approval_seen(State(state): State<AppState>, Json(body): Json<Value>) -> Response {
    let id = arg_str(&body, "id").unwrap_or("").to_string();
    if id.is_empty() {
        return routes::bad_request("缺少 id");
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
