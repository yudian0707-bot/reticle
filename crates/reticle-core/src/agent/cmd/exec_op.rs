use super::Policy;
use super::*;
use crate::action::{self, Approval, ScrollSpec, Target};
use crate::error::{AbError, Result};
use crate::snapshot::{self, Scope};
use crate::space::Session;
use serde_json::{json, Value};
use std::path::PathBuf;

pub(crate) async fn exec_op(
    session: &mut Session,
    space: &str,
    policy: &Policy,
    approve: Approval,
    op: Op,
) -> Result<Reply> {
    match op {
        Op::Open {
            url,
            block_trackers,
        } => exec_open(session, space, policy, &url, block_trackers).await,
        Op::Title => {
            let value = session.client.current_title().await?;
            session.touch()?;
            Ok(Reply {
                json: json!({"ok": true, "space": space, "title": value}),
                human: value,
                raw: None,
            })
        }
        Op::Url => {
            let value = session.client.current_url().await?;
            session.touch()?;
            Ok(Reply {
                json: json!({"ok": true, "space": space, "url": value}),
                human: value,
                raw: None,
            })
        }
        Op::Snapshot {
            format,
            scope,
            diff,
            raw_clickable,
            root,
            no_closed_shadow,
            interactive,
            depth,
        } => {
            if depth == Some(0) {
                return Err(AbError::BadArg("snapshot --depth 至少为 1".to_string()));
            }
            let opts = snapshot::Options {
                scope: Scope::parse(&scope)?,
                diff,
                raw_clickable,
                root,
                no_closed_shadow,
                interactive,
                depth,
            };
            exec_snapshot(session, space, &format, opts).await
        }
        Op::Click { target, diff, .. } => {
            let raw_target = target.clone();
            let target = Target::parse(&target)?;
            let before = page_ids(&session.client).await;
            let frame = frame_of(session, &target);
            let outcome = match frame {
                Some(fid) => {
                    action::click_in_frame(&session.client, &fid, &target, approve, space).await?
                }
                None => {
                    action::click(
                        &session.client,
                        &target,
                        session.state.snapshot_doc_id.as_deref(),
                        approve,
                        space,
                    )
                    .await?
                }
            };
            session.touch()?;
            if diff {
                return exec_diff(session, space).await;
            }
            let new_tabs = new_tabs_json(&session.client, &before).await;
            Ok(Reply {
                json: json!({
                    "ok": true,
                    "space": space,
                    "target": raw_target,
                    "mode": outcome.mode,
                    "tag": outcome.tag,
                    "name": outcome.name,
                    "danger": outcome.danger,
                    "danger_reason": outcome.danger_reason,
                    "new_tabs": new_tabs,
                }),
                human: format!(
                    "已点击 {} · {}<{}> {}",
                    target.describe(),
                    outcome.mode,
                    outcome.tag,
                    outcome.name
                ),
                raw: None,
            })
        }
        Op::Type {
            target, text, diff, ..
        } => {
            let raw_target = target.clone();
            let target = Target::parse(&target)?;
            let frame = frame_of(session, &target);
            let value = match frame {
                Some(fid) => action::type_in_frame(&session.client, &fid, &target, &text).await?,
                None => {
                    action::type_text(
                        &session.client,
                        &target,
                        &text,
                        session.state.snapshot_doc_id.as_deref(),
                    )
                    .await?
                }
            };
            session.touch()?;
            if diff {
                return exec_diff(session, space).await;
            }
            Ok(Reply {
                json: json!({"ok": true, "space": space, "target": raw_target, "value": value}),
                human: format!("已输入到 {}: {:?}", target.describe(), value),
                raw: None,
            })
        }
        Op::Press { key, diff, .. } => {
            action::press(&session.client, &key).await?;
            session.touch()?;
            if diff {
                return exec_diff(session, space).await;
            }
            Ok(Reply {
                json: json!({"ok": true, "space": space, "key": key}),
                human: format!("已按键: {key}"),
                raw: None,
            })
        }
        Op::Scroll { direction, diff } => {
            let spec = ScrollSpec::parse(&direction)?;
            let outcome = action::scroll(&session.client, spec).await?;
            session.touch()?;
            if diff {
                return exec_diff(session, space).await;
            }
            Ok(Reply {
                json: json!({
                    "ok": true,
                    "space": space,
                    "before": outcome.before,
                    "after": outcome.after,
                    "max": outcome.max,
                    "via_wheel": outcome.via_wheel,
                }),
                human: format!(
                    "滚动: {} -> {}（可滚上限 {}）{}",
                    outcome.before,
                    outcome.after,
                    outcome.max,
                    if outcome.via_wheel {
                        " · 鼠标滚轮回退"
                    } else {
                        ""
                    }
                ),
                raw: None,
            })
        }
        Op::Screenshot {
            out,
            annotate,
            target,
        } => exec_shot(session, space, out, annotate, target).await,
        Op::Evaluate { expression } => {
            let value = session.client.evaluate(&expression).await?;
            session.touch()?;
            let human = match &value {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            };
            Ok(Reply {
                json: json!({"ok": true, "space": space, "value": value}),
                human,
                raw: None,
            })
        }
        Op::Tabs => exec_tabs(session, space).await,
        Op::Tab {
            action,
            target,
            url,
        } => {
            exec_tab(
                session,
                space,
                policy,
                &action,
                target.as_deref(),
                url.as_deref(),
            )
            .await
        }
        Op::WaitFor {
            selector,
            text,
            fn_expr,
            url,
            timeout_ms,
        } => {
            let target = wait_target(
                selector.as_deref(),
                text.as_deref(),
                fn_expr.as_deref(),
                url.as_deref(),
            )?;
            exec_wait_for(session, space, target, timeout_ms).await
        }
        Op::Back => exec_history(session, space, false).await,
        Op::Forward => exec_history(session, space, true).await,
        Op::Reload => exec_reload(session, space).await,
        Op::Pdf {
            out,
            landscape,
            no_background,
            scale,
        } => exec_pdf(session, space, &out, landscape, no_background, scale).await,
        Op::Read { root, max_chars } => exec_read(session, space, root, max_chars).await,
        Op::AssertText { .. } | Op::AssertUrl { .. } | Op::AssertSelector { .. } => {
            exec_assert(session, space, op).await
        }
        Op::Hover { target, diff } => {
            let raw_target = target.clone();
            let target = Target::parse(&target)?;
            let point = action::hover(
                &session.client,
                &target,
                session.state.snapshot_doc_id.as_deref(),
            )
            .await?;
            session.touch()?;
            if diff {
                return exec_diff(session, space).await;
            }
            Ok(Reply {
                json: json!({
                    "ok": true,
                    "space": space,
                    "target": raw_target,
                    "x": point.x,
                    "y": point.y,
                    "tag": point.tag,
                    "name": point.name,
                }),
                human: format!(
                    "已悬停 {} · <{}> {}（{}, {}）",
                    target.describe(),
                    point.tag,
                    point.name,
                    point.x.round(),
                    point.y.round()
                ),
                raw: None,
            })
        }
        Op::Highlight {
            target,
            duration_ms,
        } => {
            let raw_target = target.clone();
            let target = Target::parse(&target)?;
            let outcome = action::highlight(
                &session.client,
                &target,
                session.state.snapshot_doc_id.as_deref(),
                duration_ms,
            )
            .await?;
            session.touch()?;
            Ok(Reply {
                json: json!({
                    "ok": true,
                    "space": space,
                    "target": raw_target,
                    "tag": outcome.tag,
                    "name": outcome.name,
                    "w": outcome.width,
                    "h": outcome.height,
                    "duration_ms": duration_ms,
                }),
                human: format!(
                    "已高亮 {} · <{}> {}（{} ms，Overlay 叠加层，不改页面 DOM）",
                    target.describe(),
                    outcome.tag,
                    outcome.name,
                    duration_ms
                ),
                raw: None,
            })
        }
        Op::DblClick { target, diff, .. } => {
            let raw_target = target.clone();
            let target = Target::parse(&target)?;
            let outcome = action::dblclick(
                &session.client,
                &target,
                session.state.snapshot_doc_id.as_deref(),
                approve,
                space,
            )
            .await?;
            session.touch()?;
            if diff {
                return exec_diff(session, space).await;
            }
            Ok(Reply {
                json: json!({
                    "ok": true,
                    "space": space,
                    "target": raw_target,
                    "mode": outcome.mode,
                    "tag": outcome.tag,
                    "name": outcome.name,
                    "danger": outcome.danger,
                    "danger_reason": outcome.danger_reason,
                }),
                human: format!(
                    "已双击 {} · {}<{}> {}",
                    target.describe(),
                    outcome.mode,
                    outcome.tag,
                    outcome.name
                ),
                raw: None,
            })
        }
        Op::Drag { from, to, diff } => {
            let from_target = Target::parse(&from)?;
            let to_target = Target::parse(&to)?;
            let outcome = action::drag(&session.client, &from_target, &to_target).await?;
            session.touch()?;
            if diff {
                return exec_diff(session, space).await;
            }
            Ok(Reply {
                json: json!({
                    "ok": true,
                    "space": space,
                    "from": from,
                    "to": to,
                    "from_point": {"x": outcome.from_x, "y": outcome.from_y},
                    "to_point": {"x": outcome.to_x, "y": outcome.to_y},
                    "from_tag": outcome.from_tag,
                    "from_name": outcome.from_name,
                    "to_tag": outcome.to_tag,
                    "to_name": outcome.to_name,
                    "steps": outcome.steps,
                }),
                human: format!(
                    "已拖拽 {} <{}> → {} <{}>（{},{} → {},{}，{} 步按住移动）",
                    from_target.describe(),
                    outcome.from_tag,
                    to_target.describe(),
                    outcome.to_tag,
                    outcome.from_x.round(),
                    outcome.from_y.round(),
                    outcome.to_x.round(),
                    outcome.to_y.round(),
                    outcome.steps
                ),
                raw: None,
            })
        }
        Op::Select {
            target,
            value,
            diff,
            delta: _,
        } => {
            let raw_target = target.clone();
            let target = Target::parse(&target)?;
            let outcome = action::select_option(
                &session.client,
                &target,
                &value,
                session.state.snapshot_doc_id.as_deref(),
            )
            .await?;
            session.touch()?;
            if diff {
                return exec_diff(session, space).await;
            }
            Ok(Reply {
                json: json!({
                    "ok": true,
                    "space": space,
                    "target": raw_target,
                    "value": outcome.value,
                    "label": outcome.label,
                    "index": outcome.index,
                }),
                human: format!(
                    "已选中 {} 的 option: {}（value={:?}，第 {} 项）",
                    target.describe(),
                    outcome.label,
                    outcome.value,
                    outcome.index
                ),
                raw: None,
            })
        }
        Op::Upload {
            target,
            files,
            diff,
        } => {
            let raw_target = target.clone();
            let target = Target::parse(&target)?;
            let paths: Vec<PathBuf> = files.iter().map(PathBuf::from).collect();
            let outcome = action::upload(
                &session.client,
                &target,
                &paths,
                session.state.snapshot_doc_id.as_deref(),
            )
            .await?;
            session.touch()?;
            if diff {
                return exec_diff(session, space).await;
            }
            Ok(Reply {
                json: json!({
                    "ok": true,
                    "space": space,
                    "target": raw_target,
                    "count": outcome.count,
                    "names": outcome.names,
                    "multiple": outcome.multiple,
                }),
                human: format!(
                    "已设置 {} 的文件（{} 个，回读 input.files = {}）：{}",
                    target.describe(),
                    paths.len(),
                    outcome.count,
                    outcome.names.join(", ")
                ),
                raw: None,
            })
        }
        Op::Dialog { action: raw_action } => {
            // 会话已经建好的这条路上直接发 CDP：常驻 serve 的缓存会话「早就 enable 过
            // Page」，浏览器才把弹框交给它（新建会话在弹框开着时会卡在 Page.enable）。
            let accept = parse_dialog_action(&raw_action)?;
            action::dialog(&session.client, accept).await?;
            session.touch()?;
            Ok(dialog_reply(space, accept))
        }
        Op::Fetch {
            url,
            method,
            body,
            headers,
        } => {
            check_fetch_method(&method)?;
            let method = method.trim().to_ascii_uppercase();
            if body.is_some() && matches!(method.as_str(), "GET" | "HEAD") {
                return Err(AbError::BadArg(format!(
                    "fetch: {method} 请求不能带 body（浏览器会拒绝）"
                )));
            }
            // allowlist 对 fetch 同样生效：相对 URL 先用当前页地址解析，再做域名校验。
            let resolved = if policy.is_enabled() {
                let base = session.client.current_url().await.unwrap_or_default();
                crate::url::resolve(&base, &url).unwrap_or_else(|| url.clone())
            } else {
                url.clone()
            };
            policy.check_url(&resolved)?;
            let private_on = policy.block_private_network;
            if private_on {
                crate::net::ssrf::check_url(&resolved).await?;
            }
            let outcome = if private_on && !policy.is_enabled() {
                // 逐跳防护：CDP Fetch 域拦截每一次请求（含每跳重定向落点）先过 ssrf 再放行。
                guarded_fetch(
                    &session.client,
                    &resolved,
                    &method,
                    body.as_deref(),
                    &headers,
                )
                .await?
            } else {
                action::fetch(
                    &session.client,
                    &resolved,
                    &method,
                    body.as_deref(),
                    &headers,
                    policy.is_enabled(),
                )
                .await?
            };
            policy.check_url(&outcome.url)?;
            if private_on {
                crate::net::ssrf::check_url(&outcome.url).await?;
            }
            session.touch()?;
            let human = format!(
                "fetch {method} {url} → {}（{}）{}，正文 {} 字符{}",
                outcome.status,
                if outcome.content_type.is_empty() {
                    "content-type 未给出"
                } else {
                    &outcome.content_type
                },
                if outcome.status_ok { " ok" } else { "" },
                outcome.text.chars().count(),
                if outcome.truncated {
                    "（已截断）"
                } else {
                    ""
                }
            );
            Ok(Reply {
                json: json!({
                    "ok": true,
                    "space": space,
                    "url": outcome.url,
                    "request_url": url,
                    "method": method,
                    "status": outcome.status,
                    "status_ok": outcome.status_ok,
                    "content_type": outcome.content_type,
                    "json": outcome.json,
                    "text": outcome.text,
                    "truncated": outcome.truncated,
                }),
                human,
                raw: None,
            })
        }
        Op::Emulate(args) => exec_emulate(session, space, args).await,
        Op::Links {
            root,
            same_origin,
            limit,
        } => exec_links(session, space, root.as_deref(), same_origin, limit).await,
        Op::Script { ops } => exec_script(session, space, policy, approve, ops).await,
        Op::CdpRaw {
            method,
            params,
            browser,
        } => {
            if method.trim().is_empty() {
                return Err(AbError::BadArg("cdp_raw 需要 method".to_string()));
            }
            if !params.is_null() && !params.is_object() {
                return Err(AbError::BadArg(
                    "cdp_raw 的 params 必须是 JSON 对象".to_string(),
                ));
            }
            let params = if params.is_null() { json!({}) } else { params };
            let page = !browser;
            let result = if page {
                session.client.page_call(&method, params).await?
            } else {
                session.client.browser_call(&method, params).await?
            };
            session.touch()?;
            let value = json!({
                "ok": true,
                "space": space,
                "method": method,
                "page": page,
                "result": result,
            });
            let human = serde_json::to_string_pretty(&value["result"]).unwrap_or_default();
            Ok(Reply {
                json: value,
                human,
                raw: None,
            })
        }
    }
}
