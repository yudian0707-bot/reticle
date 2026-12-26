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
/// 1. 有 serve 就转发（命中即返回；serve 输出的 stdout 与直连逐字节一致）；
/// 2. 没有 serve / 连不上 / 响应坏 → 直连（`--direct` 强制走这条）；
/// 3. serve 真的执行了命令并报错 → 原样返回错误，**不重放**（避免 click 跑两次）。
pub(crate) async fn run_op(ctx: &Ctx, op: agent::cmd::Op) -> Result<u8> {
    // 参数/策略错误在拉起内核之前就报（与 S1/S2 的退出码语义一致）。
    agent::cmd::precheck(&ctx.policy, &op)?;
    let want_json = op_want_json(&op, ctx.json);
    let started = Instant::now();
    // `--record` 必须在本地直连执行：serve 那侧不认识 flow 文件，远端跑完录不到。
    if !ctx.direct && ctx.policy.record.is_none() {
        match crate::remote::try_exec(
            &ctx.space,
            &ctx.policy.allow,
            ctx.approve_flag(),
            &op,
            want_json,
            ctx.policy.observe,
        )
        .await
        {
            Ok(Some(stdout)) => {
                log_route(&op, "server_hit", started);
                print!("{stdout}");
                use std::io::Write as _;
                let _ = std::io::stdout().flush();
                return Ok(0);
            }
            Ok(None) => {}
            Err(e) if !op.has_side_effect() && matches!(e, AbError::Other(_) | AbError::Io(_)) => {
                log_route(&op, "serve_err_fallback", started);
            }
            Err(e) => {
                log_route(&op, "server_err", started);
                return Err(e);
            }
        }
    }
    // 直连：dialog 不能先建完整会话。弹框开着时渲染进程被 JS 阻塞，`Session::open` 里的
    // `Page.enable` / `Runtime.enable` 等不到回应（实测卡满 20 s 超时）；而这条命令只需要
    // 「连 ws + attach + enable + handle」四步，走 `space::DialogChannel` 轻量通道。
    // （serve 命中时不走这里：serve 的缓存会话早就 enable 过 Page，它才接得住弹框。）
    if matches!(op, agent::cmd::Op::Dialog { .. }) {
        let reply = agent::cmd::exec_dialog_light(&ctx.space, &op).await?;
        log_route(&op, "direct_dialog", started);
        print!("{}", reply.render(want_json));
        return Ok(0);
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
        &op,
        if ctx.direct {
            "direct"
        } else {
            "direct_fallback"
        },
        started,
    );
    print!("{}", reply.render(want_json));
    Ok(0)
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
