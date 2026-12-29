//! 输入转发：鼠标（含拖拽 buttons）/ 键盘 / 滚轮 / 文本 / 便捷点击。

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use reticle_core::cdp::CdpClient;
use serde_json::{json, Value};

use crate::hub::{arg_f64, arg_i64, arg_str, AppState};

pub(crate) async fn api_input(State(state): State<AppState>, Json(body): Json<Value>) -> Response {
    let hub = &state.hub;
    let client = hub.client();
    let kind = arg_str(&body, "type").unwrap_or("");
    let result = match kind {
        "mouse" => {
            let event = arg_str(&body, "event").unwrap_or("mouseMoved");
            let x = arg_f64(&body, "x").unwrap_or(0.0);
            let y = arg_f64(&body, "y").unwrap_or(0.0);
            let button = arg_str(&body, "button").unwrap_or("left");
            // mousemove 也透传真实 buttons 位掩码（拖拽/选中文字时前端会带 1/2）。
            let def_buttons = if event == "mousePressed" { 1 } else { 0 };
            let buttons = arg_i64(&body, "buttons").unwrap_or(def_buttons);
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

pub(crate) async fn api_click(State(state): State<AppState>, Json(body): Json<Value>) -> Response {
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

pub(crate) async fn api_typing(State(state): State<AppState>, Json(body): Json<Value>) -> Response {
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

/// 鼠标转发。`buttons` 由调用方给（mousemove 也保留真实位掩码，拖拽/选字才生效）。
pub(crate) async fn forward_mouse(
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
        "buttons": buttons,
        "clickCount": click_count,
        "pointerType": "mouse",
    });
    client.page_call("Input.dispatchMouseEvent", params).await?;
    Ok(())
}

/// 键盘转发：前端用的是 DOM `KeyboardEvent.key/code`，直接映射到 CDP 字段。
pub(crate) async fn forward_key(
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
