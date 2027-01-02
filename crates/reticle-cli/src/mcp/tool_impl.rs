use super::*;
use reticle_core::action::Approval;
use reticle_core::agent::cmd::EmulateArgs as CmdEmulateArgs;
use reticle_core::agent::cmd::Op as CmdOp;
use reticle_core::agent::Policy;
use reticle_core::error::{AbError, Result};
use serde_json::{json, Value};

/// `tab` 工具：统一走 `Op::Tab`（与 CLI 同一份实现）。
pub(crate) async fn tab_tool(
    st: &McpState,
    space: &str,
    policy: &Policy,
    approval: Approval,
    args: &Value,
) -> Result<Value> {
    let op = CmdOp::Tab {
        action: arg_str(args, "action").unwrap_or("list").to_string(),
        target: arg_str(args, "target").map(str::to_string),
        url: arg_str(args, "url").map(str::to_string),
    };
    st.pool
        .exec(space, policy, approval, op)
        .await
        .map(|reply| reply.json)
}

/// `observe_query`：network / console / errors 三合一。
pub(crate) fn observe_query_tool(space: &str, args: &Value) -> Result<Value> {
    let kind = arg_str(args, "kind").unwrap_or("network").to_string();
    let wanted = match kind.as_str() {
        "network" => Some("network"),
        "console" => Some("console"),
        "errors" | "error" => Some("error"),
        _ => None,
    };
    if wanted.is_none() {
        return Err(AbError::BadArg(format!(
            "observe_query 的 kind 只支持 network / console / errors，收到: {kind}"
        )));
    }
    let limit = args.get("limit").and_then(Value::as_u64).unwrap_or(50) as usize;
    let failed_only = arg_bool(args, "failed_only");
    let level = arg_str(args, "level");
    let clear = arg_bool(args, "clear");
    let events = reticle_core::events::read(space, wanted, reticle_core::events::CAP)
        .map_err(|e| AbError::other(format!("读取事件失败: {e}")))?;
    let mut items: Vec<Value> = events
        .into_iter()
        .filter(|e| {
            if failed_only && kind == "network" {
                // 与 CLI `network --failed` 同一判定：canceled:true 不算失败（0.11.0 收口）。
                crate::cli::network_is_failed(e)
            } else {
                true
            }
        })
        .filter(|e| match level {
            Some(want) => e.get("level").and_then(Value::as_str) == Some(want),
            None => true,
        })
        .collect();
    let total = items.len();
    if items.len() > limit {
        items = items.split_off(items.len() - limit);
    }
    if clear {
        let _ = reticle_core::events::clear(space);
    }
    Ok(json!({
        "ok": true,
        "space": space,
        "kind": kind,
        "count": items.len(),
        "total": total,
        "cleared": clear,
        "events": items,
    }))
}

/// `webmcp`：list / invoke（与 CLI `webmcp` 同一份实现；invoke 走危险词闸门）。
pub(crate) async fn webmcp_tool(st: &McpState, space: &str, args: &Value) -> Result<Value> {
    let ctx = reticle_core::agent::Ctx::new(
        space.to_string(),
        st.pool.launch().clone(),
        st.policy.clone(),
    );
    match arg_str(args, "action").unwrap_or("list") {
        "list" => reticle_core::webmcp::list(&ctx).await,
        "invoke" => {
            let name = arg_str(args, "name")
                .ok_or_else(|| AbError::BadArg("webmcp invoke 需要 name".to_string()))?;
            let payload = args.get("args").cloned().unwrap_or_else(|| json!({}));
            let allow_cross = arg_bool(args, "allow_cross_origin");
            let approval = if arg_bool(args, "approve") {
                Approval::Auto
            } else {
                Approval::Deny
            };
            reticle_core::webmcp::invoke(&ctx, name, &payload, allow_cross, approval).await
        }
        other => Err(AbError::BadArg(format!(
            "webmcp 的 action 只支持 list / invoke，收到: {other}"
        ))),
    }
}

/// `connect`：接管已运行的浏览器（只有 `--allow-attach` 时才会注册到这个表里）。
pub(crate) async fn connect_tool(st: &McpState, space: &str, args: &Value) -> Result<Value> {
    if !st.opts.allow_attach {
        return Err(AbError::Policy(
            "connect 未启用：启动 MCP 时加 --allow-attach 才会注册这个工具".to_string(),
        ));
    }
    let spec = if arg_bool(args, "auto") {
        reticle_core::attach::AttachSpec::Auto {
            user_data_dir: None,
        }
    } else {
        let target = arg_str(args, "target").ok_or_else(|| {
            AbError::BadArg("connect 需要 target（端口 9222 / host:port / ws://…）".to_string())
        })?;
        reticle_core::attach::AttachSpec::Explicit(target.to_string())
    };
    let opts = reticle_core::attach::AttachOptions {
        pin_tab: arg_str(args, "pin_tab").map(str::to_string),
        consent_timeout: None,
    };
    let report = reticle_core::attach::attach_space(space, &spec, &opts).await?;
    Ok(report.to_json())
}

/// `observe: true` 时附带的观测摘要（自本次调用开始计数）。
pub(crate) fn observe_summary(space: &str, since_ms: u64) -> Value {
    let events =
        reticle_core::events::read(space, None, reticle_core::events::CAP).unwrap_or_default();
    let mut network_failed = 0u64;
    let mut console_errors = 0u64;
    let mut page_errors = 0u64;
    for e in &events {
        if e.get("ts").and_then(Value::as_u64).unwrap_or(0) < since_ms {
            continue;
        }
        match e.get("kind").and_then(Value::as_str).unwrap_or("") {
            "network" => {
                if reticle_core::events::is_network_failed(e) {
                    network_failed += 1;
                }
            }
            "console" => {
                if e.get("level").and_then(Value::as_str) == Some("error") {
                    console_errors += 1;
                }
            }
            "error" => page_errors += 1,
            _ => {}
        }
    }
    json!({
        "since_ms": since_ms,
        "network_failed": network_failed,
        "console_errors": console_errors,
        "page_errors": page_errors,
    })
}

/// 取一个必填字符串参数。
pub(crate) fn req_str(args: &Value, key: &str, tool: &str) -> Result<String> {
    arg_str(args, key)
        .map(str::to_string)
        .ok_or_else(|| AbError::BadArg(format!("{tool} 缺少 {key}")))
}

/// 工具名 → `cmd::Op`。`None` = 不是 op 型工具（spaces / screenshot 单独处理）。
pub(crate) fn op_from_tool(name: &str, args: &Value) -> Result<Option<CmdOp>> {
    let diff = arg_bool(args, "diff");
    let delta = arg_bool(args, "delta");
    let op = match name {
        "open" => CmdOp::Open {
            url: req_str(args, "url", "open")?,
            block_trackers: arg_bool(args, "block_trackers"),
        },
        "emulate" => CmdOp::Emulate(CmdEmulateArgs {
            device: arg_str(args, "device").map(str::to_string),
            viewport: arg_str(args, "viewport").map(str::to_string),
            dpr: args.get("dpr").and_then(Value::as_f64),
            color_scheme: arg_str(args, "color_scheme").map(str::to_string),
            reduced_motion: arg_str(args, "reduced_motion").map(str::to_string),
            ua: arg_str(args, "ua").map(str::to_string),
            touch: arg_bool(args, "touch"),
            reset: arg_bool(args, "reset"),
        }),
        "click" => CmdOp::Click {
            target: req_str(args, "target", "click")?,
            diff,
            delta,
        },
        "type" => CmdOp::Type {
            target: req_str(args, "target", "type")?,
            text: req_str(args, "text", "type")?,
            diff,
            delta,
        },
        "press" => CmdOp::Press {
            key: req_str(args, "key", "press")?,
            diff,
            delta,
        },
        "scroll" => CmdOp::Scroll {
            direction: arg_str(args, "direction").unwrap_or("down").to_string(),
            diff,
        },
        "wait_for" => CmdOp::WaitFor {
            selector: arg_str(args, "selector").map(str::to_string),
            text: arg_str(args, "text").map(str::to_string),
            fn_expr: arg_str(args, "fn")
                .or_else(|| arg_str(args, "fn_expr"))
                .map(str::to_string),
            url: arg_str(args, "url").map(str::to_string),
            timeout_ms: args
                .get("timeout_ms")
                .and_then(Value::as_u64)
                .unwrap_or(10_000),
        },
        "evaluate" => CmdOp::Evaluate {
            expression: req_str(args, "expression", "evaluate")?,
        },
        "tabs" => CmdOp::Tabs,
        "cdp_raw" => CmdOp::CdpRaw {
            method: req_str(args, "method", "cdp_raw")?,
            params: args.get("params").cloned().unwrap_or_else(|| json!({})),
            browser: matches!(arg_str(args, "session"), Some("browser")),
        },
        "highlight" => CmdOp::Highlight {
            target: req_str(args, "target", "highlight")?,
            duration_ms: args
                .get("duration_ms")
                .and_then(Value::as_u64)
                .unwrap_or(1200),
        },
        "hover" => CmdOp::Hover {
            target: req_str(args, "target", "hover")?,
            diff,
        },
        "dblclick" => CmdOp::DblClick {
            target: req_str(args, "target", "dblclick")?,
            diff,
            delta,
        },
        "drag" => CmdOp::Drag {
            from: req_str(args, "from", "drag")?,
            to: req_str(args, "to", "drag")?,
            diff,
        },
        "select" => CmdOp::Select {
            target: req_str(args, "target", "select")?,
            value: arg_str_loose(args, "value")
                .ok_or_else(|| AbError::BadArg("select 缺少 value".to_string()))?,
            diff,
            delta,
        },
        "read" => CmdOp::Read {
            root: arg_str(args, "root").map(str::to_string),
            max_chars: args
                .get("max_chars")
                .and_then(Value::as_u64)
                .and_then(|v| u32::try_from(v).ok()),
        },
        "upload" => {
            let mut files = arg_str_list(args, "files");
            if files.is_empty() {
                files = arg_str_list(args, "file");
            }
            CmdOp::Upload {
                target: req_str(args, "target", "upload")?,
                files,
                diff,
            }
        }
        "dialog" => CmdOp::Dialog {
            action: arg_str(args, "action").unwrap_or("accept").to_string(),
        },
        "fetch" => CmdOp::Fetch {
            url: req_str(args, "url", "fetch")?,
            method: arg_str(args, "method").unwrap_or("GET").to_string(),
            body: arg_str_loose(args, "body"),
            headers: arg_str_list(args, "headers"),
        },
        "script" => {
            let items: Vec<Value> = match args.get("ops") {
                Some(Value::Array(items)) => items.clone(),
                Some(other) => vec![other.clone()],
                None => Vec::new(),
            };
            if items.is_empty() {
                return Err(AbError::BadArg(
                    "script 需要 ops：op 对象数组（形如 [{\"op\":\"title\"}]）".to_string(),
                ));
            }
            let mut ops: Vec<CmdOp> = Vec::with_capacity(items.len());
            for (index, item) in items.into_iter().enumerate() {
                match serde_json::from_value::<CmdOp>(item) {
                    Ok(op) => ops.push(op),
                    Err(e) => {
                        return Err(AbError::BadArg(format!(
                            "script 第 {} 条 op 解析失败: {e}",
                            index + 1
                        )))
                    }
                }
            }
            CmdOp::Script { ops }
        }
        _ => return Ok(None),
    };
    Ok(Some(op))
}

#[cfg(test)]
mod failed_filter_tests {
    use serde_json::json;

    /// 回归：MCP observe_query 的 failed_only 过滤与 CLI `network --failed` 同源，
    /// canceled:true 的请求即使带 error 也不算失败。
    #[test]
    fn mcp_failed_filter_matches_cli_predicate() {
        let canceled =
            json!({"url": "http://x/slow", "error": "net::ERR_ABORTED", "canceled": true});
        assert!(!crate::cli::network_is_failed(&canceled));
        assert!(crate::cli::network_is_failed(
            &json!({"error": "net::ERR_FAILED"})
        ));
        assert!(crate::cli::network_is_failed(&json!({"status": 503})));
        assert!(!crate::cli::network_is_failed(
            &json!({"canceled": false, "status": 200})
        ));
    }
}
