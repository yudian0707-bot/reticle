use super::*;
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use serde_json::{json, Value};

/// 2026-07-28 的镜像头校验：MCP-Protocol-Version / Mcp-Method / Mcp-Name 必须与 body 一致。
///
/// 只对声明 `2026-07-28` 的请求强制（老版本客户端没有这些头）。
pub(crate) fn validate_headers(headers: &HeaderMap, request: &Value) -> Option<Response> {
    let version = request
        .pointer("/params/_meta/io.modelcontextprotocol~1protocolVersion")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let latest = version == PROTOCOL_LATEST;
    let id = request.get("id").cloned().unwrap_or(Value::Null);
    let method = request
        .get("method")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let hv = |name: &str| headers.get(name).and_then(|v| v.to_str().ok());

    // 头存在就必须与 body 一致；只有 2026-07-28 才强制要求头存在。
    match hv("mcp-protocol-version") {
        Some(proto) if proto != version => {
            return Some(header_mismatch(
                id,
                "MCP-Protocol-Version header 与 body 不一致",
            ))
        }
        Some(_) => {}
        None if latest => return Some(header_mismatch(id, "缺少 MCP-Protocol-Version header")),
        None => {}
    }
    match hv("mcp-method") {
        Some(m) if m != method => {
            return Some(header_mismatch(id, "Mcp-Method header 与 body 不一致"))
        }
        Some(_) => {}
        None if latest => return Some(header_mismatch(id, "缺少 Mcp-Method header")),
        None => {}
    }
    if matches!(method, "tools/call" | "resources/read" | "prompts/get") {
        let want = request
            .pointer("/params/name")
            .or_else(|| request.pointer("/params/uri"))
            .and_then(Value::as_str)
            .unwrap_or_default();
        match hv("mcp-name") {
            Some(name) if name != want => {
                return Some(header_mismatch(id, "Mcp-Name header 与 body 不一致"))
            }
            Some(_) => {}
            None if latest => return Some(header_mismatch(id, "缺少 Mcp-Name header")),
            None => {}
        }
    }
    None
}

pub(crate) fn origin_allowed(origin: &str) -> bool {
    let origin = origin.trim_end_matches('/');
    origin.starts_with("http://127.0.0.1")
        || origin.starts_with("http://localhost")
        || origin.starts_with("http://[::1]")
}

pub(crate) fn json_ok(value: Value) -> Response {
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "application/json")],
        value.to_string(),
    )
        .into_response()
}

pub(crate) fn json_error(status: StatusCode, id: Value, code: i64, message: String) -> Response {
    let body = rpc_error(id, code, message);
    (
        status,
        [(header::CONTENT_TYPE, "application/json")],
        body.to_string(),
    )
        .into_response()
}

pub(crate) fn header_mismatch(id: Value, message: &str) -> Response {
    json_error(
        StatusCode::BAD_REQUEST,
        id,
        -32020,
        format!("Header mismatch: {message}"),
    )
}

pub(crate) fn version_error(id: Value, requested: &str) -> Response {
    let body = json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {
            "code": -32022,
            "message": "UnsupportedProtocolVersion",
            "data": {"requested": requested, "supported": SUPPORTED_VERSIONS},
        }
    });
    (
        StatusCode::BAD_REQUEST,
        [(header::CONTENT_TYPE, "application/json")],
        body.to_string(),
    )
        .into_response()
}
