//! 断言 op 的执行分支（从 exec_op 拆出，保持单文件 ≤600 行）。

use super::op::{AssertMode, SelectorState};
use super::*;
use crate::action::{self, Target};
use crate::error::AbError;
use crate::space::Session;
use serde_json::json;

pub(crate) async fn exec_assert(session: &mut Session, space: &str, op: Op) -> Result<Reply> {
    match op {
        Op::AssertText {
            target,
            text,
            mode,
            negate,
        } => {
            if text.trim().is_empty() {
                return Err(AbError::BadArg("assert-text 需要非空 text".to_string()));
            }
            let parsed = target.as_ref().map(|raw| Target::parse(raw)).transpose()?;
            let frame = parsed.as_ref().and_then(|t| super::frame_of(session, t));
            let hay = match (frame.as_deref(), parsed.as_ref()) {
                (Some(fid), Some(t)) => action::text_of_in_frame(&session.client, fid, t).await?,
                _ => {
                    action::text_of(
                        &session.client,
                        parsed.as_ref(),
                        session.state.snapshot_doc_id.as_deref(),
                    )
                    .await?
                }
            };
            let matched = match mode {
                AssertMode::Exact => hay.trim() == text.trim(),
                AssertMode::Contains => hay.contains(text.as_str()),
            };
            let pass = matched != negate;
            let sample: String = hay.chars().take(120).collect();
            let detail = format!(
                "{} {:?} · 实际 {:?}",
                if negate { "应不含" } else { "应含" },
                text,
                sample
            );
            if !pass {
                return Err(AbError::Other(format!("assert-text 失败: {detail}")));
            }
            Ok(Reply {
                json: json!({
                    "ok": true,
                    "space": space,
                    "matched": matched,
                    "negate": negate,
                    "sample": sample,
                }),
                human: format!("断言通过（assert-text · {detail}）"),
                raw: None,
            })
        }
        Op::AssertUrl {
            contains,
            regex,
            negate,
        } => {
            let has_contains = contains.as_deref().is_some_and(|v| !v.is_empty());
            let has_regex = regex.as_deref().is_some_and(|v| !v.is_empty());
            if !has_contains && !has_regex {
                return Err(AbError::BadArg(
                    "assert-url 需要非空的 contains 或 regex".to_string(),
                ));
            }
            let url = action::current_url(&session.client).await?;
            let matched = if let Some(pattern) = regex.as_deref().filter(|s| !s.is_empty()) {
                action::url_regex_matches(&session.client, pattern).await?
            } else if let Some(needle) = contains.as_deref().filter(|s| !s.is_empty()) {
                url.contains(needle)
            } else {
                return Err(AbError::BadArg(
                    "assert-url 需要 contains 或 regex".to_string(),
                ));
            };
            let pass = matched != negate;
            let detail = format!(
                "{} {:?} · 当前 {}",
                if negate { "应不匹配" } else { "应匹配" },
                regex
                    .as_deref()
                    .filter(|s| !s.is_empty())
                    .or_else(|| contains.as_deref().filter(|s| !s.is_empty()))
                    .unwrap_or_default(),
                url
            );
            if !pass {
                return Err(AbError::Other(format!("assert-url 失败: {detail}")));
            }
            Ok(Reply {
                json: json!({"ok": true, "space": space, "matched": matched, "url": url}),
                human: format!("断言通过（assert-url · {detail}）"),
                raw: None,
            })
        }
        Op::AssertSelector {
            target,
            state,
            count,
            negate,
        } => {
            let parsed = Target::parse(&target)?;
            let state_name = match state {
                SelectorState::Exists => "exists",
                SelectorState::Visible => "visible",
                SelectorState::Count => "count",
            };
            let frame = super::frame_of(session, &parsed);
            let (ok, detail) = match frame.as_deref() {
                Some(fid) => {
                    action::selector_state_in_frame(
                        &session.client,
                        fid,
                        &parsed,
                        state_name,
                        count,
                    )
                    .await?
                }
                None => {
                    action::selector_state(
                        &session.client,
                        &parsed,
                        state_name,
                        count,
                        session.state.snapshot_doc_id.as_deref(),
                    )
                    .await?
                }
            };
            let pass = ok != negate;
            if !pass {
                return Err(AbError::Other(format!(
                    "assert-selector 失败: {} · {detail}",
                    target
                )));
            }
            Ok(Reply {
                json: json!({"ok": true, "space": space, "state": state_name, "detail": detail}),
                human: format!("断言通过（assert-selector · {target} · {detail}）"),
                raw: None,
            })
        }
        _ => Err(AbError::BadArg("exec_assert 只接受断言 op".to_string())),
    }
}
