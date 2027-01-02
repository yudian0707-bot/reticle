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

/// 录制：把 op 变成 flow 步骤（统一走 `Op` serde + 注入 `targets` 稳定链 + 裁剪默认噪声）。
pub(crate) fn step_from_op(op: &Op, targets: Vec<String>) -> Option<Value> {
    let recordable = matches!(
        op,
        Op::Open { .. }
            | Op::Back
            | Op::Forward
            | Op::Reload
            | Op::Click { .. }
            | Op::DblClick { .. }
            | Op::Hover { .. }
            | Op::Type { .. }
            | Op::Select { .. }
            | Op::Upload { .. }
            | Op::Tab { .. }
            | Op::Press { .. }
            | Op::Scroll { .. }
            | Op::WaitFor { .. }
            | Op::Pdf { .. }
            | Op::Read { .. }
            | Op::AssertText { .. }
            | Op::AssertUrl { .. }
            | Op::AssertSelector { .. }
            | Op::Emulate(_)
            | Op::Links { .. }
            | Op::Extract { .. }
    );
    if !recordable {
        return None;
    }
    let has_target_chain = matches!(
        op,
        Op::Click { .. }
            | Op::DblClick { .. }
            | Op::Hover { .. }
            | Op::Type { .. }
            | Op::Select { .. }
            | Op::Upload { .. }
    );
    let mut v = serde_json::to_value(op).ok()?;
    if let Some(obj) = v.as_object_mut() {
        obj.retain(|_, val| !val.is_null() && *val != json!(false));
        if has_target_chain {
            obj.insert("targets".to_string(), json!(targets));
        }
    }
    Some(v)
}

#[cfg(test)]
mod render_roundtrip_tests {
    use super::*;

    #[test]
    fn step_from_op_round_trips_through_flow_op_from_step() {
        let cases = vec![
            (
                Op::Open {
                    url: "https://example.com".into(),
                    block_trackers: true,
                },
                vec![],
            ),
            (
                Op::Click {
                    target: "21".into(),
                    diff: false,
                    delta: false,
                },
                vec!["#save".into(), "text=Save".into()],
            ),
            (
                Op::Type {
                    target: "#q".into(),
                    text: "hello".into(),
                    submit: false,
                    diff: true,
                    delta: false,
                },
                vec!["#q".into()],
            ),
            (
                Op::WaitFor {
                    selector: Some("#done".into()),
                    text: None,
                    fn_expr: None,
                    url: None,
                    timeout_ms: 5000,
                },
                vec![],
            ),
            (
                Op::Emulate(EmulateArgs {
                    device: Some("mobile".into()),
                    ..Default::default()
                }),
                vec![],
            ),
        ];
        for (op, targets) in cases {
            let expected_name = op.name();
            let step = step_from_op(&op, targets).expect("recordable op");
            let parsed = crate::flow::op_from_step(&step, None).expect("roundtrip parse");
            assert_eq!(parsed.name(), expected_name);
        }
        assert!(step_from_op(&Op::Title, vec![]).is_none());
    }
}
