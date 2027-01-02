//! 命令执行层：CLI 直连与「常驻 serve 转发」共用同一份实现。
//!
//! 一条命令在这里只做两件事：
//! 1. 在**已经打开**的 [`Session`] 上执行（不负责开/关 Space）；
//! 2. 产出一份 [`Reply`]，里面同时带 `--json` 结构与人类可读文本。
//!
//! 这样 serve 的 `/cmd/<name>` 路由和 CLI 的 `--direct` 路径走的是同一段代码，
//! 输出的字节一致性由结构保证，而不是靠两边各写一遍再祈祷一致。

use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::action::Approval;
use crate::cdp::CdpClient;
use crate::error::{AbError, Result};
use crate::space::Session;

mod script;
mod tab;
mod wait;
use super::Policy;
use script::*;
use tab::*;
use wait::*;

mod op;
pub use op::*;
mod delta;
mod exec_new;
pub(crate) use exec_new::*;
mod precheck;
pub use precheck::*;
mod dialog;
pub use dialog::*;
mod exec;
pub use exec::*;
mod exec_assert;
pub(crate) use exec_assert::*;
mod exec_op;
pub(crate) use exec_op::*;
mod exec_pages;
pub(crate) use exec_pages::*;
mod exec_wave2;
pub use exec_wave2::precheck_ssrf;
pub(crate) use exec_wave2::*;
mod exec_wave3;
pub(crate) use exec_wave3::*;
mod fetch_guard;
pub(crate) use fetch_guard::*;
mod render;
pub(crate) use render::*;

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(json_text: &str) -> Op {
        serde_json::from_str(json_text).unwrap_or_else(|e| panic!("解析失败 {json_text}: {e}"))
    }

    #[test]
    fn new_ops_deserialize_from_json() {
        // serve `/cmd/<op>` 与 `script` 的请求体都是这种形状（serde tag = op）。
        let op = parse(r#"{"op":"hover","target":"1000"}"#);
        assert_eq!(op.name(), "hover");
        assert!(op.has_side_effect());
        let op = parse(r#"{"op":"dblclick","target":"text=登录","diff":true}"#);
        assert_eq!(op.name(), "dblclick");
        let op = parse(r#"{"op":"drag","from":"21","to":"xpath=//div[@id='drop']"}"#);
        assert_eq!(op.name(), "drag");
        let op = parse(r#"{"op":"select","target":"21","value":"cn"}"#);
        assert_eq!(op.name(), "select");
        let op = parse(r#"{"op":"upload","target":"21","files":["a.png","b.png"]}"#);
        assert_eq!(op.name(), "upload");
        assert!(matches!(op, Op::Upload { ref files, .. } if files.len() == 2));
        let op = parse(r#"{"op":"dialog","action":"accept"}"#);
        assert_eq!(op.name(), "dialog");
        let op = parse(r#"{"op":"fetch","url":"/api/me","method":"POST","body":"{}"}"#);
        assert_eq!(op.name(), "fetch");
        assert!(op.has_side_effect());
    }

    #[test]
    fn wait_for_new_fields_default_safely() {
        // 老客户端只传 selector + timeout_ms
        let op = parse(r#"{"op":"wait-for","selector":"h1","timeout_ms":5000}"#);
        assert!(matches!(
            op,
            Op::WaitFor {
                ref fn_expr,
                ref url,
                ..
            } if fn_expr.is_none() && url.is_none()
        ));
        // --fn 的键名是 `fn`；timeout_ms 缺省 10 s
        let op = parse(r#"{"op":"wait-for","fn":"!!document.querySelector('h1')"}"#);
        assert!(matches!(
            op,
            Op::WaitFor {
                ref fn_expr,
                timeout_ms: 10_000,
                ..
            } if fn_expr.as_deref() == Some("!!document.querySelector('h1')")
        ));
        let op = parse(r#"{"op":"wait-for","url":"/done","timeout_ms":2000}"#);
        assert!(matches!(op, Op::WaitFor { ref url, .. } if url.as_deref() == Some("/done")));
    }

    #[test]
    fn script_op_is_recursive_and_reports_side_effects() {
        let op = parse(
            r#"{"op":"script","ops":[
                 {"op":"title"},
                 {"op":"click","target":"1000"},
                 {"op":"wait-for","selector":"h1","timeout_ms":5000}
               ]}"#,
        );
        assert_eq!(op.name(), "script");
        // 里面点了一下 → 整段都算有副作用（重放会点第二次）
        assert!(op.has_side_effect());
        let pure = parse(r#"{"op":"script","ops":[{"op":"title"},{"op":"tabs"}]}"#);
        assert!(!pure.has_side_effect());
    }

    #[test]
    fn precheck_rejects_bad_arguments_with_code_2() {
        let policy = Policy::new(Vec::<String>::new());
        let cases = [
            r#"{"op":"dialog","action":"maybe"}"#,
            r#"{"op":"upload","target":"21","files":[]}"#,
            r#"{"op":"select","target":"text=","value":"x"}"#,
            r#"{"op":"wait-for","selector":"h1","text":"x"}"#,
            r#"{"op":"wait-for","fn":"1","url":"/a"}"#,
            r#"{"op":"wait-for","selector":""}"#,
            r#"{"op":"fetch","url":""}"#,
            r#"{"op":"fetch","url":"/x","method":"GET","body":"nope"}"#,
            r#"{"op":"fetch","url":"/x","method":"TRACE"}"#,
            r#"{"op":"fetch","url":"/x","headers":["没有冒号"]}"#,
            r#"{"op":"drag","from":"21","to":""}"#,
        ];
        for case in cases {
            let op = parse(case);
            let err = precheck(&policy, &op).expect_err(case);
            assert_eq!(err.exit_code(), 2, "{case}: {err}");
        }
    }

    #[test]
    fn precheck_accepts_the_good_shapes() {
        let policy = Policy::new(Vec::<String>::new());
        let cases = [
            r#"{"op":"hover","target":"text=登录"}"#,
            r#"{"op":"dblclick","target":"xpath=//button"}"#,
            r##"{"op":"drag","from":"#a","to":"#b"}"##,
            r#"{"op":"select","target":"21","value":"cn"}"#,
            r#"{"op":"upload","target":"21","files":["a.png"]}"#,
            r#"{"op":"dialog","action":"dismiss"}"#,
            r#"{"op":"fetch","url":"https://example.com/api","method":"POST","body":"{}","headers":["X-A: 1"]}"#,
            r#"{"op":"wait-for","url":"/done"}"#,
            r#"{"op":"script","ops":[{"op":"title"}]}"#,
        ];
        for case in cases {
            let op = parse(case);
            precheck(&policy, &op).unwrap_or_else(|e| panic!("不该报错 {case}: {e}"));
        }
    }

    #[test]
    fn dialog_action_and_wait_target_are_normalised() {
        assert!(parse_dialog_action("ACCEPT").unwrap());
        assert!(!parse_dialog_action(" dismiss ").unwrap());
        assert!(parse_dialog_action("nope").is_err());

        let target = wait_target(None, None, Some("1 + 1"), None).unwrap();
        assert!(matches!(target, super::super::WaitTarget::Function(ref e) if e == "1 + 1"));
        let target = wait_target(None, None, None, Some("/done")).unwrap();
        assert!(matches!(target, super::super::WaitTarget::Url(ref u) if u == "/done"));
        // 一个都没给 → 参数错
        assert!(wait_target(None, None, None, None).is_err());
    }
}

#[cfg(test)]
mod fetch_policy_tests {
    use super::*;

    fn parse(json_text: &str) -> Op {
        serde_json::from_str(json_text).unwrap_or_else(|e| panic!("解析失败 {json_text}: {e}"))
    }

    #[test]
    fn precheck_rejects_absolute_fetch_outside_allowlist() {
        let policy = Policy::new(["example.com"]);
        let ok = parse(r#"{"op":"fetch","url":"https://example.com/api"}"#);
        assert!(precheck(&policy, &ok).is_ok());
        let bad = parse(r#"{"op":"fetch","url":"https://evil.com/api"}"#);
        let err = precheck(&policy, &bad).expect_err("evil.com must be blocked");
        assert_eq!(err.exit_code(), 5);
        // 相对 URL 在 precheck 阶段放行，由 exec_op 按当前页地址解析后再校验
        let rel = parse(r#"{"op":"fetch","url":"/api"}"#);
        precheck(&policy, &rel).expect("relative url passes precheck");
        // 反斜杠绕过同样被拦
        let bs = parse(r#"{"op":"fetch","url":"https://evil.com\\@example.com/api"}"#);
        assert!(precheck(&policy, &bs).is_err());
    }
}
