use super::*;
use crate::snapshot::{self};
use crate::space::Session;
use crate::stability;
use serde_json::{json, Value};

/// 差分的人类可读输出：三条规则
/// * 无变化 → 就是一行 `unchanged`（要求 5 的硬要求，不能被「空输出」糊过去）；
/// * 有基线 → 只打变化部分；
/// * 页面换了（新文档没有基线）→ 退化成整页快照，避免 agent 以为「页面没变」。
pub(crate) fn render_diff(snap: &snapshot::Snapshot) -> String {
    let first = snap
        .diff
        .as_ref()
        .and_then(|d| d.get("first"))
        .and_then(Value::as_bool)
        .unwrap_or(true);
    match snap.diff_text() {
        Some(text) if !first => format!("{text}\n"),
        _ => format!(
            "# 页面已切换（新文档没有差分基线），下面是整页快照\n{}",
            snap.to_text()
        ),
    }
}

/// 把稳定判定的结果塞进快照 stats（`stats.settle`）。
///
/// 只进 JSON，不动紧凑文本：文本要与「上一次快照」逐字节可比（`--diff`/幂等），
/// 往里加一行时间戳式的东西会让每次快照都「变了」。
pub(crate) fn attach_settle(stats: &mut Value, settle: &stability::SettleReport) {
    if let Some(obj) = stats.as_object_mut() {
        obj.insert("settle".to_string(), settle.to_json());
    }
}

/// 录制：拿到「这个 op 的目标字符串 + 期望文档」。
pub(crate) fn record_target_of(op: &Op, session: &Session) -> Option<(String, Option<String>)> {
    let raw = match op {
        Op::Click { target, .. }
        | Op::DblClick { target, .. }
        | Op::Hover { target, .. }
        | Op::Type { target, .. }
        | Op::Select { target, .. }
        | Op::Upload { target, .. } => target.clone(),
        _ => return None,
    };
    Some((raw, session.state.snapshot_doc_id.clone()))
}

/// 录制：把 op 变成 flow 步骤（target 类带 targets 降级数组）。
pub(crate) fn step_from_op(op: &Op, targets: Vec<String>) -> Option<Value> {
    let step = match op {
        Op::Open {
            url,
            block_trackers,
        } => {
            if *block_trackers {
                json!({"op": "open", "url": url, "block_trackers": true})
            } else {
                json!({"op": "open", "url": url})
            }
        }
        Op::Back => json!({"op": "back"}),
        Op::Forward => json!({"op": "forward"}),
        Op::Reload => json!({"op": "reload"}),
        Op::Click { target, diff, .. } => {
            json!({"op": "click", "target": target, "targets": targets, "diff": diff})
        }
        Op::DblClick { target, diff, .. } => {
            json!({"op": "dblclick", "target": target, "targets": targets, "diff": diff})
        }
        Op::Hover { target, diff } => {
            json!({"op": "hover", "target": target, "targets": targets, "diff": diff})
        }
        Op::Type {
            target, text, diff, ..
        } => {
            json!({"op": "type", "target": target, "targets": targets, "text": text, "diff": diff})
        }
        Op::Select {
            target,
            value,
            diff,
            ..
        } => {
            json!({"op": "select", "target": target, "targets": targets, "value": value, "diff": diff})
        }
        Op::Upload {
            target,
            files,
            diff,
        } => {
            json!({"op": "upload", "target": target, "targets": targets, "files": files, "diff": diff})
        }
        Op::Tab {
            action,
            target,
            url,
        } => {
            json!({"op": "tab", "action": action, "target": target, "url": url})
        }
        Op::Press { key, diff, .. } => json!({"op": "press", "key": key, "diff": diff}),
        Op::Scroll { direction, diff } => {
            json!({"op": "scroll", "direction": direction, "diff": diff})
        }
        Op::WaitFor {
            selector,
            text,
            fn_expr,
            url,
            timeout_ms,
        } => json!({
            "op": "wait_for",
            "selector": selector,
            "text": text,
            "fn": fn_expr,
            "url": url,
            "timeout_ms": timeout_ms,
        }),
        Op::Pdf {
            out,
            landscape,
            no_background,
            scale,
        } => json!({
            "op": "pdf", "out": out, "landscape": landscape, "no_background": no_background, "scale": scale
        }),
        Op::Read { root, max_chars } => json!({
            "op": "read", "root": root, "max_chars": max_chars
        }),
        Op::AssertText {
            target,
            text,
            mode,
            negate,
        } => json!({
            "op": "assert-text", "target": target, "text": text, "mode": mode, "negate": negate
        }),
        Op::AssertUrl {
            contains,
            regex,
            negate,
        } => json!({
            "op": "assert-url", "contains": contains, "regex": regex, "negate": negate
        }),
        Op::AssertSelector {
            target,
            state,
            count,
            negate,
        } => json!({
            "op": "assert-selector", "target": target, "state": state, "count": count, "negate": negate
        }),
        Op::Emulate(em) => {
            let mut v = serde_json::to_value(em).ok()?;
            if let Some(obj) = v.as_object_mut() {
                obj.retain(|_, val| !val.is_null() && *val != json!(false));
                obj.insert("op".to_string(), json!("emulate"));
            }
            v
        }
        Op::Links {
            root,
            same_origin,
            limit,
        } => json!({
            "op": "links", "root": root, "same_origin": same_origin, "limit": limit
        }),
        _ => return None,
    };
    Some(step)
}
