use super::*;
use reticle_core::action::Approval;
use reticle_core::agent::cmd::Op as CmdOp;
use reticle_core::agent::Policy;
use reticle_core::error::Result;
use serde_json::{json, Value};

/// `snapshot` 工具：与 CLI `--json` / 文本两种形态保持一致。
///
/// `format=json` → 直接回快照 JSON；`format=text`（默认）→ `{ok, space, text, url}`
/// （文本在 `Reply.raw` 里，不在 `Reply.json`）。
pub(crate) async fn snapshot_tool(
    st: &McpState,
    space: &str,
    policy: &Policy,
    approval: Approval,
    args: &Value,
) -> Result<Value> {
    let format = arg_str(args, "format").unwrap_or("text").to_string();
    let op = CmdOp::Snapshot {
        format: format.clone(),
        scope: arg_str(args, "scope").unwrap_or("page").to_string(),
        diff: arg_bool(args, "diff"),
        raw_clickable: arg_bool(args, "raw_clickable"),
        root: arg_str(args, "root").map(str::to_string),
        no_closed_shadow: arg_bool(args, "no_closed_shadow"),
        interactive: arg_bool(args, "interactive"),
        depth: args
            .get("depth")
            .and_then(Value::as_u64)
            .and_then(|v| u32::try_from(v).ok()),
    };
    let reply = st.pool.exec(space, policy, approval, op).await?;
    if format.eq_ignore_ascii_case("json") {
        return Ok(reply.json);
    }
    let url = reply.json.get("url").cloned().unwrap_or(Value::Null);
    Ok(json!({
        "ok": true,
        "space": space,
        "text": reply.raw.unwrap_or_default(),
        "url": url,
    }))
}

/// `screenshot` 工具：走同一条会话池连接，再把 PNG 读成 base64 塞进 `_image`。
pub(crate) async fn screenshot_tool(st: &McpState, space: &str, args: &Value) -> Result<Value> {
    let op = CmdOp::Screenshot {
        out: arg_str(args, "out").map(str::to_string),
        annotate: arg_bool(args, "annotate"),
        target: arg_str(args, "target").map(str::to_string),
    };
    let reply = st.pool.exec(space, &st.policy, Approval::Deny, op).await?;
    let path = reply
        .json
        .get("path")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let encoded = std::fs::read(&path)
        .ok()
        .map(|bytes| base64::engine::general_purpose::STANDARD.encode(bytes));
    let mut value = reply.json.clone();
    if let (Some(obj), Some(data)) = (value.as_object_mut(), encoded) {
        obj.insert("_image".to_string(), json!(data));
    }
    Ok(value)
}

// ---------------------------------------------------------------------------
// Streamable HTTP 传输（2026-07-28）
// ---------------------------------------------------------------------------
