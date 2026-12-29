//! 官方 conformance（SEP-2322）的 8 个夹具工具与 prompts/get 夹具。
//!
//! 从 `mcp_mrtr.rs` 拆出，保持单文件 ≤600 行；默认不注册，只有
//! `RETICLE_MCP_TEST_FIXTURES=1` 时才出现在工具表里。

use super::{
    client_capabilities, fixture_state, has_capability, input_required, input_required_with_state,
    verify_fixture_state,
};
use crate::mcp::{rpc_error, rpc_ok};
use serde_json::{json, Value};

/// 官方 conformance 写死的 8 个夹具工具名。
pub const FIXTURE_TOOLS: [&str; 8] = [
    "test_input_required_result_elicitation",
    "test_input_required_result_sampling",
    "test_input_required_result_list_roots",
    "test_input_required_result_request_state",
    "test_input_required_result_multiple_inputs",
    "test_input_required_result_multi_round",
    "test_input_required_result_tampered_state",
    "test_input_required_result_capabilities",
];

/// 夹具里的 prompts/get 名字（`non-tool-request` 场景用）。
pub const FIXTURE_PROMPT: &str = "test_input_required_result_prompt";

/// 夹具开关：只有显式打开才注册（默认工具表 20 个不变）。
pub fn fixtures_enabled() -> bool {
    matches!(
        std::env::var("RETICLE_MCP_TEST_FIXTURES").as_deref(),
        Ok("1") | Ok("true") | Ok("yes") | Ok("on")
    )
}

/// 8 个夹具工具的 schema（都无必填参数）。
pub fn fixture_tools() -> Vec<Value> {
    FIXTURE_TOOLS
        .iter()
        .map(|name| {
            json!({
                "name": name,
                "description": "conformance 夹具：MRTR（SEP-2322）场景专用，仅 RETICLE_MCP_TEST_FIXTURES=1 时注册",
                "inputSchema": json!({
                    "$schema": "https://json-schema.org/draft/2020-12/schema",
                    "type": "object",
                    "properties": {},
                    "additionalProperties": false
                }),
                "annotations": {
                    "readOnlyHint": true,
                    "destructiveHint": false,
                    "idempotentHint": false,
                    "openWorldHint": false
                },
                "outputSchema": {"type": "object", "additionalProperties": true}
            })
        })
        .collect()
}

/// `prompts/list` 里的夹具提示词（只在夹具开关打开时出现）。
pub fn fixture_prompts() -> Vec<Value> {
    vec![json!({
        "name": FIXTURE_PROMPT,
        "description": "conformance 夹具：prompts/get 上的 MRTR（SEP-2322）",
        "arguments": []
    })]
}

/// `prompts/get` 的夹具实现：第一轮回 input_required，第二轮（带 inputResponses）回完整结果。
pub fn fixture_prompt_get(params: &Value, id: &Value) -> Option<Value> {
    if !fixtures_enabled() {
        return None;
    }
    let name = params
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if name != FIXTURE_PROMPT {
        return None;
    }
    let responses = params.get("inputResponses");
    match responses.and_then(|v| v.get("user_context")) {
        Some(response) if valid_elicit(response) => {
            let context = response
                .pointer("/content/context")
                .and_then(Value::as_str)
                .unwrap_or_default();
            Some(rpc_ok(
                id.clone(),
                json!({
                    "description": "conformance fixture prompt",
                    "messages": [{
                        "role": "user",
                        "content": {"type": "text", "text": format!("context: {context}")}
                    }],
                    "resultType": "complete",
                }),
            ))
        }
        Some(_) => Some(rpc_error(
            id.clone(),
            -32602,
            "inputResponses.user_context 结构非法".to_string(),
        )),
        None => Some(rpc_ok(id.clone(), input_required(&user_context_request()))),
    }
}

/// 夹具工具的 `tools/call` 分派；不是夹具就返回 `None`（交给正式工具表）。
pub fn fixture_call(name: &str, params: &Value, id: &Value) -> Option<Value> {
    if !FIXTURE_TOOLS.contains(&name) {
        return None;
    }
    let responses = params.get("inputResponses");
    let state = params.get("requestState").and_then(Value::as_str);
    let caps = client_capabilities(params);

    let out = match name {
        "test_input_required_result_elicitation" => elicit_round(responses, id),
        "test_input_required_result_sampling" => {
            match responses.and_then(|v| v.get("capital_question")) {
                Some(resp) if resp.is_object() => {
                    let text = resp
                        .pointer("/content/text")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    rpc_ok(
                        id.clone(),
                        json!({
                            "content": [{"type": "text", "text": text}],
                            "resultType": "complete",
                        }),
                    )
                }
                Some(_) => rpc_error(
                    id.clone(),
                    -32602,
                    "inputResponses.capital_question 结构非法".to_string(),
                ),
                None => rpc_ok(
                    id.clone(),
                    input_required(&json!({
                        "capital_question": {
                            "method": "sampling/createMessage",
                            "params": {
                                "messages": [{
                                    "role": "user",
                                    "content": {"type": "text", "text": "What is the capital of France?"}
                                }],
                                "maxTokens": 100
                            }
                        }
                    })),
                ),
            }
        }
        "test_input_required_result_list_roots" => {
            match responses.and_then(|v| v.get("client_roots")) {
                Some(resp) if resp.get("roots").map(Value::is_array).unwrap_or(false) => {
                    let roots = resp.get("roots").cloned().unwrap_or_else(|| json!([]));
                    let uris: Vec<String> = roots
                        .as_array()
                        .map(|arr| {
                            arr.iter()
                                .filter_map(|r| r.get("uri").and_then(Value::as_str))
                                .map(str::to_string)
                                .collect()
                        })
                        .unwrap_or_default();
                    rpc_ok(
                        id.clone(),
                        json!({
                            "content": [{"type": "text", "text": format!("roots: {}", uris.join(", "))}],
                            "resultType": "complete",
                        }),
                    )
                }
                Some(_) => rpc_error(
                    id.clone(),
                    -32602,
                    "inputResponses.client_roots 结构非法".to_string(),
                ),
                None => rpc_ok(
                    id.clone(),
                    input_required(&json!({
                        "client_roots": {"method": "roots/list", "params": {}}
                    })),
                ),
            }
        }
        "test_input_required_result_request_state" => {
            let request = json!({
                "confirm": {
                    "method": "elicitation/create",
                    "params": {
                        "message": "Please confirm",
                        "requestedSchema": {
                            "type": "object",
                            "properties": {"ok": {"type": "boolean"}},
                            "required": ["ok"]
                        }
                    }
                }
            });
            match state {
                None => rpc_ok(
                    id.clone(),
                    input_required_with_state(&request, &fixture_state("request_state")),
                ),
                Some(s) => {
                    if verify_fixture_state(s, "request_state") {
                        rpc_ok(
                            id.clone(),
                            json!({
                                "content": [{"type": "text", "text": "state-ok"}],
                                "resultType": "complete",
                            }),
                        )
                    } else {
                        rpc_error(id.clone(), -32602, "requestState 校验失败".to_string())
                    }
                }
            }
        }
        "test_input_required_result_multiple_inputs" => {
            let requests = json!({
                "user_name": {
                    "method": "elicitation/create",
                    "params": {
                        "message": "What is your name?",
                        "requestedSchema": {
                            "type": "object",
                            "properties": {"name": {"type": "string"}},
                            "required": ["name"]
                        }
                    }
                },
                "greeting": {
                    "method": "sampling/createMessage",
                    "params": {
                        "messages": [{
                            "role": "user",
                            "content": {"type": "text", "text": "Generate a greeting"}
                        }],
                        "maxTokens": 50
                    }
                },
                "client_roots": {"method": "roots/list", "params": {}}
            });
            let all_present = responses
                .map(|r| {
                    ["user_name", "greeting", "client_roots"]
                        .iter()
                        .all(|k| r.get(*k).is_some())
                })
                .unwrap_or(false);
            if all_present
                && state
                    .map(|s| verify_fixture_state(s, "multiple_inputs"))
                    .unwrap_or(false)
            {
                rpc_ok(
                    id.clone(),
                    json!({
                        "content": [{"type": "text", "text": "all inputs received"}],
                        "resultType": "complete",
                    }),
                )
            } else {
                rpc_ok(
                    id.clone(),
                    input_required_with_state(&requests, &fixture_state("multiple_inputs")),
                )
            }
        }
        "test_input_required_result_multi_round" => match (responses, state) {
            (Some(resp), Some(s)) if resp.get("step1").is_some() => {
                if !verify_fixture_state(s, "multi_round_1") {
                    rpc_error(id.clone(), -32602, "requestState 校验失败".to_string())
                } else {
                    let step2 = json!({
                        "step2": {
                            "method": "elicitation/create",
                            "params": {
                                "message": "Step 2: What is your favorite color?",
                                "requestedSchema": {
                                    "type": "object",
                                    "properties": {"color": {"type": "string"}},
                                    "required": ["color"]
                                }
                            }
                        }
                    });
                    rpc_ok(
                        id.clone(),
                        input_required_with_state(&step2, &fixture_state("multi_round_2")),
                    )
                }
            }
            (Some(resp), Some(s)) if resp.get("step2").is_some() => {
                if !verify_fixture_state(s, "multi_round_2") {
                    rpc_error(id.clone(), -32602, "requestState 校验失败".to_string())
                } else {
                    rpc_ok(
                        id.clone(),
                        json!({
                            "content": [{"type": "text", "text": "multi-round complete"}],
                            "resultType": "complete",
                        }),
                    )
                }
            }
            _ => {
                let step1 = json!({
                    "step1": {
                        "method": "elicitation/create",
                        "params": {
                            "message": "Step 1: What is your name?",
                            "requestedSchema": {
                                "type": "object",
                                "properties": {"name": {"type": "string"}},
                                "required": ["name"]
                            }
                        }
                    }
                });
                rpc_ok(
                    id.clone(),
                    input_required_with_state(&step1, &fixture_state("multi_round_1")),
                )
            }
        },
        "test_input_required_result_tampered_state" => match state {
            None => rpc_ok(
                id.clone(),
                input_required_with_state(
                    &json!({
                        "confirm": {
                            "method": "elicitation/create",
                            "params": {
                                "message": "Please confirm",
                                "requestedSchema": {
                                    "type": "object",
                                    "properties": {"ok": {"type": "boolean"}},
                                    "required": ["ok"]
                                }
                            }
                        }
                    }),
                    &fixture_state("tampered"),
                ),
            ),
            Some(s) => {
                if verify_fixture_state(s, "tampered") {
                    rpc_ok(
                        id.clone(),
                        json!({
                            "content": [{"type": "text", "text": "state-ok"}],
                            "resultType": "complete",
                        }),
                    )
                } else {
                    rpc_error(id.clone(), -32602, "requestState 校验失败".to_string())
                }
            }
        },
        "test_input_required_result_capabilities" => {
            // 只发客户端声明过的能力对应的 inputRequests
            let mut requests = serde_json::Map::new();
            if has_capability(&caps, "elicitation") {
                requests.insert(
                    "user_name".to_string(),
                    json!({
                        "method": "elicitation/create",
                        "params": {
                            "message": "What is your name?",
                            "requestedSchema": {
                                "type": "object",
                                "properties": {"name": {"type": "string"}},
                                "required": ["name"]
                            }
                        }
                    }),
                );
            }
            if has_capability(&caps, "sampling") {
                requests.insert(
                    "capital_question".to_string(),
                    json!({
                        "method": "sampling/createMessage",
                        "params": {
                            "messages": [{
                                "role": "user",
                                "content": {"type": "text", "text": "What is the capital of France?"}
                            }],
                            "maxTokens": 100
                        }
                    }),
                );
            }
            if has_capability(&caps, "roots") {
                requests.insert(
                    "client_roots".to_string(),
                    json!({"method": "roots/list", "params": {}}),
                );
            }
            if requests.is_empty() {
                rpc_error(
                    id.clone(),
                    -32021,
                    "客户端没有声明 elicitation / sampling / roots 能力".to_string(),
                )
            } else {
                rpc_ok(id.clone(), input_required(&Value::Object(requests)))
            }
        }
        _ => return None,
    };
    Some(out)
}

fn elicit_round(responses: Option<&Value>, id: &Value) -> Value {
    match responses.and_then(|r| r.get("user_name")) {
        // 结构非法（数字 / null / 缺字段）→ JSON-RPC error（validate-input 场景）
        Some(response) if !valid_elicit(response) => rpc_error(
            id.clone(),
            -32602,
            "inputResponses.user_name 结构非法".to_string(),
        ),
        // 合法响应 → 完成
        Some(response) => {
            let name = response
                .pointer("/content/name")
                .and_then(Value::as_str)
                .unwrap_or_default();
            rpc_ok(
                id.clone(),
                json!({
                    "content": [{"type": "text", "text": format!("Hello, {name}!")}],
                    "resultType": "complete",
                }),
            )
        }
        // 没有这个键（可能只有别的错键）→ 重新问一遍（missing-input-response 场景）
        None => rpc_ok(id.clone(), input_required(&user_name_request())),
    }
}

fn user_name_request() -> Value {
    json!({
        "user_name": {
            "method": "elicitation/create",
            "params": {
                "message": "What is your name?",
                "requestedSchema": {
                    "type": "object",
                    "properties": {"name": {"type": "string"}},
                    "required": ["name"]
                }
            }
        }
    })
}

fn user_context_request() -> Value {
    json!({
        "user_context": {
            "method": "elicitation/create",
            "params": {
                "message": "What context should the prompt use?",
                "requestedSchema": {
                    "type": "object",
                    "properties": {"context": {"type": "string"}},
                    "required": ["context"]
                }
            }
        }
    })
}

/// ElicitResult 的最小结构校验：action ∈ accept/decline/cancel，accept 时要带 content 对象。
fn valid_elicit(value: &Value) -> bool {
    let Some(obj) = value.as_object() else {
        return false;
    };
    match obj.get("action").and_then(Value::as_str) {
        Some("accept") => obj.get("content").map(Value::is_object).unwrap_or(false),
        Some("decline") | Some("cancel") => true,
        _ => false,
    }
}
