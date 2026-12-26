use super::*;
use reticle_core::agent::cmd;
use reticle_core::error::Result;
use serde_json::{json, Value};

/// click / dblclick 的审批闸门（MRTR）结果。
pub(crate) enum Gated {
    /// 这一轮不执行动作：直接把这条完整的 JSON-RPC 响应发出去
    /// （第一轮 `input_required`，或审批被拒的 blocked 结果）。
    Respond(Value),
    /// 放行：调用方用 `Approval::Auto` 真正执行。
    Execute,
}

/// 危险动作的 MRTR 闸门。
///
/// 语义与 0.5.0 一致：危险动作 + 客户端声明 `elicitation` → 第一轮 `input_required`；
/// 带 `inputResponses` + 原样 `requestState` 且校验通过 → 执行；否则 blocked。
/// 与旧实现的区别：危险预检走**会话池里已有的那条连接**，不再为一次预检新开会话。
pub(crate) async fn gate_action(
    st: &McpState,
    space: &str,
    id: &Value,
    params: &Value,
    tool: &str,
    target: &str,
) -> Result<Gated> {
    let entry = st.pool.get(space).await?;
    let (danger, reason) = {
        let guard = entry.sess.lock().await;
        cmd::danger_of(&guard, target).await?
    };
    if !danger {
        return Ok(Gated::Execute);
    }
    if let Some(responses) = params.get("inputResponses") {
        let Some(state) = params.get("requestState").and_then(Value::as_str) else {
            return Ok(Gated::Respond(rpc_error(
                id.clone(),
                -32602,
                "缺少 requestState（审批状态必须原样回显）".to_string(),
            )));
        };
        if let Err(e) = crate::mcp_mrtr::verify_click_state(state, tool, target) {
            return Ok(Gated::Respond(rpc_error(
                id.clone(),
                -32602,
                format!("requestState 校验失败: {e}"),
            )));
        }
        if crate::mcp_mrtr::approval_accepted(responses, "approval") {
            return Ok(Gated::Execute);
        }
        let denied =
            crate::mcp_mrtr::approval_denied(&format!("{tool} {target} 未获批准（{reason}）"));
        return Ok(Gated::Respond(rpc_ok(id.clone(), denied)));
    }
    let caps = crate::mcp_mrtr::client_capabilities(params);
    if !crate::mcp_mrtr::has_capability(&caps, "elicitation") {
        // 客户端不会 elicitation：不发它不支持的请求，退回「未批准」语义。
        let denied =
            crate::mcp_mrtr::approval_denied(&format!("{tool} {target} 需要批准（{reason}）"));
        return Ok(Gated::Respond(rpc_ok(id.clone(), denied)));
    }
    let state = match crate::mcp_mrtr::new_click_state(tool, target) {
        Ok(state) => state,
        Err(e) => {
            return Ok(Gated::Respond(rpc_error(
                id.clone(),
                -32603,
                format!("生成 requestState 失败: {e}"),
            )))
        }
    };
    let message = format!("reticle: {tool} {target} 需要批准（{reason}）");
    let result = crate::mcp_mrtr::input_required_with_state(
        &json!({"approval": crate::mcp_mrtr::approval_request(&message)}),
        &state,
    );
    Ok(Gated::Respond(rpc_ok(id.clone(), result)))
}
