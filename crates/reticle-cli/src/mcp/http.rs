use super::*;
use axum::extract::State as AxumState;
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::Router;
use reticle_core::agent::Policy;
use reticle_core::error::{AbError, Result};
use reticle_core::kernel::LaunchOptions;
use serde_json::{json, Value};
use std::sync::Arc;

#[derive(Clone)]
pub(crate) struct HttpState {
    /// 与 stdio 共用同一份运行态（默认 Space + policy + 会话池）。
    mcp: Arc<McpState>,
    token: Option<String>,
}

/// `reticle mcp --http --port <p> [--token <t>]`
///
/// 2026-07-28 的 Streamable HTTP：单端点 `POST /mcp`、无会话、无批量、
/// 无 GET 流；旧版的 GET/DELETE 一律 405。
pub async fn serve_http(
    space: String,
    launch: LaunchOptions,
    policy: Policy,
    port: u16,
    token: Option<String>,
    opts: McpOptions,
) -> Result<u8> {
    let state = Arc::new(HttpState {
        mcp: McpState::new(space, launch, policy, opts),
        token,
    });
    let app = Router::new()
        .route(
            "/mcp",
            post(http_mcp)
                .get(http_not_allowed)
                .delete(http_not_allowed),
        )
        .with_state(state);
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", port))
        .await
        .map_err(|e| AbError::Kernel(format!("MCP HTTP 绑定 127.0.0.1:{port} 失败: {e}")))?;
    eprintln!("reticle mcp (streamable http) · http://127.0.0.1:{port}/mcp");
    tracing::info!(port, "MCP HTTP server 就绪（POST /mcp）");
    axum::serve(listener, app)
        .await
        .map_err(|e| AbError::other(format!("MCP HTTP 服务退出: {e}")))?;
    Ok(0)
}

pub(crate) async fn http_not_allowed() -> Response {
    (
        StatusCode::METHOD_NOT_ALLOWED,
        [(header::ALLOW, "POST")],
        "MCP endpoint accepts POST only (GET/DELETE streams and sessions were removed in 2026-07-28)\n",
    )
        .into_response()
}

pub(crate) async fn http_mcp(
    AxumState(st): AxumState<Arc<HttpState>>,
    headers: HeaderMap,
    body: String,
) -> Response {
    // Origin 校验：防 DNS rebinding（只允许本机来源）。
    if let Some(raw) = headers.get(header::ORIGIN) {
        match raw.to_str() {
            Ok(origin) if origin_allowed(origin) => {}
            // 非 UTF-8 的 Origin 不能静默放行（to_str().ok() 会跳过检查）。
            _ => return (StatusCode::FORBIDDEN, "invalid Origin\n").into_response(),
        }
    }
    if let Some(want) = &st.token {
        let got = headers
            .get(header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.strip_prefix("Bearer "))
            .map(str::trim);
        if got != Some(want.as_str()) {
            return (
                StatusCode::UNAUTHORIZED,
                "missing or invalid bearer token\n",
            )
                .into_response();
        }
    }

    let request: Value = match serde_json::from_str(&body) {
        Ok(v) => v,
        Err(e) => {
            return json_error(
                StatusCode::BAD_REQUEST,
                Value::Null,
                -32700,
                format!("JSON 解析失败: {e}"),
            )
        }
    };
    if !request.is_object() {
        return json_error(
            StatusCode::BAD_REQUEST,
            Value::Null,
            -32600,
            "请求必须是 JSON-RPC 对象（2026-07-28 不支持批量）".to_string(),
        );
    }
    let id = request.get("id").cloned().unwrap_or(Value::Null);
    let method = request
        .get("method")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let is_request = request.get("id").is_some();

    // HTTP 端点只讲 2026-07-28：initialize / ping 已从协议里移除 → 404 -32601。
    // （stdin/stdout 仍保留 initialize/ping，老客户端走 stdio。）
    if method == "initialize" || method == "ping" {
        return json_error(
            StatusCode::NOT_FOUND,
            id,
            -32601,
            format!("方法已移除: {method}"),
        );
    }

    // `_meta` 两个必填字段：protocolVersion + clientCapabilities。
    let requested = request
        .pointer("/params/_meta/io.modelcontextprotocol~1protocolVersion")
        .and_then(Value::as_str)
        .map(str::to_string);
    let has_caps = request
        .pointer("/params/_meta/io.modelcontextprotocol~1clientCapabilities")
        .is_some();
    let Some(requested) = requested else {
        return json_error(
            StatusCode::BAD_REQUEST,
            id,
            -32602,
            "缺少 params._meta.io.modelcontextprotocol/protocolVersion".to_string(),
        );
    };
    if !has_caps {
        return json_error(
            StatusCode::BAD_REQUEST,
            id,
            -32602,
            "缺少 params._meta.io.modelcontextprotocol/clientCapabilities".to_string(),
        );
    }
    // 镜像头校验先于版本判断：头/体不一致优先报 -32020。
    if let Some(resp) = validate_headers(&headers, &request) {
        return resp;
    }
    if !SUPPORTED_VERSIONS.contains(&requested.as_str()) {
        return version_error(id, &requested);
    }

    // 通知：202 + 空 body。
    if !is_request {
        return StatusCode::ACCEPTED.into_response();
    }

    let response = match method.as_str() {
        "server/discover" => rpc_ok(id, discover_result()),
        "tools/list" => rpc_ok(
            id,
            json!({
                "tools": tools(&st.mcp.opts),
                "resultType": "complete",
                "cacheScope": "public",
                "ttlMs": 60_000,
            }),
        ),
        "resources/list" => rpc_ok(
            id,
            json!({
                "resources": resources(),
                "resultType": "complete",
                "cacheScope": "public",
                "ttlMs": 60_000,
            }),
        ),
        "resources/read" => {
            let uri = request
                .pointer("/params/uri")
                .and_then(Value::as_str)
                .unwrap_or_default();
            match read_resource(uri) {
                Some(result) => rpc_ok(id, result),
                None => rpc_error(id, -32002, format!("未知 resource: {uri}")),
            }
        }
        "prompts/list" => rpc_ok(
            id,
            json!({
                "prompts": prompts(),
                "resultType": "complete",
                "cacheScope": "public",
                "ttlMs": 60_000,
            }),
        ),
        "prompts/get" => {
            let params = request.get("params").cloned().unwrap_or(Value::Null);
            match crate::mcp_mrtr::fixture_prompt_get(&params, &id) {
                Some(response) => return json_ok(response),
                None => {
                    return json_error(
                        StatusCode::BAD_REQUEST,
                        id,
                        -32602,
                        "未知 prompt".to_string(),
                    )
                }
            }
        }
        "skills/list" => rpc_ok(id, skills_list_result()),
        "skills/get" => {
            let uri = request
                .pointer("/params/uri")
                .and_then(Value::as_str)
                .unwrap_or_default();
            match skills_get_result(uri) {
                Some(result) => rpc_ok(id, result),
                None => {
                    return json_error(
                        StatusCode::BAD_REQUEST,
                        id,
                        -32602,
                        format!("未知 skill: {uri}"),
                    )
                }
            }
        }
        "resources/templates/list" => rpc_ok(
            id,
            json!({
                "resourceTemplates": [],
                "resultType": "complete",
                "cacheScope": "public",
                "ttlMs": 60_000,
            }),
        ),
        "tools/call" => call_tool(&st.mcp, request.get("params"), id).await,
        other => {
            return json_error(
                StatusCode::NOT_FOUND,
                id,
                -32601,
                format!("未知方法: {other}"),
            )
        }
    };
    json_ok(response)
}
