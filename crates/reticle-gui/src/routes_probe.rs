//! GUI 3.0 Wave 2：Obscura 无头取景窗的静态能力端点（抓一帧 / Snapshot / Read）。
//!
//! `screencast_supported=false` 的引擎（Obscura）没有连续帧流；这里提供按需静态帧
//! 与一次性的正文抽取，让取景窗仍是可用的「精密取景器」而不是死屏。

use axum::extract::State;
use axum::response::{IntoResponse, Response};
use axum::Json;
use base64::Engine as _;
use serde_json::{json, Value};

use crate::hub::{arg_str, AppState};
use crate::routes::runtime_error;

/// `POST /api/capture`：向当前页要一帧静态 JPEG（Page.captureScreenshot）并推给所有 WS。
pub(crate) async fn api_capture(State(state): State<AppState>) -> Response {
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

/// `POST /api/probe {"kind":"read"|"snapshot"}`：一次性的正文 / 快照抽取。
pub(crate) async fn api_probe(State(state): State<AppState>, Json(body): Json<Value>) -> Response {
    let kind = arg_str(&body, "kind").unwrap_or("");
    let client = state.hub.client();
    match kind {
        "read" => match reticle_core::action::read(&client, None, 12000).await {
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
        },
        "snapshot" => {
            let opts = reticle_core::snapshot::Options::default();
            match reticle_core::snapshot::capture(&client, opts).await {
                Ok(snap) => {
                    let text = snap.to_text();
                    let chars = text.chars().count();
                    state.hub.log(format!("SNAPSHOT {} 字符", chars));
                    Json(json!({"ok": true, "kind": "snapshot", "chars": chars, "text": text}))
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
