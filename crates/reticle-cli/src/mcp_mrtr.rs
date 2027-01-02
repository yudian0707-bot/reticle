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
use std::sync::OnceLock;

use base64::Engine as _;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::mcp::tool_error;

// 0.11.0：官方 conformance 夹具默认**编出生产二进制**（`--features mcp-conformance` 才带）。
#[cfg(feature = "mcp-conformance")]
#[path = "mcp_mrtr_fixtures.rs"]
mod fixtures;
#[cfg(feature = "mcp-conformance")]
pub use fixtures::*;

#[cfg(not(feature = "mcp-conformance"))]
mod fixtures_off {
    use serde_json::Value;
    pub fn fixtures_enabled() -> bool {
        false
    }
    pub fn fixture_tools() -> Vec<Value> {
        Vec::new()
    }
    pub fn fixture_prompts() -> Vec<Value> {
        Vec::new()
    }
    pub fn fixture_prompt_get(_p: &Value, _id: &Value) -> Option<Value> {
        None
    }
    pub fn fixture_call(_name: &str, _params: &Value, _id: &Value) -> Option<Value> {
        None
    }
}
#[cfg(not(feature = "mcp-conformance"))]
pub use fixtures_off::*;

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
#[cfg(feature = "mcp-conformance")]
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

/// 页面 URL → `scheme://host[:port]`（origin）；解析失败返回 `"null"`。
pub fn origin_of(url: &str) -> String {
    match url::Url::parse(url.trim()) {
        Ok(u) => u.origin().ascii_serialization(),
        Err(_) => "null".to_string(),
    }
}

/// 已用过的 `jti`（防重放）：key = jti，value = 过期时间（ms，随 TTL 清理）。
static USED_JTI: OnceLock<std::sync::Mutex<std::collections::HashMap<String, u64>>> =
    OnceLock::new();

/// 原子认领一个 jti：首次见返回 false（可用），重复出现返回 true（重放）。
fn jti_replayed(jti: &str, exp: u64) -> bool {
    let map = USED_JTI.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()));
    let mut guard = map.lock().unwrap_or_else(|e| e.into_inner());
    let now = now_ms();
    guard.retain(|_, e| *e > now);
    if guard.contains_key(jti) {
        return true;
    }
    guard.insert(jti.to_string(), exp);
    false
}

/// 真·点击审批用的 requestState：`{v:2,tool,target,space,origin,jti,exp}` + HMAC-SHA256。
///
/// 绑定 `space` + 页面 `origin` 防「批准 A 页面、拿去点 B 页面」；随机单次 `jti`
/// 让同一份 state 只能成功用一次（重放被内存 TTL 集合拒绝）。
pub fn new_click_state(
    tool: &str,
    target: &str,
    space: &str,
    origin: &str,
) -> Result<String, String> {
    let exp = now_ms().saturating_add(APPROVAL_TTL_MS);
    let mut raw = [0u8; 12];
    getrandom::fill(&mut raw).map_err(|e| format!("生成 jti 失败: {e}"))?;
    let jti: String = raw.iter().map(|b| format!("{b:02x}")).collect();
    let payload = json!({
        "v": 2,
        "tool": tool,
        "target": target,
        "space": space,
        "origin": origin,
        "jti": jti,
        "exp": exp
    });
    sign_state(&payload)
}

/// 校验点击审批的 requestState；失败返回原因（不执行动作）。
pub fn verify_click_state(
    state: &str,
    tool: &str,
    target: &str,
    space: &str,
    origin: &str,
) -> Result<(), String> {
    let payload = verify_state(state)?;
    if payload.get("v").and_then(Value::as_u64) != Some(2) {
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
    let got_space = payload
        .get("space")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if got_space != space {
        return Err(format!(
            "requestState 与 Space 不一致（state 是 {got_space}，本次是 {space}）"
        ));
    }
    let got_origin = payload
        .get("origin")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if got_origin != origin {
        return Err(format!(
            "requestState 与页面 origin 不一致（state 是 {got_origin}，当前是 {origin}）"
        ));
    }
    let exp = payload.get("exp").and_then(Value::as_u64).unwrap_or(0);
    if exp < now_ms() {
        return Err("requestState 已过期（审批超过 120 秒）".to_string());
    }
    let jti = payload
        .get("jti")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if jti.is_empty() {
        return Err("requestState 缺少 jti".to_string());
    }
    if jti_replayed(jti, exp) {
        return Err("requestState 已被使用过（防重放）".to_string());
    }
    Ok(())
}

/// 夹具用：按用途派生一个签名 state（保证 tampered 场景能被识别）。
#[cfg(feature = "mcp-conformance")]
pub(crate) fn fixture_state(purpose: &str) -> String {
    let payload =
        json!({"v": 1, "fixture": purpose, "exp": now_ms().saturating_add(APPROVAL_TTL_MS)});
    sign_state(&payload).unwrap_or_default()
}

#[cfg(feature = "mcp-conformance")]
pub(crate) fn verify_fixture_state(state: &str, purpose: &str) -> bool {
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
/// `OnceLock` 缓存避免每次签名都读盘；创建用 `create_new(true)` 消除并发覆写竞态
/// （两个进程同时启动时只有一个能创建成功，另一个读它写好的那份）。
static APPROVAL_KEY: OnceLock<Vec<u8>> = OnceLock::new();

fn approval_key() -> Result<Vec<u8>, String> {
    if let Some(key) = APPROVAL_KEY.get() {
        return Ok(key.clone());
    }
    let path = approval_key_path();
    let key = load_or_create_key(&path)?;
    let _ = APPROVAL_KEY.set(key.clone());
    Ok(key)
}

fn load_or_create_key(path: &std::path::Path) -> Result<Vec<u8>, String> {
    if let Ok(bytes) = std::fs::read(path) {
        if bytes.len() >= 32 {
            return Ok(bytes);
        }
    }
    let mut key = vec![0u8; 32];
    getrandom::fill(&mut key).map_err(|e| format!("生成审批 key 失败: {e}"))?;
    if let Some(dir) = path.parent() {
        let _ = reticle_core::paths::ensure_dir(dir);
    }
    match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
    {
        Ok(mut file) => {
            file.write_all(&key)
                .map_err(|e| format!("写审批 key 失败: {e}"))?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt as _;
                let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
            }
            Ok(key)
        }
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            // 并发创建：另一个线程/进程先落盘了，读它的那份（等它写完）。
            for _ in 0..50 {
                if let Ok(bytes) = std::fs::read(path) {
                    if bytes.len() >= 32 {
                        return Ok(bytes);
                    }
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            Err("approval.key 并发创建后仍读不到完整 key".to_string())
        }
        Err(e) => Err(format!("写审批 key 失败: {e}")),
    }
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
