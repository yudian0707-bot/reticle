//! 本地 HTTP 底座（axum）。只绑 `127.0.0.1`。
//!
//! S0/S1 只提供 `open / title / url / health` 四个端点；CLI 不走这条链路，
//! 它直接调 `ab-core`，这里是为 S4 的 MCP/HTTP 消费端预留的同一底座。

use std::net::SocketAddr;
use std::time::Instant;

use ab_core::error::AbError;
use ab_core::kernel::LaunchOptions;
use ab_core::space::Session;
use axum::extract::{Query, Request, State};
use axum::http::{header, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};

/// 服务配置。
#[derive(Debug, Clone)]
pub struct ServeConfig {
    /// 监听端口（默认 8787）
    pub port: u16,
    /// 可选 token；提供时除 `/health` 外都需要 `Authorization: Bearer <token>`
    pub token: Option<String>,
    /// 内核启动选项
    pub launch: LaunchOptions,
}

impl Default for ServeConfig {
    fn default() -> Self {
        Self {
            port: 8787,
            token: None,
            launch: LaunchOptions::default(),
        }
    }
}

#[derive(Clone)]
struct ApiState {
    token: Option<String>,
    started_at: Instant,
    launch: LaunchOptions,
}

/// 启动 HTTP 服务（阻塞直到进程退出或出错）。
pub async fn serve(cfg: ServeConfig) -> ab_core::Result<()> {
    let state = ApiState {
        token: cfg.token.clone(),
        started_at: Instant::now(),
        launch: cfg.launch.clone(),
    };
    let app = router(state);
    let addr = SocketAddr::from(([127, 0, 0, 1], cfg.port));
    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .map_err(|e| AbError::Other(format!("监听 {addr} 失败: {e}")))?;

    tracing::info!(
        %addr,
        auth = if cfg.token.is_some() { "token" } else { "none" },
        "HTTP 服务已启动"
    );
    axum::serve(listener, app)
        .await
        .map_err(|e| AbError::Other(format!("HTTP 服务异常退出: {e}")))
}

/// 构造路由。
fn router(state: ApiState) -> Router {
    Router::new()
        .route("/health", get(health))
        .route("/open", post(open))
        .route("/title", get(title))
        .route("/url", get(url))
        .with_state(state.clone())
        .layer(middleware::from_fn_with_state(state, auth))
}

/// token 鉴权中间件：`/health` 永远放行。
async fn auth(State(state): State<ApiState>, req: Request, next: Next) -> Response {
    let Some(expected) = state.token.as_deref() else {
        return next.run(req).await;
    };
    if req.uri().path() == "/health" {
        return next.run(req).await;
    }
    let presented = req
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .map(str::trim)
        .unwrap_or_default();
    if presented == expected {
        next.run(req).await
    } else {
        (
            StatusCode::UNAUTHORIZED,
            Json(json!({"ok": false, "error": "缺少或错误的 token"})),
        )
            .into_response()
    }
}

/// 把内部错误统一转成 JSON 响应。
fn error_response(err: AbError) -> Response {
    let status = match err {
        AbError::BadArg(_) => StatusCode::BAD_REQUEST,
        AbError::ElementNotFound(_) => StatusCode::NOT_FOUND,
        AbError::Kernel(_) => StatusCode::SERVICE_UNAVAILABLE,
        _ => StatusCode::INTERNAL_SERVER_ERROR,
    };
    (
        status,
        Json(json!({
            "ok": false,
            "error": err.to_string(),
            "kind": err.kind(),
            "exit_code": err.exit_code(),
        })),
    )
        .into_response()
}

async fn health(State(state): State<ApiState>) -> Json<Value> {
    Json(json!({
        "ok": true,
        "version": ab_core::VERSION,
        "uptime_ms": state.started_at.elapsed().as_millis() as u64,
    }))
}

#[derive(Debug, Deserialize)]
struct SpaceQuery {
    #[serde(default)]
    space: Option<String>,
}

#[derive(Debug, Deserialize)]
struct OpenRequest {
    url: String,
    #[serde(default)]
    space: Option<String>,
}

fn space_of(name: Option<String>) -> String {
    name.filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "default".to_string())
}

async fn open(State(state): State<ApiState>, Json(body): Json<OpenRequest>) -> Response {
    let space = space_of(body.space);
    match open_impl(&state, &space, &body.url).await {
        Ok(value) => Json(value).into_response(),
        Err(e) => error_response(e),
    }
}

async fn open_impl(state: &ApiState, space: &str, url: &str) -> ab_core::Result<Value> {
    let session = Session::open(space, &state.launch).await?;
    let target = ab_core::url::normalise(url);
    session.client.navigate(&target).await?;
    let title = session.client.current_title().await.unwrap_or_default();
    let final_url = session.client.current_url().await.unwrap_or_default();
    Ok(json!({
        "ok": true,
        "space": space,
        "url": final_url,
        "title": title,
        "kernel": { "pid": session.kernel.pid, "port": session.kernel.port, "reused": session.kernel.reused },
    }))
}

async fn title(State(state): State<ApiState>, Query(q): Query<SpaceQuery>) -> Response {
    let space = space_of(q.space);
    match query_page(&state, &space, true).await {
        Ok(value) => Json(value).into_response(),
        Err(e) => error_response(e),
    }
}

async fn url(State(state): State<ApiState>, Query(q): Query<SpaceQuery>) -> Response {
    let space = space_of(q.space);
    match query_page(&state, &space, false).await {
        Ok(value) => Json(value).into_response(),
        Err(e) => error_response(e),
    }
}

async fn query_page(state: &ApiState, space: &str, want_title: bool) -> ab_core::Result<Value> {
    let session = Session::open(space, &state.launch).await?;
    let page_url = session.client.current_url().await.unwrap_or_default();
    let page_title = session.client.current_title().await.unwrap_or_default();
    Ok(if want_title {
        json!({ "ok": true, "space": space, "url": page_url, "title": page_title })
    } else {
        json!({ "ok": true, "space": space, "url": page_url })
    })
}

/// 与 CLI 保持一致的最小 URL 归一化：补协议、把本地路径变成 file URL。
pub fn normalise_url(raw: &str) -> String {
    ab_core::url::normalise(raw)
}
