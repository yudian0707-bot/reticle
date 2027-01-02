use super::*;
use reticle_core::action::Approval;
use reticle_core::error::{AbError, Result};
use serde_json::{json, Value};

/// MCP `tools/call`：全部工具经 `SessionPool` + `cmd::exec` 执行。
pub(crate) async fn call_tool(st: &McpState, params: Option<&Value>, id: Value) -> Value {
    let Some(params) = params else {
        return rpc_error(id, -32602, "tools/call 缺少 params".to_string());
    };
    let name = params.get("name").and_then(Value::as_str).unwrap_or("");
    let args = params
        .get("arguments")
        .cloned()
        .unwrap_or_else(|| json!({}));
    if !args.is_object() {
        return rpc_error(id, -32602, "arguments 必须是 JSON 对象".to_string());
    }
    // 官方 conformance 夹具（默认不注册；只有 RETICLE_MCP_TEST_FIXTURES=1 才走到）
    if crate::mcp_mrtr::fixtures_enabled() {
        if let Some(response) = crate::mcp_mrtr::fixture_call(name, params, &id) {
            return response;
        }
    }
    // 档位闸门：--tools core 时 full 档才有的 6 个工具真的不能调用。
    if !tool_tier_allows(st, name) {
        return rpc_ok(
            id,
            tool_error(&AbError::BadArg(format!(
                "未知工具: {name}（当前 --tools 档位不允许；默认 full 档才有）"
            ))),
        );
    }
    let space = arg_str(&args, "space").unwrap_or(&st.space).to_string();
    let mut policy = st.policy.clone();
    // per-call 网络防护开关（open.block_trackers / fetch.block_private_network 等参数）
    if arg_bool(&args, "block_trackers") {
        policy.block_trackers = true;
    }
    if arg_bool(&args, "block_private_network") {
        policy.block_private_network = true;
    }
    let approval = approval_of(&args);
    let since = reticle_core::events::now_ms();
    let want_observe = arg_bool(&args, "observe");

    // click / dblclick：Deny 时先过 MRTR/危险闸门；Auto/Gui 直接交给 cmd 层。
    let mut effective = approval;
    if matches!(name, "click" | "dblclick") && approval == Approval::Deny {
        let Some(target) = arg_str(&args, "target") else {
            return rpc_ok(
                id,
                tool_error(&AbError::BadArg(format!("{name} 缺少 target"))),
            );
        };
        match gate_action(st, &space, &id, params, name, target).await {
            Ok(Gated::Execute) => effective = Approval::Auto,
            Ok(Gated::Respond(response)) => return response,
            Err(e) => return rpc_ok(id, tool_error(&e)),
        }
    }

    let result: Result<Value> = match name {
        // 全机 Space 概览：不需要目标 Space 存活，也不该占一条会话。
        "spaces" => Ok(reticle_core::space::spaces_overview().await),
        "tab" => tab_tool(st, &space, &policy, effective, &args).await,
        "observe_query" => observe_query_tool(&space, &args),
        "webmcp" => webmcp_tool(st, &space, &args).await,
        "connect" => connect_tool(st, &space, &args).await,
        "snapshot" => snapshot_tool(st, &space, &policy, effective, &args).await,
        "screenshot" => screenshot_tool(st, &space, &args).await,
        _ => match op_from_tool(name, &args) {
            Ok(Some(op)) => {
                // --block-private-network：在取会话/起浏览器之前先做 SSRF 预检。
                if let Err(e) = reticle_core::agent::cmd::precheck_ssrf(&policy, &op).await {
                    return rpc_ok(id, tool_error(&e));
                }
                // 可选 per-call 引擎意图（open 的 engine 参数）：只影响新建 Space。
                let launch_override = match arg_str(&args, "engine") {
                    Some(eng) => match reticle_core::kernel::EngineChoice::parse(eng) {
                        Ok(c) => {
                            let mut l = st.pool.launch().clone();
                            l.engine = c;
                            l.engine_explicit = true;
                            if l.engine == reticle_core::kernel::EngineChoice::Auto && !l.headless {
                                l.engine = reticle_core::kernel::EngineChoice::Chromium;
                            }
                            Some(l)
                        }
                        Err(e) => return rpc_ok(id, tool_error(&e)),
                    },
                    None => None,
                };
                match &launch_override {
                    Some(l) => st
                        .pool
                        .exec_with_launch(&space, &policy, effective, l, op)
                        .await
                        .map(|reply| reply.json),
                    None => st
                        .pool
                        .exec(&space, &policy, effective, op)
                        .await
                        .map(|reply| reply.json),
                }
            }
            Ok(None) => Err(AbError::BadArg(format!("未知工具: {name}"))),
            Err(e) => Err(e),
        },
    };

    match result {
        Ok(mut value) => {
            if want_observe {
                if let Some(obj) = value.as_object_mut() {
                    obj.insert("observe".to_string(), observe_summary(&space, since));
                }
            }
            // 截图：把 base64 从文本 JSON 里摘出来，单独作为 image 内容返回。
            let image = value
                .as_object_mut()
                .and_then(|obj| obj.remove("_image"))
                .and_then(|v| v.as_str().map(str::to_string));
            let text = serde_json::to_string(&value).unwrap_or_default();
            let mut content = vec![json!({"type": "text", "text": text})];
            if let Some(data) = image {
                content.push(json!({"type": "image", "data": data, "mimeType": "image/png"}));
            }
            rpc_ok(
                id,
                json!({
                    "content": content,
                    "isError": false,
                    "resultType": "complete",
                    "structuredContent": value,
                }),
            )
        }
        Err(e) => rpc_ok(id, tool_error(&e)),
    }
}

/// 档位闸门：`--tools core` 时拒绝 full 档才有的 6 个工具；未 `--allow-attach` 时拒绝 `connect`。
fn tool_tier_allows(st: &McpState, name: &str) -> bool {
    const FULL_ONLY: [&str; 6] = [
        "tab",
        "observe_query",
        "webmcp",
        "highlight",
        "read",
        "emulate",
    ];
    if FULL_ONLY.contains(&name) && st.opts.tools == ToolsTier::Core {
        return false;
    }
    if name == "connect" && !st.opts.allow_attach {
        return false;
    }
    true
}
