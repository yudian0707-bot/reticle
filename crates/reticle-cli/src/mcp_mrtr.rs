//! MRTR（`InputRequiredResult`）+ 官方 conformance 测试夹具。
//!
//! MCP `2026-07-28` 的 MRTR（SEP-2322）是**无状态**审批：
//! 1. 危险动作第一次调用 → 返回 `resultType:"input_required"` + `inputRequests`（elicitation 表单）
//!    + 带 HMAC 的 `requestState`；
//! 2. 客户端补 `inputResponses`（原样回显 `requestState`）用**新的 JSON-RPC id** 重试 → 执行；
//! 3. `requestState` 被视作攻击者可控输入：验签失败/过期/换了动作都拒绝。
//!
//! 另外，官方 conformance 的 14 个 `input-required-result-*` 场景只对 8 个**写死名字**的 fixture
//! 工具发请求（`test_input_required_result_*`）。这些夹具默认不注册，只有
//! `RETICLE_MCP_TEST_FIXTURES=1` 时才出现在 `tools/list` 里，免得污染生产工具表。

use std::io::Write as _;
use std::path::PathBuf;

use base64::Engine as _;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::mcp::{rpc_error, rpc_ok, tool_error};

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

/// 读 `params._meta["io.modelcontextprotocol/clientCapabilities"]`（可能不存在）。
pub fn client_capabilities(params: &Value) -> Value {
    params
        .pointer("/_meta/io.modelcontextprotocol~1clientCapabilities")
        .cloned()
        .unwrap_or_else(|| json!({}))
}

/// 客户端有没有声明某个能力（`{}` 也算声明）。
pub fn has_capability(caps: &Value, name: &str) -> bool {
    caps.get(name).is_some()
}

// ---------------------------------------------------------------------------
// InputRequiredResult 与 requestState
// ---------------------------------------------------------------------------

/// 审批 requestState 的有效期。
const APPROVAL_TTL_MS: u64 = 120_000;

/// 拼一个最小 InputRequiredResult（不带 requestState）。
pub fn input_required(input_requests: &Value) -> Value {
    json!({
        "resultType": "input_required",
        "inputRequests": input_requests,
    })
}

/// 拼一个带 requestState 的 InputRequiredResult。
pub fn input_required_with_state(input_requests: &Value, state: &str) -> Value {
    json!({
        "resultType": "input_required",
        "inputRequests": input_requests,
        "requestState": state,
    })
}

/// 真·点击审批用的 requestState：`{v,tool,target,exp}` + HMAC-SHA256。
pub fn new_click_state(tool: &str, target: &str) -> Result<String, String> {
    let exp = now_ms().saturating_add(APPROVAL_TTL_MS);
    let payload = json!({"v": 1, "tool": tool, "target": target, "exp": exp});
    sign_state(&payload)
}

/// 校验点击审批的 requestState；失败返回原因（不执行动作）。
pub fn verify_click_state(state: &str, tool: &str, target: &str) -> Result<(), String> {
    let payload = verify_state(state)?;
    if payload.get("v").and_then(Value::as_u64) != Some(1) {
        return Err("requestState 版本不对".to_string());
    }
    let got_tool = payload
        .get("tool")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let got_target = payload
        .get("target")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if got_tool != tool || got_target != target {
        return Err(format!(
            "requestState 与本次动作不一致（state 是 {got_tool}:{got_target}，本次是 {tool}:{target}）"
        ));
    }
    let exp = payload.get("exp").and_then(Value::as_u64).unwrap_or(0);
    if exp < now_ms() {
        return Err("requestState 已过期（审批超过 120 秒）".to_string());
    }
    Ok(())
}

/// 夹具用：按用途派生一个签名 state（保证 tampered 场景能被识别）。
fn fixture_state(purpose: &str) -> String {
    let payload =
        json!({"v": 1, "fixture": purpose, "exp": now_ms().saturating_add(APPROVAL_TTL_MS)});
    sign_state(&payload).unwrap_or_default()
}

fn verify_fixture_state(state: &str, purpose: &str) -> bool {
    match verify_state(state) {
        Ok(payload) => payload.get("fixture").and_then(Value::as_str) == Some(purpose),
        Err(_) => false,
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn sign_state(payload: &Value) -> Result<String, String> {
    let key = approval_key()?;
    let body = serde_json::to_vec(payload).map_err(|e| e.to_string())?;
    let mac = hmac_sha256(&key, &body);
    let enc = base64::engine::general_purpose::URL_SAFE_NO_PAD;
    Ok(format!("{}.{}", enc.encode(&body), enc.encode(mac)))
}

fn verify_state(state: &str) -> Result<Value, String> {
    let (body_b64, mac_b64) = state
        .split_once('.')
        .ok_or_else(|| "requestState 格式非法".to_string())?;
    let enc = base64::engine::general_purpose::URL_SAFE_NO_PAD;
    let body = enc
        .decode(body_b64)
        .map_err(|_| "requestState 不是合法 base64url".to_string())?;
    let mac = enc
        .decode(mac_b64)
        .map_err(|_| "requestState 签名不是合法 base64url".to_string())?;
    let key = approval_key()?;
    let expect = hmac_sha256(&key, &body);
    if !constant_time_eq(&expect, &mac) {
        return Err("requestState 签名校验失败".to_string());
    }
    serde_json::from_slice(&body).map_err(|_| "requestState 内容不是合法 JSON".to_string())
}

/// 审批签名 key：`<reticle home>/approval.key`（32 字节随机；首次用时创建）。
///
/// 落地而不是进程内随机：HTTP 无会话，重试请求可能落到另一个进程/另一次启动。
fn approval_key() -> Result<Vec<u8>, String> {
    let path = approval_key_path();
    if let Ok(bytes) = std::fs::read(&path) {
        if bytes.len() >= 32 {
            return Ok(bytes);
        }
    }
    let mut key = vec![0u8; 32];
    getrandom::fill(&mut key).map_err(|e| format!("生成审批 key 失败: {e}"))?;
    if let Some(dir) = path.parent() {
        let _ = reticle_core::paths::ensure_dir(dir);
    }
    let mut file = std::fs::File::create(&path).map_err(|e| format!("写审批 key 失败: {e}"))?;
    file.write_all(&key)
        .map_err(|e| format!("写审批 key 失败: {e}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
    }
    Ok(key)
}

fn approval_key_path() -> PathBuf {
    reticle_core::paths::root_dir().join("approval.key")
}

/// HMAC-SHA256（只依赖 sha2，省一个 `hmac` 依赖）。
fn hmac_sha256(key: &[u8], message: &[u8]) -> [u8; 32] {
    const BLOCK: usize = 64;
    let mut block = [0u8; BLOCK];
    if key.len() > BLOCK {
        let digest = Sha256::digest(key);
        block[..32].copy_from_slice(&digest);
    } else {
        block[..key.len()].copy_from_slice(key);
    }
    let mut inner_pad = [0x36u8; BLOCK];
    let mut outer_pad = [0x5cu8; BLOCK];
    for i in 0..BLOCK {
        inner_pad[i] ^= block[i];
        outer_pad[i] ^= block[i];
    }
    let mut inner = Sha256::new();
    inner.update(inner_pad);
    inner.update(message);
    let inner_digest = inner.finalize();
    let mut outer = Sha256::new();
    outer.update(outer_pad);
    outer.update(inner_digest);
    let mut out = [0u8; 32];
    out.copy_from_slice(&outer.finalize());
    out
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// 审批被客户端「同意」了吗：`inputResponses.<key> = {action:"accept", content:{approve:true}}`。
pub fn approval_accepted(input_responses: &Value, key: &str) -> bool {
    let Some(resp) = input_responses.get(key) else {
        return false;
    };
    if resp.get("action").and_then(Value::as_str) != Some("accept") {
        return false;
    }
    resp.pointer("/content/approve")
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

/// 点击类审批用的 elicitation 请求体。
pub fn approval_request(message: &str) -> Value {
    json!({
        "method": "elicitation/create",
        "params": {
            "mode": "form",
            "message": message,
            "requestedSchema": {
                "type": "object",
                "properties": {"approve": {"type": "boolean", "default": false}},
                "required": ["approve"]
            }
        }
    })
}

/// 审批被拒绝时的完整结果（与既有 blocked 口径一致：isError + exit_code 5）。
pub fn approval_denied(reason: &str) -> Value {
    tool_error(&reticle_core::error::AbError::Policy(reason.to_string()))
}
