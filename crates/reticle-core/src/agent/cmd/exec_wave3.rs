//! 0.11.0 Wave 3 命令执行：`extract` 与 `type --submit`（保持 exec_op.rs ≤ 600 行）。

use super::*;
use crate::action::{self, Target};
use crate::error::Result;
use crate::space::Session;
use serde_json::json;

/// `reticle type [--submit]`：输入文本，可选直接发 Enter 提交表单（含高危表单审批闸门、子 frame 提交与 settle）。
#[allow(clippy::too_many_arguments)]
pub(crate) async fn exec_type(
    session: &mut Session,
    space: &str,
    approve: Approval,
    raw_target: String,
    text: String,
    submit: bool,
    diff: bool,
) -> Result<Reply> {
    let target = Target::parse(&raw_target)?;
    let frame = frame_of(session, &target);
    if submit {
        let (danger, danger_reason) = submit_danger_of(session, &raw_target).await?;
        let probe = json!({ "danger": danger, "danger_reason": danger_reason });
        action::danger_gate(&probe, &target, approve, space, "TYPE_SUBMIT").await?;
    }
    let before_url = if submit {
        session.client.current_url().await.unwrap_or_default()
    } else {
        String::new()
    };
    let value = match frame.as_deref() {
        Some(fid) => action::type_in_frame(&session.client, fid, &target, &text).await?,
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
    if submit {
        match frame.as_deref() {
            Some(fid) => action::submit_in_frame(&session.client, fid, &target).await?,
            None => {
                action::press(&session.client, "Enter").await?;
            }
        }
        action::settle(&session.client, &before_url).await;
    }
    session.touch()?;
    if diff {
        return exec_diff(session, space).await;
    }
    Ok(Reply {
        json: json!({
            "ok": true,
            "space": space,
            "target": raw_target,
            "value": value,
            "submitted": submit,
        }),
        human: format!(
            "已输入到 {}: {:?}{}",
            target.describe(),
            value,
            if submit {
                "（并按 Enter 提交）"
            } else {
                ""
            }
        ),
        raw: None,
    })
}

/// `reticle extract table|meta`：结构化表格 / 元数据抽取（支持 `expect_doc` 与子 frame `--root @ref`）。
pub(crate) async fn exec_extract(
    session: &mut Session,
    space: &str,
    kind: &str,
    root: Option<&str>,
    index: Option<usize>,
    format: &str,
) -> Result<Reply> {
    let parsed_root = match root {
        Some(r) if !r.trim().is_empty() => Some(Target::parse(r)?),
        _ => None,
    };
    let frame = parsed_root.as_ref().and_then(|t| frame_of(session, t));
    let out = match frame.as_deref() {
        Some(fid) => {
            action::extract_in_frame(
                &session.client,
                fid,
                kind,
                parsed_root.as_ref(),
                index,
                format,
            )
            .await?
        }
        None => {
            action::extract(
                &session.client,
                kind,
                parsed_root.as_ref(),
                session.state.snapshot_doc_id.as_deref(),
                index,
                format,
            )
            .await?
        }
    };
    session.touch()?;
    let mut payload = out.json;
    if let Some(obj) = payload.as_object_mut() {
        obj.insert("space".to_string(), json!(space));
        if let Some(csv) = &out.csv {
            obj.insert("csv".to_string(), json!(csv));
        }
    }
    Ok(Reply {
        json: payload,
        human: out.human,
        raw: out.csv,
    })
}
