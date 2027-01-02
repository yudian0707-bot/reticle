//! 动作层：click / type / press / scroll / screenshot。
//!
//! 约定：
//! - 元素定位优先走 ref 表（`window.__abRefs`，由 snapshot 建立），其次 CSS 选择器；
//! - 鼠标类动作走 `Input.dispatchMouseEvent` 真实坐标点击，坐标不可用时回退 DOM `el.click()`；
//! - 输入走 `Input.insertText`（触发真实 input 事件），值不一致时回退原生 setter 兜底
//!   （React 等受控组件只认原生 setter + input 事件）。

use base64::Engine as _;
use serde_json::{json, Value};

use crate::cdp::CdpClient;
use crate::error::{AbError, Result};

mod target;
pub use target::*;
mod read;
pub use read::*;
mod extract;
pub use extract::*;
mod emulate;
pub use emulate::*;
mod links;
pub use links::*;
mod annotate;
pub use annotate::*;
mod js;
pub(crate) use js::*;
mod types;
pub use types::*;
mod click;
pub use click::*;
mod hover;
pub use hover::*;
mod highlight;
pub use highlight::*;
mod drag;
pub use drag::*;
mod select;
pub use select::*;
mod upload;
pub use upload::*;
mod dialog;
pub use dialog::*;
mod fetch;
pub use fetch::*;
mod input;
pub use input::*;
mod scroll;
pub use scroll::*;
mod screenshot;
pub use screenshot::*;
mod assert;
pub use assert::*;

mod probes;
use probes::*;
pub use probes::{
    clear_highlight, describe_targets, ensure_query_api, highlight_point, highlight_selector,
    inspect_point,
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn target_keeps_ref_and_css_forms() {
        assert_eq!(Target::parse("21").unwrap(), Target::Ref(21));
        assert_eq!(Target::parse(" @7 ").unwrap(), Target::Ref(7));
        assert_eq!(Target::parse("ref=1000").unwrap(), Target::Ref(1000));
        assert_eq!(
            Target::parse("#login").unwrap(),
            Target::Selector("#login".to_string())
        );
        assert_eq!(
            Target::parse("role=button[name=\"Sign in\"]").unwrap(),
            Target::Selector("role=button[name=\"Sign in\"]".to_string())
        );
        assert_eq!(
            Target::parse("href=https://a.example/x").unwrap(),
            Target::Selector("href=https://a.example/x".to_string())
        );
    }

    #[test]
    fn target_supports_text_and_xpath() {
        assert_eq!(
            Target::parse("text=登录").unwrap(),
            Target::Text("登录".to_string())
        );
        assert_eq!(
            Target::parse("text=\"Sign in\"").unwrap(),
            Target::Text("\"Sign in\"".to_string())
        );
        assert_eq!(
            Target::parse("xpath=//button[1]").unwrap(),
            Target::XPath("//button[1]".to_string())
        );
        // 前缀后面是空的 → 参数错误（退出码 2），不能悄悄变成「找空字符串」
        assert!(matches!(Target::parse("text="), Err(AbError::BadArg(_))));
        assert!(matches!(Target::parse("xpath=  "), Err(AbError::BadArg(_))));
        assert!(matches!(Target::parse("   "), Err(AbError::BadArg(_))));
    }

    #[test]
    fn text_and_xpath_go_through_query_helper() {
        // 生成的探针必须走 __abQuery（整串 spec 带上），而不是 document.querySelector
        let js = resolve_snippet(&Target::Text("登录".to_string()), None);
        assert!(js.contains("__abQuery"), "{js}");
        assert!(js.contains("text=登录"), "{js}");
        assert!(!js.contains("document.querySelector("), "{js}");
        let js = resolve_snippet(&Target::XPath("//div/a".to_string()), None);
        assert!(js.contains("__abQuery"), "{js}");
        assert!(js.contains("xpath=//div/a"), "{js}");
        // CSS 那条路不变
        let js = resolve_snippet(&Target::Selector("#a".to_string()), None);
        assert!(js.contains("document.querySelector(__spec)"), "{js}");
    }

    #[test]
    fn drag_template_gets_both_targets_and_one_helper() {
        let js = with_two_targets(
            DRAG_PROBE_JS,
            &Target::Selector("#a".to_string()),
            &Target::Text("目标".to_string()),
        );
        assert!(js.contains("#a"), "{js}");
        assert!(js.contains("text=目标"), "{js}");
        // 助手只能注入一份：两份 `const __abQuery` 会让整段脚本 SyntaxError
        assert_eq!(js.matches("const __abQuery = (spec)").count(), 1);
        assert!(!js.contains("/*TARGET_FROM*/"));
        assert!(!js.contains("/*TARGET_TO*/"));
    }

    #[test]
    fn headers_parse_and_reject() {
        let parsed = parse_headers(&[
            "X-A: 1".to_string(),
            "Content-Type: application/json".to_string(),
        ])
        .unwrap();
        assert_eq!(
            parsed,
            vec![
                ("X-A".to_string(), "1".to_string()),
                ("Content-Type".to_string(), "application/json".to_string()),
            ]
        );
        assert!(matches!(
            parse_headers(&["oops".to_string()]),
            Err(AbError::BadArg(_))
        ));
        assert!(matches!(
            parse_headers(&[": v".to_string()]),
            Err(AbError::BadArg(_))
        ));
    }
}
