//! 本地 HTTP 底座（axum）。只绑 `127.0.0.1`。
//!
//! 两个角色：
//! - S0/S1 起就有的 `open / title / url / health`（给外部 HTTP 消费端）；
//! - **常驻 serve 快速通道**（`/cmd/<op>`）：每个 Space 在进程内持有一条 CDP 长连接，
//!   CLI 命中时只做一次本机 HTTP 往返，省掉「冷启动 + 连接 + 等稳定」。
//!   命令实现与 CLI 直连共用 [`reticle_core::agent::cmd`]，输出字节由结构保证一致。
//!
//! 发现文件：`<RETICLE_HOME>/serve.json`，CLI 读它拿端口 / token / pid。

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::extract::{Path as AxumPath, Query, Request, State};
use axum::http::{header, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use reticle_core::action::Approval;
use reticle_core::agent::cmd::{self, Op};
use reticle_core::agent::Policy;
use reticle_core::error::AbError;
use reticle_core::kernel::LaunchOptions;
use reticle_core::paths;
use reticle_core::space::Session;
use serde::Deserialize;
use serde_json::{json, Value};

/// 空闲多久释放某个 Space 的缓存连接（秒）；`RETICLE_SERVE_TTL_SECS` 可覆盖。
const DEFAULT_SERVE_TTL_SECS: u64 = 300;

fn serve_ttl() -> Duration {
    let secs = std::env::var("RETICLE_SERVE_TTL_SECS")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .filter(|v| *v > 0)
        .unwrap_or(DEFAULT_SERVE_TTL_SECS);
    Duration::from_secs(secs)
}

/// 服务配置。
#[derive(Debug, Clone)]
pub struct ServeConfig {
    /// 监听端口（默认 8787；0 = 由系统分配）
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

/// 一个 Space 的缓存会话。`last_used` 用毫秒时间戳（原子），TTL 扫描读它。
struct CachedSession {
    sess: Arc<tokio::sync::Mutex<Session>>,
    last_used_ms: Arc<AtomicU64>,
}

impl CachedSession {
    fn touch(&self) {
        self.last_used_ms.store(paths::now_ms(), Ordering::Relaxed);
    }
}

#[derive(Clone)]
struct ApiState {
    token: Option<String>,
    started_at: Instant,
    launch: LaunchOptions,
    sessions: Arc<Mutex<HashMap<String, CachedSession>>>,
    ttl: Duration,
}

/// 发现文件内容（CLI 读取）。
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ServeInfo {
    pub port: u16,
    pub token: Option<String>,
    pub pid: u32,
    pub version: String,
    pub started_at_ms: u64,
    /// 数据根目录，防止读到别的实例的 serve.json。
    pub home: String,
}

fn info_path() -> std::path::PathBuf {
    paths::root_dir().join("serve.json")
}

fn write_info(info: &ServeInfo) -> reticle_core::Result<()> {
    paths::ensure_dir(&paths::root_dir())?;
    let path = info_path();
    let tmp = path.with_extension("json.tmp");
    let text = serde_json::to_string_pretty(info)?;
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, &path)?;
    Ok(())
}

/// 启动 HTTP 服务（阻塞直到进程退出或出错）。
pub async fn serve(cfg: ServeConfig) -> reticle_core::Result<()> {
    let state = ApiState {
        token: cfg.token.clone(),
        started_at: Instant::now(),
        launch: cfg.launch.clone(),
        sessions: Arc::new(Mutex::new(HashMap::new())),
        ttl: serve_ttl(),
    };
    let app = router(state.clone());
    let addr = SocketAddr::from(([127, 0, 0, 1], cfg.port));
    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .map_err(|e| AbError::Other(format!("监听 {addr} 失败: {e}")))?;
    let bound = listener
        .local_addr()
        .map_err(|e| AbError::Other(format!("获取本地端口失败: {e}")))?;

    let info = ServeInfo {
        port: bound.port(),
        token: cfg.token.clone(),
        pid: std::process::id(),
        version: reticle_core::VERSION.to_string(),
        started_at_ms: paths::now_ms(),
        home: paths::root_dir().display().to_string(),
    };
    if let Err(e) = write_info(&info) {
        tracing::warn!(error = %e, "写 serve.json 失败：CLI 将不会走快速通道");
    }

    spawn_ttl_sweeper(state.clone());

    tracing::info!(
        %bound,
        auth = if cfg.token.is_some() { "token" } else { "none" },
        info = %info_path().display(),
        "HTTP 服务已启动（/cmd 快速通道就绪）"
    );
    let result = axum::serve(listener, app)
        .await
        .map_err(|e| AbError::Other(format!("HTTP 服务异常退出: {e}")));
    // 正常退出时把发现文件清掉（崩溃退出靠 pid 存活校验兜底）。
    let _ = std::fs::remove_file(info_path());
    result
}

/// 后台清扫：空闲超过 TTL 的 Space 释放 CDP 连接（内核进程不动，交给 reaper）。
fn spawn_ttl_sweeper(state: ApiState) {
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_secs(5));
        loop {
            tick.tick().await;
            let now = paths::now_ms();
            let ttl_ms = state.ttl.as_millis() as u64;
            let mut map = match state.sessions.lock() {
                Ok(m) => m,
                Err(e) => e.into_inner(),
            };
            let stale: Vec<String> = map
                .iter()
                .filter(|(_, c)| {
                    now.saturating_sub(c.last_used_ms.load(Ordering::Relaxed)) >= ttl_ms
                })
                .map(|(k, _)| k.clone())
                .collect();
            for name in &stale {
                map.remove(name);
                tracing::info!(space = %name, ttl_s = state.ttl.as_secs(), "缓存会话空闲超时，已释放 CDP 连接");
            }
        }
    });
}

/// 构造路由。
fn router(state: ApiState) -> Router {
    Router::new()
        .route("/health", get(health))
        .route("/open", post(open))
        .route("/title", get(title))
        .route("/url", get(url))
        .route("/cmd/{op}", post(cmd_route))
        .route("/space/close", post(space_close))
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
    let cached = state.sessions.lock().map(|m| m.len()).unwrap_or_default();
    Json(json!({
        "ok": true,
        "version": reticle_core::VERSION,
        "uptime_ms": state.started_at.elapsed().as_millis() as u64,
        "cached_spaces": cached,
        "pid": std::process::id(),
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

#[derive(Debug, Deserialize)]
struct CloseRequest {
    space: String,
}

fn space_of(name: Option<String>) -> String {
    name.filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "default".to_string())
}

/// `/cmd/<op>` 请求体：CLI 把自己那份参数原样带过来。
#[derive(Debug, Deserialize)]
struct CmdRequest {
    #[serde(default)]
    space: Option<String>,
    /// 域名 allowlist（CLI 的 `--allow-domain` / `--allowlist` 展开后的结果）
    #[serde(default)]
    allow: Vec<String>,
    /// CLI 的 `--approve`
    #[serde(default)]
    approve: Option<String>,
    /// 输出是否按 `--json` 渲染
    #[serde(default)]
    json: bool,
    /// CLI 的 `--observe`：动作后附带页面观测
    #[serde(default)]
    observe: bool,
    /// 命令本身（serde tag = "op"）
    op: Op,
}

/// `/cmd/{op}?raw=1` 的查询参数。
///
/// 为什么要有 raw：调用方（比如 Alma 自己的 `ab` 脚本）不需要 {ok,stdout,exit_code}
/// 这层信封，也不想为此启动一个 JSON 解析器（Windows 上 python 冷启动 250-300ms，
/// 比浏览器本身还慢）。raw=1 时直接吐命令的正文，HTTP 状态码就是退出码语义。
#[derive(Debug, Deserialize)]
struct RawQuery {
    #[serde(default)]
    raw: Option<String>,
}

async fn cmd_route(
    State(state): State<ApiState>,
    AxumPath(name): AxumPath<String>,
    Query(q): Query<RawQuery>,
    Json(body): Json<CmdRequest>,
) -> Response {
    let raw = matches!(q.raw.as_deref(), Some("1") | Some("true"));
    // raw 模式下正文就是给人/脚本直接读的，所以强制走人类可读渲染（不走 --json）
    let want_json = body.json && !raw;
    let fail = |err: AbError| -> Response {
        if raw {
            let status = match err {
                AbError::BadArg(_) => StatusCode::BAD_REQUEST,
                AbError::ElementNotFound(_) => StatusCode::NOT_FOUND,
                AbError::Kernel(_) => StatusCode::SERVICE_UNAVAILABLE,
                _ => StatusCode::INTERNAL_SERVER_ERROR,
            };
            let body = format!("{}: {}\n", err.kind(), err);
            (
                status,
                [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
                body,
            )
                .into_response()
        } else {
            error_response(err)
        }
    };
    let space = space_of(body.space);
    let started = Instant::now();
    if name != body.op.name() {
        return fail(AbError::BadArg(format!(
            "路由 /cmd/{name} 与请求体 op={} 不一致",
            body.op.name()
        )));
    }
    let policy = Policy::new(body.allow).with_observe(body.observe);
    let approval = match Approval::from_flag(body.approve.as_deref().unwrap_or("")) {
        Ok(a) => a,
        Err(e) => return fail(e),
    };

    if let Err(e) = cmd::precheck(&policy, &body.op) {
        return fail(e);
    }
    let reply = match run_cached(&state, &space, &policy, approval, body.op).await {
        Ok(r) => r,
        Err(e) => return fail(e),
    };
    let elapsed_ms = started.elapsed().as_millis() as u64;
    tracing::info!(
        target: "ab.serve",
        evt = "serve_cmd",
        cmd = %name,
        space = %space,
        elapsed_ms,
        "serve 命令完成"
    );
    if raw {
        let mut text = reply.render(want_json);
        if !text.ends_with('\n') {
            text.push('\n');
        }
        return (
            StatusCode::OK,
            [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
            text,
        )
            .into_response();
    }
    Json(json!({
        "ok": true,
        "stdout": reply.render(want_json),
        "exit_code": 0,
        "elapsed_ms": elapsed_ms,
    }))
    .into_response()
}

/// 取（必要时新建）缓存会话并执行命令；CDP/内核层报错时丢弃缓存重开一次
/// （内核可能被 TTL reaper 关掉了，旧连接是死链）。
async fn run_cached(
    state: &ApiState,
    space: &str,
    policy: &Policy,
    approval: Approval,
    op: Op,
) -> reticle_core::Result<cmd::Reply> {
    // dialog 的特殊情况：缓存会话在就用它（它早就 enable 过 Page，浏览器才把弹框交给它）；
    // 没有缓存会话时**不要为 dialog 新建** —— 弹框开着时 `Session::open` 里的
    // `Page.enable` 会卡满 20 s，轻量通道反而几十毫秒给出明确错误。
    if matches!(op, Op::Dialog { .. }) && !has_cached(state, space) {
        return cmd::exec_dialog_light(space, &op).await;
    }
    let sideless = !op.has_side_effect();
    let name = op.name();
    let entry = session_for(state, space).await?;
    let mut guard = entry.sess.lock().await;
    match cmd::exec(&mut guard, space, policy, approval, op.clone()).await {
        Ok(reply) => Ok(reply),
        Err(e) if sideless && is_stale(&e) => {
            tracing::warn!(space = %space, cmd = %name, error = %e, "缓存连接失效，重开一次");
            drop(guard);
            invalidate(state, space);
            let entry = session_for(state, space).await?;
            let mut guard = entry.sess.lock().await;
            cmd::exec(&mut guard, space, policy, approval, op).await
        }
        Err(e) => Err(e),
    }
}

/// 这个 Space 现在有没有缓存会话（**只看**，不新建；dialog 用它决定走哪条路）。
fn has_cached(state: &ApiState, space: &str) -> bool {
    match state.sessions.lock() {
        Ok(map) => map.contains_key(space),
        Err(e) => e.into_inner().contains_key(space),
    }
}

fn is_stale(err: &AbError) -> bool {
    matches!(err, AbError::Cdp(_) | AbError::Kernel(_) | AbError::Io(_))
}

fn invalidate(state: &ApiState, space: &str) {
    if let Ok(mut map) = state.sessions.lock() {
        map.remove(space);
    }
}

async fn session_for(state: &ApiState, space: &str) -> reticle_core::Result<CachedSession> {
    if let Ok(map) = state.sessions.lock() {
        if let Some(entry) = map.get(space) {
            entry.touch();
            return Ok(CachedSession {
                sess: entry.sess.clone(),
                last_used_ms: entry.last_used_ms.clone(),
            });
        }
    }
    let session = Session::open(space, &state.launch).await?;
    let fresh = CachedSession {
        sess: Arc::new(tokio::sync::Mutex::new(session)),
        last_used_ms: Arc::new(AtomicU64::new(paths::now_ms())),
    };
    let mut map = match state.sessions.lock() {
        Ok(m) => m,
        Err(e) => e.into_inner(),
    };
    // 并发首开：别人先塞进去就用别人的，别留两条 CDP 连接。
    if let Some(entry) = map.get(space) {
        entry.touch();
        return Ok(CachedSession {
            sess: entry.sess.clone(),
            last_used_ms: entry.last_used_ms.clone(),
        });
    }
    map.insert(space.to_string(), fresh);
    Ok(read_entry(&map[space]))
}

fn read_entry(entry: &CachedSession) -> CachedSession {
    CachedSession {
        sess: entry.sess.clone(),
        last_used_ms: entry.last_used_ms.clone(),
    }
}

/// `space close` 之后把缓存连接放掉（尽力而为，失败不影响 CLI）。
async fn space_close(State(state): State<ApiState>, Json(body): Json<CloseRequest>) -> Response {
    invalidate(&state, &body.space);
    tracing::info!(target: "ab.serve", evt = "space_close", space = %body.space, "已释放缓存会话");
    Json(json!({"ok": true, "space": body.space})).into_response()
}

async fn open(State(state): State<ApiState>, Json(body): Json<OpenRequest>) -> Response {
    let space = space_of(body.space);
    match open_impl(&state, &space, &body.url).await {
        Ok(value) => Json(value).into_response(),
        Err(e) => error_response(e),
    }
}

async fn open_impl(state: &ApiState, space: &str, url: &str) -> reticle_core::Result<Value> {
    let session = Session::open(space, &state.launch).await?;
    let target = reticle_core::url::normalise(url);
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

async fn query_page(
    state: &ApiState,
    space: &str,
    want_title: bool,
) -> reticle_core::Result<Value> {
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
    reticle_core::url::normalise(raw)
}
