use super::*;
use reticle_core::action::Approval;
use reticle_core::agent::Policy;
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
    if crate::mcp_mrtr::fixtures_enabled() {
        if let Some(response) = crate::mcp_mrtr::fixture_call(name, params, &id) {
            return response;
        }
    }
    if !st.opts.tools.allows(name, st.opts.allow_attach) {
        return rpc_ok(
            id,
            tool_error(&AbError::BadArg(format!(
                "未知工具: {name}（当前 --tools {} 档位未注册；可切 --tools full）",
                st.opts.tools.as_str()
            ))),
        );
    }

    // `run` 允许把 space/observe/approve 写在顶层或嵌套 `args` 里；顶层显式传入优先于嵌套。
    let nested = if name == "run" {
        args.get("args").filter(|v| v.is_object())
    } else {
        None
    };
    let space = arg_str(&args, "space")
        .or_else(|| nested.and_then(|n| arg_str(n, "space")))
        .unwrap_or(&st.space)
        .to_string();
    let mut policy = st.policy.clone();
    if arg_bool(&args, "block_trackers") || nested.is_some_and(|n| arg_bool(n, "block_trackers")) {
        policy.block_trackers = true;
    }
    if arg_bool(&args, "block_private_network")
        || nested.is_some_and(|n| arg_bool(n, "block_private_network"))
    {
        policy.block_private_network = true;
    }
    let approval = if args.get("approve").is_some() {
        approval_of(&args)
    } else if let Some(n) = nested.filter(|n| n.get("approve").is_some()) {
        approval_of(n)
    } else {
        Approval::Deny
    };
    let since = reticle_core::events::now_ms();
    let want_observe = if args.get("observe").is_some() {
        arg_bool(&args, "observe")
    } else {
        nested.is_some_and(|n| arg_bool(n, "observe"))
    };

    let result: Result<Value> = if name == "run" {
        match exec_run_tool(st, &space, &policy, approval, &id, params, &args).await {
            RunOutcome::Respond(response) => return response,
            RunOutcome::Done(res) => res,
        }
    } else {
        match exec_named_tool(st, &space, &policy, approval, &id, params, name, &args).await {
            RunOutcome::Respond(response) => return response,
            RunOutcome::Done(res) => res,
        }
    };

    match result {
        Ok(mut value) => {
            // MCP `outputSchema` 约定返回对象（script / run(ops) 的数组包一层对象，保证 observe 与 schema 合规）。
            if let Value::Array(results) = value {
                value = json!({
                    "ok": true,
                    "space": space,
                    "count": results.len(),
                    "results": results,
                });
            }
            if want_observe {
                if let Some(obj) = value.as_object_mut() {
                    obj.insert("observe".to_string(), observe_summary(&space, since));
                }
            }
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

enum RunOutcome {
    Respond(Value),
    Done(Result<Value>),
}

/// 执行命名工具（先校验 click.action → MRTR 闸门 → precheck + SSRF 预检 → 执行）。
#[allow(clippy::too_many_arguments)]
async fn exec_named_tool(
    st: &McpState,
    space: &str,
    policy: &Policy,
    approval: Approval,
    id: &Value,
    params: &Value,
    name: &str,
    args: &Value,
) -> RunOutcome {
    let mut effective = approval;
    let gated_tool = match name {
        "dblclick" => Some("dblclick"),
        "type" if arg_bool(args, "submit") => Some("type_submit"),
        "click" => match args.get("action") {
            None | Some(Value::Null) => Some("click"),
            Some(Value::String(s)) => match s.as_str() {
                "click" => Some("click"),
                "dblclick" => Some("dblclick"),
                "hover" => None,
                other => {
                    return RunOutcome::Done(Err(AbError::BadArg(format!(
                        "click 的 action 只支持 click | dblclick | hover，收到: {other}"
                    ))))
                }
            },
            Some(_) => {
                return RunOutcome::Done(Err(AbError::BadArg(
                    "click 的 action 必须是字符串（click | dblclick | hover）".to_string(),
                )))
            }
        },
        _ => None,
    };
    if let Some(gtool) = gated_tool {
        if approval == Approval::Deny {
            let Some(target) = arg_str(args, "target") else {
                return RunOutcome::Respond(rpc_ok(
                    id.clone(),
                    tool_error(&AbError::BadArg(format!("{name} 缺少 target"))),
                ));
            };
            match gate_action(st, space, id, params, gtool, target).await {
                Ok(Gated::Execute) => effective = Approval::Auto,
                Ok(Gated::Respond(response)) => return RunOutcome::Respond(response),
                Err(e) => return RunOutcome::Respond(rpc_ok(id.clone(), tool_error(&e))),
            }
        }
    }

    let res = match name {
        "spaces" => Ok(reticle_core::space::spaces_overview().await),
        "observe_query" => observe_query_tool(space, args),
        "webmcp" => webmcp_tool(st, space, policy, effective, args).await,
        "connect" => connect_tool(st, space, args).await,
        "snapshot" => snapshot_tool(st, space, policy, effective, args).await,
        "screenshot" => screenshot_tool(st, space, args).await,
        _ => match op_from_tool(name, args) {
            Ok(Some(op)) => {
                if let Err(e) = reticle_core::agent::cmd::precheck(policy, &op) {
                    return RunOutcome::Respond(rpc_ok(id.clone(), tool_error(&e)));
                }
                if let Err(e) = reticle_core::agent::cmd::precheck_ssrf(policy, &op).await {
                    return RunOutcome::Respond(rpc_ok(id.clone(), tool_error(&e)));
                }
                let launch_override = match arg_str(args, "engine") {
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
                        Err(e) => return RunOutcome::Respond(rpc_ok(id.clone(), tool_error(&e))),
                    },
                    None => None,
                };
                match &launch_override {
                    Some(l) => st
                        .pool
                        .exec_with_launch(space, policy, effective, l, op)
                        .await
                        .map(|reply| reply.json),
                    None => st
                        .pool
                        .exec(space, policy, effective, op)
                        .await
                        .map(|reply| reply.json),
                }
            }
            Ok(None) => Err(AbError::BadArg(format!("未知工具: {name}"))),
            Err(e) => Err(e),
        },
    };
    RunOutcome::Done(res)
}

/// `minimal` 档的 `run` 工具：支持单条 `op`（可配 `args` 或平铺字段）或批量 `ops` 数组。
async fn exec_run_tool(
    st: &McpState,
    space: &str,
    policy: &Policy,
    approval: Approval,
    id: &Value,
    params: &Value,
    args: &Value,
) -> RunOutcome {
    if args.get("ops").is_some() && arg_str(args, "op").is_none() {
        return exec_named_tool(st, space, policy, approval, id, params, "script", args).await;
    }
    let Some(raw_op) = arg_str(args, "op") else {
        return RunOutcome::Done(Err(AbError::BadArg(
            "run 需要 op（单条动作名）或 ops（批量动作数组）".to_string(),
        )));
    };
    let sub_args = merge_run_args(args, raw_op);
    let canonical = match raw_op {
        "wait-for" => "wait_for",
        "cdp-raw" => "cdp_raw",
        other => other,
    };
    exec_named_tool(
        st, space, policy, approval, id, params, canonical, &sub_args,
    )
    .await
}
