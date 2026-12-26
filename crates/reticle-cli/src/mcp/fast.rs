use super::*;
use serde_json::{json, Value};

/// 不碰浏览器的协议方法（initialize / 列表 / 资源 / skills）。
pub(crate) fn fast_response(
    st: &McpState,
    method: &str,
    request: &Value,
    id: &Value,
) -> Option<Value> {
    // tools/call 要走会话池（异步 + 可取消），不在这里就地处理。
    if method == "tools/call" {
        return None;
    }
    let id = id.clone();
    let response = match method {
        "initialize" => {
            let requested = request
                .pointer("/params/protocolVersion")
                .and_then(Value::as_str)
                .unwrap_or_default();
            rpc_ok(
                id,
                json!({
                    "protocolVersion": negotiate(requested),
                    "capabilities": capabilities(),
                    "serverInfo": {"name": "reticle", "version": reticle_core::VERSION},
                    "instructions": INSTRUCTIONS,
                    "resultType": "complete",
                }),
            )
        }
        "server/discover" => rpc_ok(id, discover_result()),
        "ping" => rpc_ok(id, json!({"resultType": "complete"})),
        "tools/list" => rpc_ok(
            id,
            json!({
                "tools": tools(&st.opts),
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
                Some(response) => response,
                None => rpc_error(
                    id,
                    -32602,
                    format!(
                        "未知 prompt: {}",
                        params
                            .get("name")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                    ),
                ),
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
                None => rpc_error(id, -32602, format!("未知 skill: {uri}")),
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
        other => rpc_error(id, -32601, format!("未知方法: {other}")),
    };
    Some(response)
}
