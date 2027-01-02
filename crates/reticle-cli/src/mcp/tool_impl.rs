use super::*;
use reticle_core::action::Approval;
use reticle_core::agent::cmd::Op as CmdOp;
use reticle_core::agent::Policy;
use reticle_core::error::{AbError, Result};
use serde_json::{json, Value};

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

/// `webmcp`：list / invoke（与 CLI `webmcp` 同一份实现；invoke 走危险词闸门与调用方 policy/approval）。
pub(crate) async fn webmcp_tool(
    st: &McpState,
    space: &str,
    policy: &Policy,
    approval: Approval,
    args: &Value,
) -> Result<Value> {
    let ctx =
        reticle_core::agent::Ctx::new(space.to_string(), st.pool.launch().clone(), policy.clone());
    match arg_str(args, "action").unwrap_or("list") {
        "list" => reticle_core::webmcp::list(&ctx).await,
        "invoke" => {
            let name = arg_str(args, "name")
                .ok_or_else(|| AbError::BadArg("webmcp invoke 需要 name".to_string()))?;
            let payload = args.get("args").cloned().unwrap_or_else(|| json!({}));
            let allow_cross = arg_bool(args, "allow_cross_origin");
            reticle_core::webmcp::invoke(&ctx, name, &payload, allow_cross, approval).await
        }
        other => Err(AbError::BadArg(format!(
            "webmcp 的 action 只支持 list / invoke，收到: {other}"
        ))),
    }
}

/// `connect`：接管已运行的浏览器（只有 `--allow-attach` 时才会注册）。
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
        tab_group: arg_str(args, "tab_group").map(str::to_string),
        tab_group_color: arg_str(args, "tab_group_color").map(str::to_string),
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

/// 把任意 MCP op 工具名 + args 规整为 `CmdOp`（统一走 `Op` serde，消除手写漂移）。
pub(crate) fn op_from_tool(name: &str, args: &Value) -> Result<Option<CmdOp>> {
    if name == "script" {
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
            ops.push(parse_op_item(&item, index + 1)?);
        }
        return Ok(Some(CmdOp::Script { ops }));
    }

    let op_name = match name {
        "click" => match args.get("action") {
            None | Some(Value::Null) => "click",
            Some(Value::String(s)) => match s.as_str() {
                "click" => "click",
                "dblclick" => "dblclick",
                "hover" => "hover",
                other => {
                    return Err(AbError::BadArg(format!(
                        "click 的 action 只支持 click | dblclick | hover，收到: {other}"
                    )))
                }
            },
            Some(_) => {
                return Err(AbError::BadArg(
                    "click 的 action 必须是字符串（click | dblclick | hover）".to_string(),
                ))
            }
        },
        "wait_for" => "wait-for",
        "cdp_raw" => "cdp-raw",
        "open" | "emulate" | "type" | "press" | "scroll" | "evaluate" | "tabs" | "tab"
        | "highlight" | "hover" | "dblclick" | "drag" | "select" | "read" | "upload" | "dialog"
        | "fetch" | "back" | "forward" | "reload" | "pdf" | "links" | "extract" | "title"
        | "url" | "assert-text" | "assert-url" | "assert-selector" | "wait-for" | "cdp-raw" => name,
        _ => return Ok(None),
    };

    // 保留必填语义
    match op_name {
        "type" => {
            let _ = req_str(args, "target", "type")?;
            let _ = req_str(args, "text", "type")?;
        }
        "evaluate" => {
            let _ = req_str(args, "expression", "evaluate")?;
        }
        "open" => {
            let _ = req_str(args, "url", "open")?;
        }
        "click" | "dblclick" | "hover" => {
            let _ = req_str(args, "target", name)?;
        }
        "press" => {
            let _ = req_str(args, "key", "press")?;
        }
        "cdp-raw" => {
            let _ = req_str(args, "method", "cdp_raw")?;
        }
        "highlight" => {
            let _ = req_str(args, "target", "highlight")?;
        }
        "drag" => {
            let _ = req_str(args, "from", "drag")?;
            let _ = req_str(args, "to", "drag")?;
        }
        "select" => {
            let _ = req_str(args, "target", "select")?;
            if arg_str_loose(args, "value").is_none() {
                return Err(AbError::BadArg("select 缺少 value".to_string()));
            }
        }
        "upload" => {
            let _ = req_str(args, "target", "upload")?;
        }
        "dialog" => {
            let _ = req_str(args, "action", "dialog")?;
        }
        "fetch" => {
            let _ = req_str(args, "url", "fetch")?;
        }
        _ => {}
    }

    let mut obj = args.as_object().cloned().unwrap_or_default();
    obj.insert("op".to_string(), Value::String(op_name.to_string()));
    if name == "click" {
        obj.remove("action");
    }
    if op_name == "cdp-raw" {
        let browser =
            matches!(arg_str(args, "session"), Some("browser")) || arg_bool(args, "browser");
        obj.insert("browser".to_string(), Value::Bool(browser));
        obj.remove("session");
    }
    if op_name == "select" {
        if let Some(val) = arg_str_loose(args, "value") {
            obj.insert("value".to_string(), Value::String(val));
        }
    }
    if op_name == "upload" {
        let mut files = arg_str_list(args, "files");
        if files.is_empty() {
            files = arg_str_list(args, "file");
        }
        obj.insert("files".to_string(), json!(files));
    }
    if op_name == "fetch" {
        if let Some(body) = arg_str_loose(args, "body") {
            obj.insert("body".to_string(), Value::String(body));
        }
        let headers = arg_str_list(args, "headers");
        obj.insert("headers".to_string(), json!(headers));
    }
    // 先清 null 键再补默认值，避免 duration_ms: null 跳过 1200 兜底。
    obj.retain(|k, v| !v.is_null() || (op_name == "cdp-raw" && k == "params"));
    if op_name == "highlight" && !obj.contains_key("duration_ms") {
        obj.insert("duration_ms".to_string(), json!(1200));
    }

    let op = serde_json::from_value::<CmdOp>(Value::Object(obj))
        .map_err(|e| AbError::BadArg(format!("{name} 参数解析失败: {e}")))?;
    Ok(Some(op))
}

/// 解析 `script` / `run.ops` 数组中的单条 op（支持 `wait_for` / `cdp_raw` 别名并清理 null 键）。
pub(crate) fn parse_op_item(item: &Value, index: usize) -> Result<CmdOp> {
    let mut obj = item
        .as_object()
        .cloned()
        .ok_or_else(|| AbError::BadArg(format!("script 第 {index} 条 op 必须是 JSON 对象")))?;
    let norm = if let Some(raw) = obj.get("op").and_then(Value::as_str).map(str::to_string) {
        let n = match raw.as_str() {
            "wait_for" => "wait-for",
            "cdp_raw" => "cdp-raw",
            other => other,
        };
        obj.insert("op".to_string(), Value::String(n.to_string()));
        n.to_string()
    } else {
        String::new()
    };
    obj.retain(|k, v| !v.is_null() || (norm == "cdp-raw" && k == "params"));
    serde_json::from_value::<CmdOp>(Value::Object(obj))
        .map_err(|e| AbError::BadArg(format!("script 第 {index} 条 op 解析失败: {e}")))
}

/// 从 `run` 工具的参数里拆出合并后的子参数对象（`op == "script"` 时保留顶层 `ops`）。
pub(crate) fn merge_run_args(args: &Value, raw_op: &str) -> Value {
    let mut merged = args
        .get("args")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    if let Some(top) = args.as_object() {
        for (k, v) in top {
            if matches!(k.as_str(), "op" | "args" | "space" | "observe" | "approve") {
                continue;
            }
            if k == "ops" && raw_op != "script" {
                continue;
            }
            merged.entry(k.clone()).or_insert_with(|| v.clone());
        }
    }
    Value::Object(merged)
}

#[cfg(test)]
mod failed_filter_tests {
    use super::*;
    use serde_json::json;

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

    #[test]
    fn click_action_dispatches_click_dblclick_hover() {
        let c = op_from_tool("click", &json!({"target": "#a"}))
            .unwrap()
            .unwrap();
        assert_eq!(c.name(), "click");
        let d = op_from_tool("click", &json!({"target": "#a", "action": "dblclick"}))
            .unwrap()
            .unwrap();
        assert_eq!(d.name(), "dblclick");
        let h = op_from_tool("click", &json!({"target": "#a", "action": "hover"}))
            .unwrap()
            .unwrap();
        assert_eq!(h.name(), "hover");
        assert!(op_from_tool("click", &json!({"target": "#a", "action": "bogus"})).is_err());
        assert!(op_from_tool("click", &json!({"target": "#a", "action": 123})).is_err());
    }

    #[test]
    fn highlight_null_duration_uses_1200_and_parse_op_item_strips_null() {
        let hl = op_from_tool("highlight", &json!({"target": "#a", "duration_ms": null}))
            .unwrap()
            .unwrap();
        assert!(matches!(
            hl,
            CmdOp::Highlight {
                duration_ms: 1200,
                ..
            }
        ));
        let item = parse_op_item(&json!({"op": "click", "target": "#a", "diff": null}), 1).unwrap();
        assert!(matches!(item, CmdOp::Click { diff: false, .. }));
        let merged = merge_run_args(&json!({"op": "script", "ops": [{"op": "title"}]}), "script");
        assert!(merged.get("ops").is_some());
    }
}
