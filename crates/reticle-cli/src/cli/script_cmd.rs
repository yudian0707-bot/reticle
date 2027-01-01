use super::*;
use reticle_core::agent::{self};
use reticle_core::error::{AbError, Result};
use serde_json::{json, Value};
use std::path::Path;
use std::time::Instant;

/// `script`：读 JSON（`--file` 或 stdin）→ 解析成 op 列表 → 交给同一套执行入口。
///
/// 转发给 serve 时整段只走一次 HTTP（一条 CDP 长连接内按序执行），比 shell 里连着
/// 调 N 次 CLI 省掉 N 次「起进程 + 连 CDP + 等稳定」。
pub(crate) async fn script_cmd(ctx: &Ctx, file: Option<&Path>) -> Result<u8> {
    let text = match file {
        Some(path) => std::fs::read_to_string(path)
            .map_err(|e| AbError::BadArg(format!("读不到 script 文件 {}: {e}", path.display())))?,
        None => {
            use tokio::io::AsyncReadExt as _;
            let mut buf = String::new();
            let mut stdin = tokio::io::stdin();
            stdin
                .read_to_string(&mut buf)
                .await
                .map_err(|e| AbError::BadArg(format!("读 stdin 失败: {e}")))?;
            buf
        }
    };
    let ops = parse_script_ops(&text)?;
    run_op(ctx, agent::cmd::Op::Script { ops }).await
}

/// 把 script 的 JSON 文本解析成 op 列表。
///
/// 接受两种写法：op 对象**数组**（标准），或**单个 op 对象**（省一层方括号，方便
/// `echo '{"op":"title"}' | reticle script`）。每条 op 都要求是对象且带 `op` 字段。
pub(crate) fn parse_script_ops(text: &str) -> Result<Vec<agent::cmd::Op>> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Err(AbError::BadArg(
            "script 需要从 stdin 或 --file 读一段 JSON：op 对象数组，形如 [{\"op\":\"open\",\"url\":\"https://…\"}]"
                .to_string(),
        ));
    }
    let value: Value = serde_json::from_str(trimmed)
        .map_err(|e| AbError::BadArg(format!("script 输入不是合法 JSON: {e}")))?;
    match value {
        Value::Array(items) => items
            .into_iter()
            .enumerate()
            .map(|(index, item)| {
                serde_json::from_value::<agent::cmd::Op>(item).map_err(|e| {
                    AbError::BadArg(format!("script 第 {} 条 op 解析失败: {e}", index + 1))
                })
            })
            .collect(),
        Value::Object(_) => Ok(vec![serde_json::from_value::<agent::cmd::Op>(value)
            .map_err(|e| AbError::BadArg(format!("script 的单条 op 解析失败: {e}")))?]),
        other => Err(AbError::BadArg(format!(
            "script 需要 op 对象数组（形如 [{{\"op\":\"open\",\"url\":\"…\"}}]），收到: {other}"
        ))),
    }
}

// ---------------------------------------------------------------------------
// 统一出入口：先走常驻 serve，miss 就回退直连（两条路共用 agent::cmd::exec）
// ---------------------------------------------------------------------------

/// 命令是否按 `--json` 渲染（`snapshot --format json` 强制 JSON）。
pub(crate) fn op_want_json(op: &agent::cmd::Op, global_json: bool) -> bool {
    match op {
        agent::cmd::Op::Snapshot { format, .. } => {
            format.eq_ignore_ascii_case("json") || global_json
        }
        _ => global_json,
    }
}

/// 单条命令的执行入口。
///
/// 1. Obscura Space：先确保有常驻 serve（auto-serve 桥），让命令走 SessionPool 长连接；
/// 2. 有 serve 就转发（命中即返回；输出与直连一致，可带 engine / fallback_from 标注）；
/// 3. 没有 serve / 连不上 / 响应坏 → 直连（`--direct` 强制走这条）；
/// 4. serve 真的执行了命令并报错 → 原样返回错误，不重放；
/// 5. `--engine auto` 选中 Obscura 却失败 → 释放该 Space 并透明回退 Chromium 重试一次。
pub(crate) async fn run_op(ctx: &Ctx, op: agent::cmd::Op) -> Result<u8> {
    agent::cmd::precheck(&ctx.policy, &op)?;
    let plan = planned_engine(ctx);
    let fallback_ok = auto_fallback_eligible(ctx, plan);
    match run_op_inner(ctx, &op, plan, None).await {
        Ok(()) => Ok(0),
        Err(e) if fallback_ok && is_fallback_error(&e) => {
            tracing::info!(error = %e, space = %ctx.space, "auto 模式 Obscura 失败，释放 Space 并回退 Chromium 重试一次");
            release_space(&ctx.space).await;
            let mut ctx2 = ctx.shallow_clone();
            ctx2.launch.engine = reticle_core::kernel::EngineChoice::Chromium;
            ctx2.launch.engine_explicit = true;
            run_op_inner(
                &ctx2,
                &op,
                reticle_core::kernel::EngineChoice::Chromium,
                Some("obscura"),
            )
            .await?;
            Ok(0)
        }
        Err(e) => Err(e),
    }
}

async fn run_op_inner(
    ctx: &Ctx,
    op: &agent::cmd::Op,
    plan: reticle_core::kernel::EngineChoice,
    fallback_from: Option<&str>,
) -> Result<()> {
    // --block-private-network：先预检再决定是否拉起/复用浏览器（拒绝时不新建 Space）。
    agent::cmd::precheck_ssrf(&ctx.policy, op).await?;
    let want_json = op_want_json(op, ctx.json);
    let started = Instant::now();
    let annotate = should_annotate(ctx, plan);
    let label = engine_label(ctx, plan);
    let is_obscura = plan == reticle_core::kernel::EngineChoice::Obscura;
    // `--record` 必须在本地直连执行（serve 不认识 flow 文件，远端跑完录不到）。
    if !ctx.direct && ctx.policy.record.is_none() {
        // Obscura（每连接独占 isolate）与 emulate（Emulation.* 是会话级状态）都需要
        // 常驻 serve 的 SessionPool 长连接才能在跨 CLI 进程间生效。
        if is_obscura || matches!(op, agent::cmd::Op::Emulate(_)) {
            let _ = ensure_serve().await;
        }
        match crate::remote::try_exec(
            &ctx.space,
            &ctx.policy.allow,
            ctx.approve_flag(),
            op,
            want_json,
            ctx.policy.observe,
            &ctx.launch,
            ctx.policy.block_trackers,
            ctx.policy.block_private_network,
        )
        .await
        {
            Ok(Some(stdout)) => {
                log_route(op, "server_hit", started);
                let text = if want_json && annotate {
                    decorate_json(&stdout, label, fallback_from)
                } else {
                    stdout
                };
                print!("{text}");
                use std::io::Write as _;
                let _ = std::io::stdout().flush();
                return Ok(());
            }
            Ok(None) => {}
            Err(e) if !op.has_side_effect() && matches!(e, AbError::Other(_) | AbError::Io(_)) => {
                log_route(op, "serve_err_fallback", started);
            }
            Err(e) => {
                log_route(op, "server_err", started);
                return Err(e);
            }
        }
    }
    // 直连：dialog 不能先建完整会话（弹框会把渲染进程卡住），走轻量通道。
    if matches!(op, agent::cmd::Op::Dialog { .. }) {
        let reply = agent::cmd::exec_dialog_light(&ctx.space, op).await?;
        log_route(op, "direct_dialog", started);
        print!("{}", reply.render(want_json));
        return Ok(());
    }
    let mut session = ctx.session().await?;
    let reply = agent::cmd::exec(
        &mut session,
        &ctx.space,
        &ctx.policy,
        ctx.approve,
        op.clone(),
    )
    .await?;
    log_route(
        op,
        if ctx.direct {
            "direct"
        } else {
            "direct_fallback"
        },
        started,
    );
    let rendered = reply.render(want_json);
    let text = if want_json && annotate {
        decorate_json(&rendered, label, fallback_from)
    } else {
        rendered
    };
    print!("{text}");
    Ok(())
}

/// 结构化打点：每条命令一行（`route` = server_hit / direct / direct_fallback / …）。
pub(crate) fn log_route(op: &agent::cmd::Op, route: &str, started: Instant) {
    tracing::info!(
        target: "ab.cli",
        evt = "cmd",
        cmd = op.name(),
        route = %route,
        elapsed_ms = started.elapsed().as_millis() as u64,
        "命令完成"
    );
}

/// 百分位（线性插值；样本少时就是最近的两个）。
pub(crate) fn percentile(sorted: &[u128], p: f64) -> u128 {
    if sorted.is_empty() {
        return 0;
    }
    if sorted.len() == 1 {
        return sorted[0];
    }
    let rank = (p / 100.0) * (sorted.len() - 1) as f64;
    let lo = rank.floor() as usize;
    let hi = rank.ceil() as usize;
    if lo == hi {
        sorted[lo]
    } else {
        let w = rank - lo as f64;
        (sorted[lo] as f64 * (1.0 - w) + sorted[hi] as f64 * w).round() as u128
    }
}

pub(crate) fn summarise(mut samples: Vec<u128>) -> Value {
    samples.sort_unstable();
    json!({
        "n": samples.len(),
        "p50_ms": percentile(&samples, 50.0),
        "p95_ms": percentile(&samples, 95.0),
        "max_ms": samples.last().copied().unwrap_or(0),
    })
}
