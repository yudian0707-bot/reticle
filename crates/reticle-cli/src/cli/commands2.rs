use super::script_cmd::*;
use super::*;
use reticle_core::agent::{self};
use reticle_core::error::{AbError, Result};
use serde_json::Value;

pub(crate) async fn cdp_raw_cmd(
    ctx: &Ctx,
    method: &str,
    raw_params: &str,
    browser: bool,
) -> Result<u8> {
    let params: Value = serde_json::from_str(raw_params)
        .map_err(|e| AbError::BadArg(format!("--params 不是合法 JSON: {e}")))?;
    run_op(
        ctx,
        agent::cmd::Op::CdpRaw {
            method: method.to_string(),
            params,
            browser,
        },
    )
    .await
}

// ---------------------------------------------------------------------------
// S9：动作面补齐（hover / dblclick / drag / select / upload / dialog / fetch）+ script
// ---------------------------------------------------------------------------

pub(crate) async fn hover_cmd(ctx: &Ctx, target: &str, diff: bool) -> Result<u8> {
    run_op(
        ctx,
        agent::cmd::Op::Hover {
            target: target.to_string(),
            diff,
        },
    )
    .await
}

pub(crate) async fn highlight_cmd(ctx: &Ctx, target: &str, duration_ms: u64) -> Result<u8> {
    run_op(
        ctx,
        agent::cmd::Op::Highlight {
            target: target.to_string(),
            duration_ms,
        },
    )
    .await
}

pub(crate) async fn dblclick_cmd(ctx: &Ctx, target: &str, diff: bool, delta: bool) -> Result<u8> {
    run_op(
        ctx,
        agent::cmd::Op::DblClick {
            target: target.to_string(),
            diff,
            delta,
        },
    )
    .await
}

pub(crate) async fn drag_cmd(ctx: &Ctx, from: &str, to: &str, diff: bool) -> Result<u8> {
    run_op(
        ctx,
        agent::cmd::Op::Drag {
            from: from.to_string(),
            to: to.to_string(),
            diff,
        },
    )
    .await
}

pub(crate) async fn select_cmd(
    ctx: &Ctx,
    target: &str,
    value: &str,
    diff: bool,
    delta: bool,
) -> Result<u8> {
    run_op(
        ctx,
        agent::cmd::Op::Select {
            target: target.to_string(),
            value: value.to_string(),
            diff,
            delta,
        },
    )
    .await
}

pub(crate) async fn upload_cmd(
    ctx: &Ctx,
    target: &str,
    files: &[String],
    diff: bool,
) -> Result<u8> {
    // 路径在 CLI 侧就转绝对路径：转发给常驻 serve 时，相对路径会按 serve 的 cwd 解析
    // （不是命令所在的目录），传绝对值两条路才一致。
    let files: Vec<String> = files
        .iter()
        .map(|f| {
            std::path::absolute(f)
                .map(|p| p.display().to_string())
                .unwrap_or_else(|_| f.clone())
        })
        .collect();
    run_op(
        ctx,
        agent::cmd::Op::Upload {
            target: target.to_string(),
            files,
            diff,
        },
    )
    .await
}

pub(crate) async fn dialog_cmd(ctx: &Ctx, action: &str) -> Result<u8> {
    run_op(
        ctx,
        agent::cmd::Op::Dialog {
            action: action.to_string(),
        },
    )
    .await
}

pub(crate) async fn fetch_cmd(
    ctx: &Ctx,
    url: &str,
    method: &str,
    body: Option<&str>,
    headers: &[String],
) -> Result<u8> {
    run_op(
        ctx,
        agent::cmd::Op::Fetch {
            url: url.to_string(),
            method: method.to_string(),
            body: body.map(str::to_string),
            headers: headers.to_vec(),
        },
    )
    .await
}
