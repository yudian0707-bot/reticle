use super::script_cmd::*;
use super::*;
use reticle_core::agent::{self};
use reticle_core::error::Result;
use std::path::Path;

/// 打开 URL：导航 → readyState → **等 DOM 静默** → 把「可能不是最终形态」的信号
/// 明确回报。
///
/// 为什么 open 必须自己等静默（而不是让调用方 sleep）：验收脚本、agent 都是
/// 「open 完立刻 snapshot」，这些空档本来就不该由调用方去猜。实测 bing 搜索页在
/// readyState=complete 之后仍有 0.5–1.0 s 的持续 DOM 变动，那段时间里拍的快照
/// 是半成品（元素被换、ref 表对不上）。
pub(crate) async fn open(ctx: &Ctx, raw_url: &str) -> Result<u8> {
    run_op(
        ctx,
        agent::cmd::Op::Open {
            url: raw_url.to_string(),
        },
    )
    .await
}

pub(crate) async fn title(ctx: &Ctx) -> Result<u8> {
    run_op(ctx, agent::cmd::Op::Title).await
}

pub(crate) async fn url(ctx: &Ctx) -> Result<u8> {
    run_op(ctx, agent::cmd::Op::Url).await
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn snapshot_cmd(
    ctx: &Ctx,
    format: &str,
    scope: &str,
    diff: bool,
    raw_clickable: bool,
    root: Option<String>,
    no_closed_shadow: bool,
) -> Result<u8> {
    run_op(
        ctx,
        agent::cmd::Op::Snapshot {
            format: format.to_string(),
            scope: scope.to_string(),
            diff,
            raw_clickable,
            root: root.clone(),
            no_closed_shadow,
        },
    )
    .await
}

pub(crate) async fn click(ctx: &Ctx, raw_target: &str, diff: bool) -> Result<u8> {
    run_op(
        ctx,
        agent::cmd::Op::Click {
            target: raw_target.to_string(),
            diff,
        },
    )
    .await
}

pub(crate) async fn type_cmd(ctx: &Ctx, raw_target: &str, text: &str, diff: bool) -> Result<u8> {
    run_op(
        ctx,
        agent::cmd::Op::Type {
            target: raw_target.to_string(),
            text: text.to_string(),
            diff,
        },
    )
    .await
}

pub(crate) async fn press(ctx: &Ctx, key: &str, diff: bool) -> Result<u8> {
    run_op(
        ctx,
        agent::cmd::Op::Press {
            key: key.to_string(),
            diff,
        },
    )
    .await
}

pub(crate) async fn scroll(ctx: &Ctx, direction: &str, diff: bool) -> Result<u8> {
    run_op(
        ctx,
        agent::cmd::Op::Scroll {
            direction: direction.to_string(),
            diff,
        },
    )
    .await
}

pub(crate) async fn screenshot(ctx: &Ctx, out: Option<&Path>) -> Result<u8> {
    run_op(
        ctx,
        agent::cmd::Op::Screenshot {
            out: out.map(|p| p.display().to_string()),
        },
    )
    .await
}

pub(crate) async fn evaluate(ctx: &Ctx, expression: &str) -> Result<u8> {
    run_op(
        ctx,
        agent::cmd::Op::Evaluate {
            expression: expression.to_string(),
        },
    )
    .await
}

// ---------------------------------------------------------------------------
// S4：wait_for / tabs / cdp_raw / MCP
// ---------------------------------------------------------------------------

pub(crate) async fn wait_for_cmd(
    ctx: &Ctx,
    selector: Option<String>,
    text: Option<String>,
    fn_expr: Option<String>,
    url: Option<String>,
    timeout_ms: u64,
) -> Result<u8> {
    run_op(
        ctx,
        agent::cmd::Op::WaitFor {
            selector,
            text,
            fn_expr,
            url,
            timeout_ms,
        },
    )
    .await
}

pub(crate) async fn tabs_cmd(ctx: &Ctx) -> Result<u8> {
    if ctx.json {
        return run_op(ctx, agent::cmd::Op::Tabs).await;
    }
    let mut session = ctx.session().await?;
    let reply = agent::cmd::exec(
        &mut session,
        &ctx.space,
        &ctx.policy,
        ctx.approve,
        agent::cmd::Op::Tabs,
    )
    .await?;
    let st = Style::detect();
    let tabs = reply
        .json
        .get("tabs")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    println!(
        "{}  {}",
        st.bold(&st.accent("TABS")),
        st.muted(&format!("{} · {} 个标签页", ctx.space, tabs.len()))
    );
    println!("{}", st.hr(78));
    for (i, tab) in tabs.iter().enumerate() {
        let current = tab["current"].as_bool().unwrap_or(false);
        let mark = if current {
            st.accent("▸")
        } else {
            st.muted(" ")
        };
        let title = st.trunc(tab["title"].as_str().unwrap_or("(无标题)"), 34);
        let title = st.pad(&title, 34);
        let title = if current {
            st.bold(&title)
        } else {
            st.muted(&title)
        };
        println!(
            "{} {} {} {}",
            mark,
            st.muted(&format!("{:>2}", i + 1)),
            title,
            st.muted(tab["url"].as_str().unwrap_or(""))
        );
    }
    Ok(0)
}
