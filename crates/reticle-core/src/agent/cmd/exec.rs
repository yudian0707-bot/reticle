use super::Policy;
use super::*;
use crate::action::{self, Approval, Target};
use crate::error::Result;
use crate::space::Session;
use serde_json::json;

/// 在已打开的会话上执行一条命令。
///
/// 前后各做一次 allowlist 落点校验（只在配置了 allowlist 时生效）：
/// - 进入前：上一次动作或页面脚本可能已经把页面带出白名单（例如 `setTimeout(() => location=…)`）；
/// - 动作后：点击链接 / JS 跳转越界 → 把页面拉回 `about:blank` 并返回安全闸门错误。
pub async fn exec(
    session: &mut Session,
    space: &str,
    policy: &Policy,
    approve: Approval,
    op: Op,
) -> Result<Reply> {
    // 人工接管（0.6.0）：GUI 里点了「接管中」时，有副作用的动作先挂起等交还，
    // 超时返回 paused_by_human（绝不偷偷点下去抢用户的鼠标）。
    if op.has_side_effect() {
        crate::pause::wait_if_paused(space).await?;
    }
    // 动作探针收口：确保页面里有 `window.__ab.resolveTarget`（没有就补注一次引擎）。
    if op.needs_query_api() {
        action::ensure_query_api(&session.client).await?;
    }
    // `--record`：动作前先把目标翻译成稳定候选链（动作后页面可能已经变了）。
    let record_path = policy.record.clone();
    let mut record_targets: Vec<String> = Vec::new();
    if record_path.is_some() {
        if let Some((raw, expect)) = record_target_of(&op, session) {
            if let Ok(parsed) = Target::parse(&raw) {
                record_targets =
                    action::describe_targets(&session.client, &parsed, expect.as_deref())
                        .await
                        .unwrap_or_default();
            }
        }
    }
    // Op::Dialog 前置时渲染进程可能被 JS 弹框阻塞，允许跳过前置求值，动作后仍严格复核。
    let allow_blocked_pre = matches!(op, Op::Dialog { .. });
    guard_landing_ex(policy, session, allow_blocked_pre).await?;
    // `--observe`：动作前订阅 CDP 事件，动作后把「期间发生了什么」折进返回体。
    let observer = if policy.observe {
        Some(crate::observe::Observer::start_for(&session.client, Some(space.to_string())).await)
    } else {
        None
    };
    // `--delta`：动作前先抓一份紧凑文本基线，动作后算有界增量差异。
    let delta_base = if super::delta::wants_delta(&op) {
        Some(
            super::delta::capture(&session.client)
                .await
                .unwrap_or_default(),
        )
    } else {
        None
    };
    let mut reply = exec_op(session, space, policy, approve, op.clone()).await?;
    if let Some((prev_url, prev_lines)) = &delta_base {
        if let Ok(d) = super::delta::finish(&session.client, prev_url, prev_lines).await {
            if let Some(obj) = reply.json.as_object_mut() {
                obj.insert("delta".to_string(), d);
            }
        }
    }
    if let Some(path) = &record_path {
        if let Some(mut step) = step_from_op(&op, record_targets) {
            if let Some(obj) = step.as_object_mut() {
                obj.insert("at_ms".to_string(), json!(crate::paths::now_ms()));
            }
            crate::flow::append_step_async(path, step).await?;
        }
    }
    guard_landing(policy, session).await?;
    if let Some(obs) = observer {
        reply.attach_observe(obs.finish().await);
    }
    Ok(reply)
}

/// allowlist 或 `--block-private-network` 开启时校验当前落点；越界就把页面拉回 `about:blank` 并返回安全闸门错误。
pub(crate) async fn guard_landing(policy: &Policy, session: &mut Session) -> Result<()> {
    guard_landing_ex(policy, session, false).await
}

async fn guard_landing_ex(
    policy: &Policy,
    session: &mut Session,
    allow_eval_err: bool,
) -> Result<()> {
    if !policy.is_enabled() && !policy.block_private_network {
        return Ok(());
    }
    let url = match session.client.current_url().await {
        Ok(u) => u,
        Err(_) if allow_eval_err => return Ok(()),
        Err(e) => {
            let _ = session.client.navigate("about:blank").await;
            return Err(AbError::Policy(format!(
                "安全策略启用时无法核验当前页面 URL（fail-closed）: {e}"
            )));
        }
    };
    if url.is_empty() || url == "about:blank" {
        return Ok(());
    }
    if policy.is_enabled() {
        if let Err(err) = policy.check_url(&url) {
            let _ = session.client.navigate("about:blank").await;
            return Err(err);
        }
    }
    if policy.block_private_network {
        if let Err(err) = crate::net::ssrf::check_url(&url).await {
            let _ = session.client.navigate("about:blank").await;
            return Err(err);
        }
    }
    Ok(())
}
