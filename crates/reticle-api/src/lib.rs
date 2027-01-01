//! 本地 HTTP 底座（axum）。只绑 `127.0.0.1`。
//!
//! 两个角色：
//! - S0/S1 起就有的 `open / title / url / health`（给外部 HTTP 消费端）；
//! - **常驻 serve 快速通道**（`/cmd/<op>`）：每个 Space 在进程内持有一条 CDP 长连接，
//!   CLI 命中时只做一次本机 HTTP 往返，省掉「冷启动 + 连接 + 等稳定」。
//!   命令实现与 CLI 直连共用 [`reticle_core::agent::cmd`]，输出字节由结构保证一致。
//!
//! 发现文件：`<RETICLE_HOME>/serve.json`，CLI 读它拿端口 / token / pid。

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Instant;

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
use reticle_core::space::SessionPool;
use serde::Deserialize;
use serde_json::{json, Value};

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

#[derive(Clone)]
struct ApiState {
    token: Option<String>,
    started_at: Instant,
    /// serve / MCP stdio / MCP http 共用的同一份实现（reticle_core::space::SessionPool）。
    pool: Arc<SessionPool>,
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
    let pool = SessionPool::new(cfg.launch.clone());
    pool.spawn_sweeper();
    let state = ApiState {
        token: cfg.token.clone(),
        started_at: Instant::now(),
        pool,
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
    let cached = state.pool.count();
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
    /// 引擎意图（0.10.0）：chromium|obscura|auto（per-request，仅新建会话时生效）
    #[serde(default)]
    engine: Option<String>,
    #[serde(default)]
    engine_explicit: bool,
    /// 显式 obscura.exe 路径
    #[serde(default)]
    obscura: Option<String>,
    /// `--block-trackers`（0.10.0 Wave 2）
    #[serde(default)]
    block_trackers: bool,
    /// `--block-private-network`（0.10.0 Wave 2）
    #[serde(default)]
    block_private_network: bool,
    /// 命令本身（serde tag = "op"）
    op: Op,
}

/// `/cmd/{op}?raw=1` 的查询参数。
///
/// 为什么要有 raw：调用方（比如 Alma 自己的 `ab` 脚本）不需要 {ok,stdout,exit_code}
/// 这层信封，也不想为此启动一个 JSON 解析器（Windows 上 python 冷启动 250-300ms，
/// 比浏览器本身还慢）。raw=1 时直接吐命令的正文，HTTP 状态码就是退出码语义。
/// 依据请求体里的引擎字段构造 per-request LaunchOptions 覆盖（没有则 None）。
fn engine_override(
    state: &ApiState,
    body: &CmdRequest,
) -> reticle_core::Result<Option<LaunchOptions>> {
    if body.engine.is_none() && body.obscura.is_none() && !body.block_private_network {
        return Ok(None);
    }
    let mut launch = state.pool.launch().clone();
    if body.block_private_network {
        launch.block_private_network = true;
    }
    if let Some(eng) = &body.engine {
        launch.engine = reticle_core::kernel::EngineChoice::parse(eng)?;
        launch.engine_explicit = body.engine_explicit;
    }
    if let Some(ob) = &body.obscura {
        launch.obscura_path = Some(std::path::PathBuf::from(ob));
    }
    if launch.engine == reticle_core::kernel::EngineChoice::Auto && !launch.headless {
        launch.engine = reticle_core::kernel::EngineChoice::Chromium;
    }
    Ok(Some(launch))
}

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
    let space = space_of(body.space.clone());
    let started = Instant::now();
    if name != body.op.name() {
        return fail(AbError::BadArg(format!(
            "路由 /cmd/{name} 与请求体 op={} 不一致",
            body.op.name()
        )));
    }
    let mut policy = Policy::new(body.allow.clone()).with_observe(body.observe);
    policy.block_trackers = body.block_trackers;
    policy.block_private_network = body.block_private_network;
    let approval = match Approval::from_flag(body.approve.as_deref().unwrap_or("")) {
        Ok(a) => a,
        Err(e) => return fail(e),
    };

    let launch_override = match engine_override(&state, &body) {
        Ok(v) => v,
        Err(e) => return fail(e),
    };
    if let Err(e) = cmd::precheck(&policy, &body.op) {
        return fail(e);
    }
    if let Err(e) = cmd::precheck_ssrf(&policy, &body.op).await {
        return fail(e);
    }
    let exec_result = match &launch_override {
        Some(l) => {
            state
                .pool
                .exec_with_launch(&space, &policy, approval, l, body.op)
                .await
        }
        None => state.pool.exec(&space, &policy, approval, body.op).await,
    };
    let reply = match exec_result {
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

/// `space close` 之后把缓存连接放掉（尽力而为，失败不影响 CLI）。
async fn space_close(State(state): State<ApiState>, Json(body): Json<CloseRequest>) -> Response {
    state.pool.invalidate(&body.space);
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
    // 也走缓存池：与 `/cmd/open` 共用同一条 CDP 连接，不再另开一条。
    let policy = Policy::new(Vec::<String>::new());
    let reply = state
        .pool
        .exec(
            space,
            &policy,
            Approval::Deny,
            Op::Open {
                url: reticle_core::url::normalise(url),
                block_trackers: false,
            },
        )
        .await?;
    Ok(reply.json)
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
    let policy = Policy::new(Vec::<String>::new());
    let op = if want_title { Op::Title } else { Op::Url };
    let reply = state.pool.exec(space, &policy, Approval::Deny, op).await?;
    Ok(reply.json)
}

/// 与 CLI 保持一致的最小 URL 归一化：补协议、把本地路径变成 file URL。
pub fn normalise_url(raw: &str) -> String {
    reticle_core::url::normalise(raw)
}

#[cfg(test)]
mod tests {
    use reticle_core::agent::cmd::Op;

    /// 每个 op 的 serde tag 必须和 `Op::name()` 一致（CLI / serve / MCP 的路由都靠它）。
    #[test]
    fn op_name_matches_serde_tag_and_route() {
        let ops = vec![
            Op::Title,
            Op::Url,
            Op::Tabs,
            Op::Open {
                url: "https://example.com/".into(),
                block_trackers: false,
            },
            Op::Emulate(Default::default()),
            Op::Links {
                root: None,
                same_origin: false,
                limit: None,
            },
            Op::Snapshot {
                format: "text".into(),
                scope: "page".into(),
                diff: false,
                raw_clickable: false,
                root: None,
                no_closed_shadow: false,
                interactive: false,
                depth: None,
            },
            Op::Click {
                target: "1000".into(),
                diff: false,
                delta: false,
            },
            Op::Dialog {
                action: "accept".into(),
            },
            Op::Tab {
                action: "list".into(),
                target: None,
                url: None,
            },
        ];
        for op in ops {
            let value = serde_json::to_value(&op).expect("op 应能序列化");
            assert_eq!(
                value.get("op").and_then(|v| v.as_str()),
                Some(op.name()),
                "serde tag 与 name() 不一致: {op:?}"
            );
            assert_eq!(format!("/cmd/{}", op.name()), format!("/cmd/{}", op.name()));
        }
    }
}
