use super::Policy;
use super::*;
use crate::action::{self, ScrollSpec, Target};
use crate::error::{AbError, Result};
use crate::snapshot::Scope;

/// 打开会话**之前**就能判定的参数/策略错误。
///
/// 语义与 S1/S2 一致：参数错、域名被拦，都不该先把内核拉起来
/// （否则内核恰好起不来时，退出码会从 2/5 变成 3）。
pub fn precheck(policy: &Policy, op: &Op) -> Result<()> {
    match op {
        Op::Open { url, .. } => {
            let target = crate::url::normalise(url);
            policy.check_url(&target)?;
        }
        Op::Snapshot {
            format,
            scope,
            root,
            ..
        } => {
            match format.to_ascii_lowercase().as_str() {
                "json" | "text" => {}
                other => {
                    return Err(AbError::BadArg(format!(
                        "--format 只支持 text 或 json，收到: {other}"
                    )))
                }
            }
            if matches!(root, Some(r) if r.trim().is_empty()) {
                return Err(AbError::BadArg(
                    "--root 不能为空（传 ref 或 CSS 选择器）".to_string(),
                ));
            }
            Scope::parse(scope)?;
            if matches!(op, Op::Snapshot { depth: Some(0), .. }) {
                return Err(AbError::BadArg("snapshot --depth 至少为 1".to_string()));
            }
        }
        Op::AssertText { target, text, .. } => {
            if text.trim().is_empty() {
                return Err(AbError::BadArg("assert-text 需要非空 text".to_string()));
            }
            if let Some(t) = target {
                Target::parse(t)?;
            }
        }
        Op::AssertUrl {
            contains, regex, ..
        } => {
            let has = |o: &Option<String>| o.as_deref().is_some_and(|v| !v.is_empty());
            if !has(contains) && !has(regex) {
                return Err(AbError::BadArg(
                    "assert-url 需要非空的 contains 或 regex".to_string(),
                ));
            }
        }
        Op::AssertSelector { target, .. } => {
            Target::parse(target)?;
        }
        Op::Tab { action, .. } => match action.trim().to_ascii_lowercase().as_str() {
            "list" | "new" | "switch" | "close" => {}
            other => {
                return Err(AbError::BadArg(format!(
                    "tab action 只支持 list|new|switch|close，收到: {other}"
                )))
            }
        },
        Op::Pdf { out, scale, .. } => {
            if out.trim().is_empty() {
                return Err(AbError::BadArg("pdf 需要输出路径".to_string()));
            }
            if let Some(s) = scale {
                if !(0.1..=2.0).contains(s) {
                    return Err(AbError::BadArg(format!(
                        "pdf --scale 必须在 0.1..2.0，收到 {s}"
                    )));
                }
            }
        }
        Op::Read { max_chars, .. } => {
            if matches!(max_chars, Some(m) if *m < 200) {
                return Err(AbError::BadArg("read --max-chars 至少 200".to_string()));
            }
        }
        Op::Extract {
            kind, root, format, ..
        } => {
            let k = kind.trim().to_ascii_lowercase();
            if k != "table" && k != "meta" {
                return Err(AbError::BadArg(format!(
                    "extract 只支持 table 或 meta，收到: {kind}"
                )));
            }
            let f = format.trim().to_ascii_lowercase();
            if f != "json" && f != "csv" {
                return Err(AbError::BadArg(format!(
                    "extract --format 只支持 json 或 csv，收到: {format}"
                )));
            }
            if k == "meta" && f == "csv" {
                return Err(AbError::BadArg(
                    "extract meta 只支持 --format json".to_string(),
                ));
            }
            if let Some(r) = root {
                if !r.trim().is_empty() {
                    Target::parse(r)?;
                }
            }
        }
        Op::Screenshot {
            target, annotate, ..
        } => {
            if *annotate && target.is_some() {
                return Err(AbError::BadArg(
                    "--annotate 与 --target 不能同时使用".to_string(),
                ));
            }
            if let Some(t) = target {
                Target::parse(t)?;
            }
        }
        Op::Click { target, .. } | Op::Type { target, .. } => {
            Target::parse(target)?;
        }
        Op::Scroll { direction, .. } => {
            ScrollSpec::parse(direction)?;
        }
        Op::CdpRaw { method, params, .. } => {
            if method.trim().is_empty() {
                return Err(AbError::BadArg("cdp_raw 需要 method".to_string()));
            }
            if !params.is_null() && !params.is_object() {
                return Err(AbError::BadArg(
                    "cdp_raw 的 params 必须是 JSON 对象".to_string(),
                ));
            }
        }
        Op::WaitFor {
            selector,
            text,
            fn_expr,
            url,
            ..
        } => {
            wait_target(
                selector.as_deref(),
                text.as_deref(),
                fn_expr.as_deref(),
                url.as_deref(),
            )?;
        }
        Op::Hover { target, .. }
        | Op::Highlight { target, .. }
        | Op::DblClick { target, .. }
        | Op::Select { target, .. } => {
            Target::parse(target)?;
        }
        Op::Drag { from, to, .. } => {
            Target::parse(from)?;
            Target::parse(to)?;
        }
        Op::Upload { target, files, .. } => {
            Target::parse(target)?;
            if files.is_empty() {
                return Err(AbError::BadArg(
                    "upload 至少需要一个文件（例：upload 21 ./logo.png）".to_string(),
                ));
            }
        }
        Op::Dialog { action } => {
            parse_dialog_action(action)?;
        }
        Op::Fetch {
            url,
            method,
            body,
            headers,
        } => {
            if url.trim().is_empty() {
                return Err(AbError::BadArg("fetch 需要 url".to_string()));
            }
            // 绝对 URL 在这里就拦（相对 URL 等拿到页面地址后在 exec_op 里解析并校验）。
            if crate::url::is_absolute(url) {
                policy.check_url(url)?;
            }
            check_fetch_method(method)?;
            if body.is_some()
                && matches!(method.trim().to_ascii_uppercase().as_str(), "GET" | "HEAD")
            {
                return Err(AbError::BadArg(format!(
                    "fetch: {} 请求不能带 body（浏览器会拒绝）",
                    method.trim().to_ascii_uppercase()
                )));
            }
            action::parse_headers(headers)?;
        }
        // 批量入口：逐条先校验参数，别跑到第 5 条才发现第 2 条写错了。
        Op::Script { ops } => {
            for inner in ops {
                precheck(policy, inner)?;
            }
        }
        _ => {}
    }
    Ok(())
}
