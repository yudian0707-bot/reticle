//! GUI HTTP 路由：页面、state/frame、导航、标签页、Aim 检视、flow 追加、接管/审批。

use std::time::Duration;

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{Html, IntoResponse, Response};
use axum::Json;
use reticle_core::cdp::CdpClient;
use reticle_core::space::Session;
use serde_json::{json, Value};

use crate::hub::{arg_f64, arg_str, AppState, Hub};

pub(crate) const UI_HTML: &str = include_str!("../ui/index.html");

/// 与 `tauri.conf.json` / 页面 `<meta>` 同一套 CSP：External 页面靠响应头兜底。
pub(crate) const UI_CSP: &str = "default-src 'self'; script-src 'self' 'unsafe-inline'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; connect-src 'self' http://127.0.0.1:* http://localhost:* ws://127.0.0.1:* ws://localhost:*; font-src 'self' data:; object-src 'none'; base-uri 'none'";

/// 首页：把每会话 token 内联给同源前端，并种 HttpOnly SameSite=Strict cookie。
pub(crate) async fn ui(State(state): State<AppState>) -> Response {
    let html = UI_HTML.replace(
        "window.__GUI_TOKEN__ = '';",
        &format!("window.__GUI_TOKEN__ = '{}';", state.hub.token),
    );
    let cookie = format!(
        "reticle_session={}; HttpOnly; SameSite=Strict; Path=/",
        state.hub.token
    );
    (
        [
            ("content-type", "text/html; charset=utf-8".to_string()),
            ("set-cookie", cookie),
            ("cache-control", "no-store".to_string()),
            ("content-security-policy", UI_CSP.to_string()),
        ],
        Html(html),
    )
        .into_response()
}

pub(crate) async fn api_state(State(state): State<AppState>) -> Json<Value> {
    let hub = &state.hub;
    let client = hub.client();
    let space = hub.space();
    let t = Duration::from_millis(700);
    // 三个 CDP 查询并行查，各自硬超时：CDP 卡住时 /api/state 也不能跟着挂。
    let (url_r, title_r, hist_r) = tokio::join!(
        tokio::time::timeout(t, client.current_url()),
        tokio::time::timeout(t, client.current_title()),
        tokio::time::timeout(t, client.page_call("Page.getNavigationHistory", json!({}))),
    );
    let url = url_r.ok().and_then(|r| r.ok()).unwrap_or_default();
    let title = title_r.ok().and_then(|r| r.ok()).unwrap_or_default();
    let (can_back, can_forward) = match hist_r.ok().and_then(|r| r.ok()) {
        Some(h) => {
            let idx = h.get("currentIndex").and_then(Value::as_i64).unwrap_or(0);
            let len = h
                .get("entries")
                .and_then(Value::as_array)
                .map(|a| a.len())
                .unwrap_or(0) as i64;
            (idx > 0, idx + 1 < len)
        }
        None => (false, false),
    };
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
                "engine": s.kernel_kind,
                "alive": reticle_core::proc::pid_alive(s.pid),
            })
        })
        .collect::<Vec<_>>();
    // browser PID 缓存：attach 一次算好，之后每轮 state 轮询不再打 SystemInfo。
    let pid = match hub.cached_pid(&client) {
        Some(p) => p,
        None => match tokio::time::timeout(t, client.browser_process_id())
            .await
            .ok()
            .and_then(|r| r.ok())
        {
            Some(p) => {
                hub.cache_pid(&client, p);
                p
            }
            None => 0,
        },
    };
    let last = hub.frame_at_ms.load(std::sync::atomic::Ordering::Relaxed);
    let current_engine = spaces
        .iter()
        .find(|v| v.get("name").and_then(Value::as_str) == Some(space.as_str()))
        .and_then(|v| v.get("engine").and_then(Value::as_str))
        .unwrap_or("")
        .to_string();
    Json(json!({
        "ok": true,
        "space": space,
        "url": url,
        "title": title,
        "history": { "can_back": can_back, "can_forward": can_forward },
        "paused": reticle_core::pause::is_paused(&space),
        "pid": pid,
        "port": port_of(&client),
        "spaces": spaces,
        "frames": hub.frames_seen.load(std::sync::atomic::Ordering::Relaxed),
        "screencast_starts": hub.screencast_starts.load(std::sync::atomic::Ordering::Relaxed),
        "approval_shown": hub.approval_shown.lock().ok().and_then(|v| v.clone()),
        "viewport": hub.viewport_json(),
        "engine": current_engine,
        "last_frame_ms": last,
        "frame_age_ms": if last == 0 { Value::Null } else { json!(reticle_core::paths::now_ms().saturating_sub(last)) },
    }))
}

pub(crate) fn port_of(client: &CdpClient) -> u16 {
    client
        .ws_url()
        .split("://")
        .nth(1)
        .and_then(|rest| rest.split('/').next())
        .and_then(|authority| authority.rsplit_once(':'))
        .and_then(|(_, port)| port.parse().ok())
        .unwrap_or(0)
}

pub(crate) async fn api_frame(State(state): State<AppState>) -> Response {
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
pub(crate) async fn api_switch(State(state): State<AppState>, Json(body): Json<Value>) -> Response {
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
    hub.set_space(space.clone());
    hub.set_client(client);
    hub.restart_screencast("切换 Space");
    hub.log(format!("已切换到 Space `{space}`"));
    let _ = hub.events.send(json!({"type": "space", "space": space}));
    Json(json!({"ok": true, "space": space})).into_response()
}

/// 导航（GUI 3.0 地址栏与工具条）：goto / back / forward / reload。
pub(crate) async fn api_navigate(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> Response {
    let hub = &state.hub;
    let client = hub.client();
    let action = arg_str(&body, "action").unwrap_or("").to_string();
    let result: reticle_core::Result<()> = match action.as_str() {
        "goto" => {
            let raw = arg_str(&body, "url").unwrap_or("").trim().to_string();
            if raw.is_empty() {
                return bad_request("缺少 url");
            }
            let url = normalize_nav_url(&raw);
            hub.log(format!("导航 → {url}"));
            client
                .page_call("Page.navigate", json!({ "url": url }))
                .await
                .and_then(|v| match v.get("errorText").and_then(Value::as_str) {
                    Some(err) if !err.is_empty() => {
                        Err(reticle_core::AbError::BadArg(format!("导航失败: {err}")))
                    }
                    _ => Ok(()),
                })
        }
        "reload" => client
            .page_call("Page.reload", json!({ "ignoreCache": false }))
            .await
            .map(|_| ()),
        "back" | "forward" => navigate_history(&client, action == "back").await,
        other => return bad_request(&format!("未知导航动作: {other}")),
    };
    match result {
        Ok(()) => Json(json!({ "ok": true, "action": action })).into_response(),
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": e.to_string() })),
        )
            .into_response(),
    }
}

pub(crate) async fn navigate_history(client: &CdpClient, back: bool) -> reticle_core::Result<()> {
    let hist = client
        .page_call("Page.getNavigationHistory", json!({}))
        .await?;
    let idx = hist
        .get("currentIndex")
        .and_then(Value::as_i64)
        .unwrap_or(0);
    let entries = hist
        .get("entries")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let next = if back { idx - 1 } else { idx + 1 };
    if next < 0 || next as usize >= entries.len() {
        return Err(reticle_core::AbError::BadArg(if back {
            "没有可后退的历史".to_string()
        } else {
            "没有可前进的历史".to_string()
        }));
    }
    let entry_id = entries[next as usize]
        .get("id")
        .and_then(Value::as_i64)
        .unwrap_or(0);
    client
        .page_call(
            "Page.navigateToHistoryEntry",
            json!({ "entryId": entry_id }),
        )
        .await
        .map(|_| ())
}

/// 地址栏补全：保留用户显式写的 scheme；内网/本机地址补 http://，其余补 https://。
pub(crate) fn normalize_nav_url(raw: &str) -> String {
    let t = raw.trim();
    if t.contains("://") || t.starts_with("about:") || t.starts_with("data:") {
        return t.to_string();
    }
    if t.starts_with("localhost")
        || t.starts_with("127.")
        || t.starts_with("192.168.")
        || t.starts_with("10.")
        || t.starts_with("[::1]")
    {
        format!("http://{t}")
    } else {
        format!("https://{t}")
    }
}

/// 当前所有 page 标签页（带 current 标）。
pub(crate) async fn page_tabs(client: &CdpClient) -> Vec<Value> {
    let current = client.target_id().to_string();
    client
        .list_targets()
        .await
        .unwrap_or_default()
        .into_iter()
        .filter(|t| t.kind == "page")
        .map(|t| {
            json!({
                "id": t.target_id,
                "url": t.url,
                "title": t.title,
                "current": t.target_id == current,
            })
        })
        .collect()
}

/// 把 GUI 的 page 会话切到另一个 target（同一浏览器新开一条 page 会话）+ 重启推流。
pub(crate) async fn attach_page_target(hub: &Hub, target_id: &str) -> reticle_core::Result<()> {
    let old = hub.client();
    let client = CdpClient::connect_page(old.ws_url(), Some(target_id))
        .await
        .map_err(|e| reticle_core::AbError::cdp(format!("切换标签页 attach 失败: {e}")))?;
    // 让被切换到的标签页成为浏览器里真正可见的那一页：否则定时器/动画被节流，推流收不到帧。
    let _ = old
        .browser_call("Target.activateTarget", json!({ "targetId": target_id }))
        .await;
    hub.set_client(client);
    hub.restart_screencast("切换标签页");
    Ok(())
}

pub(crate) async fn api_tabs_list(State(state): State<AppState>) -> Json<Value> {
    let client = state.hub.client();
    let current = client.target_id().to_string();
    let tabs = page_tabs(&client).await;
    Json(json!({ "ok": true, "current": current, "count": tabs.len(), "tabs": tabs }))
}

fn tab_id_from(body: &Value) -> Option<String> {
    body.get("id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// 标签页动作：new / switch / close（GUI 3.0 的 Tab 条）。
pub(crate) async fn api_tabs(State(state): State<AppState>, Json(body): Json<Value>) -> Response {
    let hub = &state.hub;
    let client = hub.client();
    let action = arg_str(&body, "action").unwrap_or("");
    match action {
        "new" => {
            let url = arg_str(&body, "url").unwrap_or("about:blank");
            match client.create_target(url).await {
                Ok(id) => {
                    if let Err(e) = attach_page_target(hub, &id).await {
                        return runtime_error(e);
                    }
                    hub.log(format!("新建标签页 {id}"));
                    let tabs = page_tabs(&hub.client()).await;
                    Json(json!({ "ok": true, "action": "new", "target": id, "tabs": tabs }))
                        .into_response()
                }
                Err(e) => runtime_error(e),
            }
        }
        "switch" => {
            let Some(id) = tab_id_from(&body) else {
                return bad_request("缺少 id");
            };
            if id == client.target_id() {
                let tabs = page_tabs(&client).await;
                return Json(json!({ "ok": true, "action": "switch", "target": id, "tabs": tabs }))
                    .into_response();
            }
            match attach_page_target(hub, &id).await {
                Ok(()) => {
                    hub.log(format!("切换标签页 {id}"));
                    let tabs = page_tabs(&hub.client()).await;
                    Json(json!({ "ok": true, "action": "switch", "target": id, "tabs": tabs }))
                        .into_response()
                }
                Err(e) => runtime_error(e),
            }
        }
        "close" => {
            let Some(id) = tab_id_from(&body) else {
                return bad_request("缺少 id");
            };
            let was_current = id == client.target_id();
            let mut sentinel: Option<String> = None;
            if was_current {
                let others: Vec<String> = page_tabs(&client)
                    .await
                    .into_iter()
                    .filter_map(|t| t["id"].as_str().map(str::to_string))
                    .filter(|tid| tid != &id)
                    .collect();
                if others.is_empty() {
                    // 最后一个标签：先开 about:blank 并切过去，再关旧页，
                    // 否则 hub.client 会绑死在已关闭的 target 上无限刷错。
                    match client.create_target("about:blank").await {
                        Ok(new_id) => {
                            sentinel = Some(new_id.clone());
                            if let Err(e) = attach_page_target(hub, &new_id).await {
                                return runtime_error(e);
                            }
                        }
                        Err(e) => return runtime_error(e),
                    }
                }
            }
            let closer = hub.client();
            match closer
                .browser_call("Target.closeTarget", json!({ "targetId": id }))
                .await
            {
                Ok(_) => {
                    if was_current && sentinel.is_none() {
                        let next: Option<String> = page_tabs(&closer)
                            .await
                            .into_iter()
                            .filter_map(|t| t["id"].as_str().map(str::to_string))
                            .find(|tid| tid != &id);
                        if let Some(first) = next {
                            let _ = attach_page_target(hub, &first).await;
                        }
                    }
                    hub.log(format!("关闭标签页 {id}"));
                    let tabs = page_tabs(&hub.client()).await;
                    Json(json!({ "ok": true, "action": "close", "target": id, "tabs": tabs }))
                        .into_response()
                }
                Err(e) => runtime_error(e),
            }
        }
        other => bad_request(&format!("未知标签页动作: {other}")),
    }
}

/// Aim 准星：按视口坐标取元素 → 检视信息 + 琥珀 Overlay 高亮（GUI 3.0）。
pub(crate) async fn api_inspect(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> Response {
    let client = state.hub.client();
    let x = arg_f64(&body, "x").unwrap_or(-1.0);
    let y = arg_f64(&body, "y").unwrap_or(-1.0);
    let info = match reticle_core::action::inspect_point(&client, x, y).await {
        Ok(info) => info,
        Err(e) => return runtime_error(e),
    };
    if info.get("ok").and_then(Value::as_bool) != Some(true) {
        return Json(json!({ "ok": false, "info": info })).into_response();
    }
    // 高亮用检视结果里的「最近可交互祖先」选择器，保证卡片与琥珀框指向同一个元素。
    let target = info.get("targets").and_then(Value::as_array).and_then(|a| {
        a.iter().filter_map(Value::as_str).find(|t| {
            !t.starts_with("role=")
                && !t.starts_with("text=")
                && !t.starts_with("ref=")
                && (t.starts_with('#')
                    || t.starts_with('.')
                    || t.starts_with('[')
                    || t.starts_with('*')
                    || t.chars()
                        .next()
                        .map(|c| c.is_ascii_alphabetic())
                        .unwrap_or(false))
        })
    });
    match target {
        Some(sel) => {
            if reticle_core::action::highlight_selector(&client, sel)
                .await
                .is_err()
            {
                let _ = reticle_core::action::highlight_point(&client, x, y).await;
            }
        }
        None => {
            let _ = reticle_core::action::highlight_point(&client, x, y).await;
        }
    }
    Json(json!({ "ok": true, "info": info })).into_response()
}

pub(crate) async fn api_inspect_clear(State(state): State<AppState>) -> Response {
    let client = state.hub.client();
    let _ = reticle_core::action::clear_highlight(&client).await;
    Json(json!({ "ok": true })).into_response()
}

/// flow.json 允许追加的 op 白名单（GUI 轻录放只放行安全的交互步）。
const FLOW_APPEND_OPS: [&str; 6] = ["click", "dblclick", "hover", "type", "press", "scroll"];

/// Aim 检视卡：把选中的目标追加成一步到 `<RETICLE_HOME>/flow.json`。
pub(crate) async fn api_flow_append(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> Response {
    let targets: Vec<String> = body
        .get("targets")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    if targets.is_empty() {
        return bad_request("缺少 targets");
    }
    let op = arg_str(&body, "op").unwrap_or("click");
    if !FLOW_APPEND_OPS.contains(&op) {
        return bad_request(&format!("不支持的 op（只允许 {FLOW_APPEND_OPS:?}）: {op}"));
    }
    let path = reticle_core::paths::root_dir().join("flow.json");
    let step = json!({ "op": op, "targets": targets });
    match reticle_core::flow::append_step(&path, step.clone()) {
        Ok(()) => {
            state
                .hub
                .log(format!("已追加到 flow.json: {op} {}", targets[0]));
            Json(json!({
                "ok": true,
                "path": path.display().to_string(),
                "step": step,
            }))
            .into_response()
        }
        Err(e) => runtime_error(e),
    }
}

/// 人工接管：写/删 `spaces/<space>.paused`。
pub(crate) async fn api_pause(State(state): State<AppState>, Json(body): Json<Value>) -> Response {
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

pub(crate) async fn api_ripple(State(state): State<AppState>, Json(body): Json<Value>) -> Response {
    let x = arg_f64(&body, "x").unwrap_or(0.0);
    let y = arg_f64(&body, "y").unwrap_or(0.0);
    let kind = body.get("kind").and_then(Value::as_str).unwrap_or("click");
    state.hub.ripple(x, y, kind);
    Json(json!({"ok": true, "x": x, "y": y, "kind": kind})).into_response()
}

pub(crate) async fn api_screencast_restart(State(state): State<AppState>) -> Response {
    state.hub.restart_screencast("手动/resize");
    Json(json!({"ok": true})).into_response()
}

pub(crate) fn bad_request(message: &str) -> Response {
    (
        StatusCode::BAD_REQUEST,
        Json(json!({"ok": false, "error": message})),
    )
        .into_response()
}

pub(crate) fn runtime_error(e: reticle_core::AbError) -> Response {
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        Json(json!({"ok": false, "error": e.to_string()})),
    )
        .into_response()
}
