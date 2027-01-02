//! GUI 3.0 取景窗静态能力端点：抓一帧 / Snapshot / Read（0.11.0：Obscura 共享视图）。
//!
//! * Chromium Space：直接用 GUI 自己的监控连接；
//! * **Obscura Space**（每 WS 独占 isolate，GUI 直连看不到 Agent 的页面）：若本机有
//!   存活的 `serve.json`，把 cdp-raw / snapshot / read 代理给常驻 `serve` 会话池的
//!   长连接执行（与 CLI / MCP 看到的是同一个 isolate）；没有 serve 才退回直连。
//! * 冷页 Snapshot：先探 `window.__ab.v >= 2`，仅未注入时调用 `snapshot::ensure`，避免重复注册新文档脚本与重置 ref 号段。

use axum::extract::State;
use axum::response::{IntoResponse, Response};
use axum::Json;
use base64::Engine as _;
use serde_json::{json, Value};

use crate::hub::{arg_str, AppState};
use crate::routes::runtime_error;

fn current_engine(state: &AppState) -> String {
    let space = state.hub.space();
    reticle_core::space::SpaceState::load(&space)
        .map(|s| s.kernel_kind)
        .unwrap_or_default()
}

/// `<root>/serve.json` 的最小子集（GUI 不依赖 reticle-api crate，避免把 SQLite 拉回 GUI）。
#[derive(serde::Deserialize)]
struct ServeInfoLite {
    port: u16,
    #[serde(default)]
    token: Option<String>,
    pid: u32,
    home: String,
}

/// 读 `<root>/serve.json`；pid 死 / home 不符 → None。
fn live_serve() -> Option<ServeInfoLite> {
    let path = reticle_core::paths::root_dir().join("serve.json");
    let text = std::fs::read_to_string(path).ok()?;
    let info: ServeInfoLite = serde_json::from_str(&text).ok()?;
    let home = reticle_core::paths::root_dir().display().to_string();
    if !info.home.eq_ignore_ascii_case(&home) || info.pid == 0 {
        return None;
    }
    if !reticle_core::proc::pid_alive(info.pid) {
        return None;
    }
    Some(info)
}

pub(crate) fn serve_capture_op() -> Value {
    json!({
        "op": "cdp-raw",
        "method": "Page.captureScreenshot",
        "params": {"format": "jpeg", "quality": 70},
        "browser": false
    })
}

pub(crate) fn serve_snapshot_op() -> Value {
    json!({"op": "snapshot", "format": "text", "scope": "page"})
}

pub(crate) fn serve_read_op() -> Value {
    json!({"op": "read"})
}

/// 把一条 op 代理给常驻 serve（`/cmd/<name>`），返回 stdout 字符串。
async fn via_serve(
    info: &ServeInfoLite,
    space: &str,
    op: Value,
    want_json: bool,
) -> Option<String> {
    let name = op.get("op").and_then(Value::as_str)?.to_string();
    let body = json!({
        "space": space, "allow": Vec::<String>::new(), "approve": null,
        "json": want_json, "observe": false, "op": op,
    })
    .to_string();
    let mut headers: Vec<(String, String)> =
        vec![("Content-Type".to_string(), "application/json".to_string())];
    if let Some(token) = &info.token {
        headers.push(("Authorization".to_string(), format!("Bearer {token}")));
    }
    let r = reticle_core::net::http_local::request(
        "127.0.0.1",
        info.port,
        "POST",
        &format!("/cmd/{name}"),
        &headers,
        Some(body.as_bytes()),
        std::time::Duration::from_secs(30),
    )
    .await
    .ok()?;
    if r.status != 200 {
        return None;
    }
    let v: Value = serde_json::from_str(&r.text()).ok()?;
    if v["ok"].as_bool() != Some(true) {
        return None;
    }
    v["stdout"].as_str().map(str::to_string)
}

/// `POST /api/capture`：向当前页要一帧静态 JPEG（Page.captureScreenshot）并推给所有 WS。
pub(crate) async fn api_capture(State(state): State<AppState>) -> Response {
    let space = state.hub.space();
    if current_engine(&state) == "obscura" {
        if let Some(info) = live_serve() {
            if let Some(stdout) = via_serve(&info, &space, serve_capture_op(), true).await {
                if let Ok(v) = serde_json::from_str::<Value>(&stdout) {
                    if let Some(data) = v.pointer("/result/data").and_then(Value::as_str) {
                        if let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(data) {
                            let len = bytes.len();
                            state.hub.push_frame(bytes);
                            return Json(json!({"ok": true, "bytes": len, "via": "serve"}))
                                .into_response();
                        }
                    }
                }
            }
        }
    }
    let client = state.hub.client();
    match client
        .page_call(
            "Page.captureScreenshot",
            json!({"format": "jpeg", "quality": 70}),
        )
        .await
    {
        Ok(v) => {
            let Some(data) = v.get("data").and_then(Value::as_str) else {
                return (
                    axum::http::StatusCode::BAD_GATEWAY,
                    Json(json!({"ok": false, "error": "captureScreenshot 未返回 data"})),
                )
                    .into_response();
            };
            match base64::engine::general_purpose::STANDARD.decode(data) {
                Ok(bytes) => {
                    let len = bytes.len();
                    state.hub.push_frame(bytes);
                    Json(json!({"ok": true, "bytes": len})).into_response()
                }
                Err(e) => (
                    axum::http::StatusCode::BAD_GATEWAY,
                    Json(json!({"ok": false, "error": format!("解码截图失败: {e}")})),
                )
                    .into_response(),
            }
        }
        Err(e) => runtime_error(e),
    }
}

fn snapshot_reply(text: String, via: Option<&str>) -> Response {
    let chars = text.chars().count();
    let mut body = json!({"ok": true, "kind": "snapshot", "chars": chars, "text": text});
    if let Some(v) = via {
        body["via"] = json!(v);
    }
    Json(body).into_response()
}

/// 仅当页面隔离世界尚未安装 `__ab`（v>=2）时才调用 `snapshot::ensure`，避免反复注册新文档脚本与重置 ref 种子。
async fn ensure_injected_once(client: &reticle_core::cdp::CdpClient) -> reticle_core::Result<()> {
    let present = client
        .evaluate_isolated("!!(window.__ab && window.__ab.v >= 2)")
        .await
        .ok()
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    if !present {
        let _ = reticle_core::snapshot::ensure(client, None, 1000).await?;
    }
    Ok(())
}

/// `POST /api/probe {"kind":"read"|"snapshot"}`：一次性的正文 / 快照抽取。
pub(crate) async fn api_probe(State(state): State<AppState>, Json(body): Json<Value>) -> Response {
    let kind = arg_str(&body, "kind").unwrap_or("").to_string();
    let space = state.hub.space();
    let is_obscura = current_engine(&state) == "obscura";
    match kind.as_str() {
        "snapshot" => {
            if is_obscura {
                if let Some(info) = live_serve() {
                    if let Some(text) = via_serve(&info, &space, serve_snapshot_op(), false).await {
                        state
                            .hub
                            .log(format!("SNAPSHOT {} 字符", text.chars().count()));
                        return snapshot_reply(text, Some("serve"));
                    }
                }
            }
            let client = state.hub.client();
            if let Err(e) = ensure_injected_once(&client).await {
                return runtime_error(e);
            }
            let opts = reticle_core::snapshot::Options::default();
            match reticle_core::snapshot::capture(&client, opts).await {
                Ok(snap) => {
                    let text = snap.to_text();
                    state
                        .hub
                        .log(format!("SNAPSHOT {} 字符", text.chars().count()));
                    snapshot_reply(text, None)
                }
                Err(e) => runtime_error(e),
            }
        }
        "read" => {
            if is_obscura {
                if let Some(info) = live_serve() {
                    if let Some(stdout) = via_serve(&info, &space, serve_read_op(), true).await {
                        if let Ok(v) = serde_json::from_str::<Value>(&stdout) {
                            let md = v["markdown"].as_str().unwrap_or("").to_string();
                            let chars = md.chars().count();
                            state.hub.log(format!(
                                "READ {chars} 字符 · {}",
                                v["url"].as_str().unwrap_or("")
                            ));
                            return Json(json!({
                                "ok": true, "kind": "read", "title": v["title"], "url": v["url"],
                                "chars": chars, "markdown": md,
                                "truncated": v["truncated"], "total_chars": v["total_chars"],
                                "via": "serve",
                            }))
                            .into_response();
                        }
                    }
                }
            }
            let client = state.hub.client();
            match reticle_core::action::read(&client, None, 12000).await {
                Ok(o) => {
                    let chars = o.markdown.chars().count();
                    state.hub.log(format!("READ {} 字符 · {}", chars, o.url));
                    Json(json!({
                        "ok": true, "kind": "read", "title": o.title, "url": o.url,
                        "chars": chars, "markdown": o.markdown,
                        "truncated": o.truncated, "total_chars": o.total_chars,
                    }))
                    .into_response()
                }
                Err(e) => runtime_error(e),
            }
        }
        other => (
            axum::http::StatusCode::BAD_REQUEST,
            Json(json!({"ok": false, "error": format!("未知 probe kind: {other}")})),
        )
            .into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use reticle_core::agent::cmd::Op;

    #[test]
    fn serve_probe_ops_deserialize_and_match_route_name() {
        for raw in [serve_capture_op(), serve_snapshot_op(), serve_read_op()] {
            let tag = raw["op"].as_str().expect("op tag").to_string();
            let parsed: Op = serde_json::from_value(raw)
                .unwrap_or_else(|e| panic!("serve 代理 op `{tag}` 反序列化失败: {e}"));
            assert_eq!(tag, parsed.name());
        }
    }
}
