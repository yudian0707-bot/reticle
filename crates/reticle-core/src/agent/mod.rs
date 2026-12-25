//! Agent 操作层（S4）：CLI 与 MCP 共用的 12 个操作。
//!
//! 每个函数只做一件事：打开/复用 Space → 调用 reticle-core 的 snapshot/action/CDP →
//! 返回**与 CLI `--json` 完全同形**的 JSON。MCP server（`reticle-cli/src/mcp.rs`）与
//! CLI 的新命令都直接调这里；安全闸门（allowlist、危险动作 `--approve`）也在这层。
//!
//! 与 CLI 的关系：CLI 的 8 个老命令在 S1/S2 就写好了人类可读输出，S4 不重写它们
//! （避免回归）；MCP 走本层，参数/返回形状与 CLI 的 `--json` 一致，并由 S4 验收
//! 机械比对（同一页面同一表达式，CLI 与 MCP 的结果必须逐字段相等）。

pub mod cmd;
pub mod policy;

use std::path::PathBuf;
use std::time::{Duration, Instant};

use base64::Engine as _;
use serde_json::{json, Value};

use crate::action::Approval;
use crate::error::{AbError, Result};
use crate::kernel::LaunchOptions;
use crate::snapshot::{self, Scope};
use crate::space::{Session, SpaceState};
use crate::{action, stability, url};

pub use policy::Policy;

/// 操作上下文：目标 Space + 启动参数 + 安全策略。
#[derive(Debug, Clone)]
pub struct Ctx {
    pub space: String,
    pub launch: LaunchOptions,
    pub policy: Policy,
}

impl Ctx {
    pub fn new(space: impl Into<String>, launch: LaunchOptions, policy: Policy) -> Self {
        Self {
            space: space.into(),
            launch,
            policy,
        }
    }

    pub(crate) async fn session(&self) -> Result<Session> {
        Session::open(&self.space, &self.launch).await
    }
}

/// `open`：归一化 URL → allowlist 检查 → 导航 → 等 DOM 静默。
pub async fn open(ctx: &Ctx, raw_url: &str) -> Result<Value> {
    let target = url::normalise(raw_url);
    ctx.policy.check_url(&target)?;
    let mut session = ctx.session().await?;
    session.client.navigate(&target).await?;
    let settle = stability::wait(&session.client, stability::SettleOptions::open()).await;
    let notices = stability::notices(&session.client)
        .await
        .unwrap_or_default();
    let title = session.client.current_title().await.unwrap_or_default();
    let final_url = session.client.current_url().await.unwrap_or_default();
    session.touch()?;

    Ok(json!({
        "ok": true,
        "space": ctx.space,
        "url": final_url,
        "title": title,
        "kernel": {
            "pid": session.kernel.pid,
            "port": session.kernel.port,
            "version": session.kernel.version,
            "reused": session.kernel.reused,
        },
        "settle": settle.to_json(),
        "notices": notices.to_json(),
    }))
}

/// 快照结果：JSON（原样给 MCP）＋紧凑文本（CLI 人类可读）。
pub struct SnapshotOutcome {
    pub json: Value,
    pub text: String,
    pub url: String,
    pub unchanged: bool,
    pub diff_text: Option<String>,
    pub first: bool,
}

/// `snapshot`：与 CLI 相同的「短稳定等待 + 采集 + 记录 docId」。
pub async fn snapshot(ctx: &Ctx, scope: Scope, diff: bool) -> Result<SnapshotOutcome> {
    let mut session = ctx.session().await?;
    session.ensure_snapshot().await?;
    let settle = stability::wait(&session.client, stability::SettleOptions::snapshot()).await;
    let mut snap = snapshot::capture(&session.client, snapshot::Options { scope, diff }).await?;
    if let Some(stats) = snap.stats.as_object_mut() {
        stats.insert("settle".to_string(), settle.to_json());
    }
    session.remember_snapshot_doc(&snap.doc_id);
    session.touch()?;

    let mut text = snap.to_text();
    // WebMCP 公告：一次 `typeof` 探测（~10ms），页面没有就什么都不加。
    if let Some(line) = crate::webmcp::hint_session(&mut session).await {
        text.push('\n');
        text.push_str(&line);
    }

    let first = snap
        .diff
        .as_ref()
        .and_then(|d| d.get("first"))
        .and_then(Value::as_bool)
        .unwrap_or(true);
    Ok(SnapshotOutcome {
        json: snap.to_json(),
        text,
        url: snap.url.clone(),
        unchanged: snap.unchanged(),
        diff_text: snap.diff_text().map(str::to_string),
        first,
    })
}

/// 动作可能触发页面跳转（点链接、JS 改 location）。allowlist 开启时，
/// 动作后校验一次落点；越界就把页面拉回 `about:blank` 并报安全闸门错误。
/// 这不能阻止请求本身（页面已经加载），但能让 agent 立刻看到越界并停下。
async fn guard_after(ctx: &Ctx, session: &mut Session) -> Result<()> {
    if !ctx.policy.is_enabled() {
        return Ok(());
    }
    let url = session.client.current_url().await.unwrap_or_default();
    if url.is_empty() || url == "about:blank" {
        return Ok(());
    }
    if let Err(err) = ctx.policy.check_url(&url) {
        let _ = session.client.navigate("about:blank").await;
        return Err(err);
    }
    Ok(())
}

/// `click`：危险动作闸门在 [`action::click`] 里，`approve` 由调用方透传。
pub async fn click(ctx: &Ctx, raw_target: &str, diff: bool, approve: Approval) -> Result<Value> {
    let target = action::Target::parse(raw_target)?;
    let mut session = ctx.session().await?;
    let outcome = action::click(
        &session.client,
        &target,
        session.state.snapshot_doc_id.as_deref(),
        approve,
        &ctx.space,
    )
    .await?;
    session.touch()?;
    guard_after(ctx, &mut session).await?;
    if diff {
        return action_diff(ctx, &mut session).await;
    }
    Ok(json!({
        "ok": true,
        "space": ctx.space,
        "target": raw_target,
        "mode": outcome.mode,
        "tag": outcome.tag,
        "name": outcome.name,
        "danger": outcome.danger,
        "danger_reason": outcome.danger_reason,
    }))
}

/// `click` / `dblclick` 的危险动作预检（**不点击**；MCP 的 MRTR 第一轮用）。
pub async fn click_danger(ctx: &Ctx, raw_target: &str) -> Result<(bool, String)> {
    let target = action::Target::parse(raw_target)?;
    let mut session = ctx.session().await?;
    let out = action::probe_danger(
        &session.client,
        &target,
        session.state.snapshot_doc_id.as_deref(),
    )
    .await?;
    session.touch()?;
    Ok(out)
}

/// `type`。
pub async fn type_text(ctx: &Ctx, raw_target: &str, text: &str, diff: bool) -> Result<Value> {
    let target = action::Target::parse(raw_target)?;
    let mut session = ctx.session().await?;
    let value = action::type_text(
        &session.client,
        &target,
        text,
        session.state.snapshot_doc_id.as_deref(),
    )
    .await?;
    session.touch()?;
    guard_after(ctx, &mut session).await?;
    if diff {
        return action_diff(ctx, &mut session).await;
    }
    Ok(json!({"ok": true, "space": ctx.space, "target": raw_target, "value": value}))
}

/// `press`。
pub async fn press(ctx: &Ctx, key: &str, diff: bool) -> Result<Value> {
    let mut session = ctx.session().await?;
    action::press(&session.client, key).await?;
    session.touch()?;
    guard_after(ctx, &mut session).await?;
    if diff {
        return action_diff(ctx, &mut session).await;
    }
    Ok(json!({"ok": true, "space": ctx.space, "key": key}))
}

/// `scroll`。
pub async fn scroll(ctx: &Ctx, direction: &str, diff: bool) -> Result<Value> {
    let spec = action::ScrollSpec::parse(direction)?;
    let mut session = ctx.session().await?;
    let outcome = action::scroll(&session.client, spec).await?;
    session.touch()?;
    guard_after(ctx, &mut session).await?;
    if diff {
        return action_diff(ctx, &mut session).await;
    }
    Ok(json!({
        "ok": true,
        "space": ctx.space,
        "before": outcome.before,
        "after": outcome.after,
        "max": outcome.max,
        "via_wheel": outcome.via_wheel,
    }))
}

/// 动作后的差分（与 CLI 的 `--diff` 同形）。
async fn action_diff(ctx: &Ctx, session: &mut Session) -> Result<Value> {
    session.ensure_snapshot().await?;
    let snap = snapshot::capture(
        &session.client,
        snapshot::Options {
            scope: Scope::Page,
            diff: true,
        },
    )
    .await?;
    session.remember_snapshot_doc(&snap.doc_id);
    Ok(json!({
        "ok": true,
        "space": ctx.space,
        "unchanged": snap.unchanged(),
        "diff": snap.diff,
        "diff_text": snap.diff_text,
        "url": snap.url,
    }))
}

/// 跑一条 [`cmd::Op`] 并直接返回它的 `--json` 形状。
///
/// MCP 的新工具（hover / dblclick / drag / select / upload / dialog / fetch / script）
/// 都走这条路：与 CLI / serve 共用 [`cmd::exec`] 的同一份实现，返回形状与 `--json`
/// 逐字段相同 —— 一致性由结构保证，不靠两边各写一遍再对齐。
pub async fn exec_op(ctx: &Ctx, op: cmd::Op, approve: Approval) -> Result<Value> {
    // dialog 不能先建完整会话：对话框开着时 `Page.enable` / `Runtime.enable` 会等不到
    // 回应（渲染进程被 JS 阻塞），见 `cmd::exec_dialog_light`。
    if matches!(op, cmd::Op::Dialog { .. }) {
        return Ok(cmd::exec_dialog_light(&ctx.space, &op).await?.json);
    }
    let mut session = ctx.session().await?;
    // cmd::exec 内部已经做「动作前 + 动作后」两次 allowlist 落点校验；
    // 这里再 guard_after 一次只是多飞一趟 location.href（v0.5.0 审计漂移 #5）。
    let reply = cmd::exec(&mut session, &ctx.space, &ctx.policy, approve, op).await?;
    Ok(reply.json)
}

/// `evaluate`。
pub async fn evaluate(ctx: &Ctx, expression: &str) -> Result<Value> {
    let mut session = ctx.session().await?;
    let value = session.client.evaluate(expression).await?;
    session.touch()?;
    guard_after(ctx, &mut session).await?;
    Ok(json!({"ok": true, "space": ctx.space, "value": value}))
}

/// `wait_for` 的目标：选择器出现、页面文本出现、JS 表达式为真、或 URL 包含某段。
#[derive(Debug, Clone)]
pub enum WaitTarget {
    Selector(String),
    Text(String),
    /// `--fn`：每轮求值一次这个 JS 表达式，为真即返回
    Function(String),
    /// `--url`：等 `location.href` 包含这个串
    Url(String),
}

/// `wait_for`：每 100 ms 轮询一次，超时按「元素未找到」（退出码 4）报错。
pub async fn wait_for(ctx: &Ctx, target: &WaitTarget, timeout: Duration) -> Result<Value> {
    let mut session = ctx.session().await?;
    let started = Instant::now();
    let deadline = started + timeout;
    loop {
        let expr = match target {
            WaitTarget::Selector(sel) => format!(
                "!!document.querySelector({})",
                serde_json::to_string(sel).unwrap_or_else(|_| "\"\"".to_string())
            ),
            WaitTarget::Text(text) => format!(
                "!!document.body && document.body.innerText.includes({})",
                serde_json::to_string(text).unwrap_or_else(|_| "\"\"".to_string())
            ),
            // 表达式自己可能抛错（元素还没出现）：抛错当「还没到」，继续轮询到超时。
            WaitTarget::Function(expr) => format!(
                "(() => {{ try {{ return !!({expr}); }} catch (e) {{ return false; }} }})()"
            ),
            WaitTarget::Url(substr) => format!(
                "String(location.href || '').includes({})",
                serde_json::to_string(substr).unwrap_or_else(|_| "\"\"".to_string())
            ),
        };
        let found = session
            .client
            .evaluate(&expr)
            .await?
            .as_bool()
            .unwrap_or(false);
        if found {
            let waited_ms = started.elapsed().as_millis() as u64;
            session.touch()?;
            return Ok(match target {
                WaitTarget::Selector(sel) => {
                    json!({"ok": true, "space": ctx.space, "selector": sel, "waited_ms": waited_ms})
                }
                WaitTarget::Text(text) => {
                    json!({"ok": true, "space": ctx.space, "text": text, "waited_ms": waited_ms})
                }
                WaitTarget::Function(expr) => {
                    json!({"ok": true, "space": ctx.space, "fn": expr, "waited_ms": waited_ms})
                }
                WaitTarget::Url(substr) => {
                    json!({"ok": true, "space": ctx.space, "url": substr, "waited_ms": waited_ms})
                }
            });
        }
        if Instant::now() >= deadline {
            let what = match target {
                WaitTarget::Selector(sel) => format!("选择器 {sel}"),
                WaitTarget::Text(text) => format!("文本 {text:?}"),
                WaitTarget::Function(expr) => format!("表达式 {expr}"),
                WaitTarget::Url(substr) => format!("URL 包含 {substr:?}"),
            };
            return Err(AbError::ElementNotFound(format!(
                "wait_for 超时（{} ms）：{} 没出现",
                timeout.as_millis(),
                what
            )));
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// 截图结果（MCP 还要把 PNG 作为图片内容返回）。
pub struct ScreenshotOutcome {
    pub path: PathBuf,
    pub bytes: u64,
    pub base64: String,
}

/// `screenshot`。
pub async fn screenshot(ctx: &Ctx, out: Option<&std::path::Path>) -> Result<ScreenshotOutcome> {
    let mut session = ctx.session().await?;
    let path = action::screenshot(&session.client, out, &ctx.space).await?;
    session.touch()?;
    let data = std::fs::read(&path)?;
    let bytes = data.len() as u64;
    let base64 = base64::engine::general_purpose::STANDARD.encode(&data);
    Ok(ScreenshotOutcome {
        path,
        bytes,
        base64,
    })
}

/// `tabs`：列出当前 Space 的所有 page target。
pub async fn tabs(ctx: &Ctx) -> Result<Value> {
    let mut session = ctx.session().await?;
    let current = session.client.target_id().to_string();
    let targets = session.client.list_targets().await?;
    session.touch()?;
    let tabs: Vec<Value> = targets
        .iter()
        .filter(|t| t.kind == "page")
        .map(|t| {
            json!({
                "id": t.target_id,
                "url": t.url,
                "title": t.title,
                "current": t.target_id == current,
            })
        })
        .collect();
    Ok(json!({"ok": true, "space": ctx.space, "count": tabs.len(), "tabs": tabs}))
}

/// `spaces`：全机 Space 概览（不需要目标 Space 存活）。
pub async fn spaces(_ctx: &Ctx) -> Result<Value> {
    let states = SpaceState::list_all();
    let now = crate::paths::now_ms();
    let mut rows = Vec::new();
    for state in states {
        let alive = if state.ws_url.is_empty() {
            state.pid != 0 && crate::proc::pid_alive(state.pid)
        } else {
            crate::kernel::is_alive(state.port, &state.ws_url).await
        };
        let tabs = if alive && !state.ws_url.is_empty() {
            let probe = async {
                let client = crate::cdp::CdpClient::connect(&state.ws_url).await.ok()?;
                client.page_count().await.ok()
            };
            tokio::time::timeout(Duration::from_secs(5), probe)
                .await
                .ok()
                .flatten()
        } else {
            None
        };
        let uptime_ms = now.saturating_sub(state.created_at_ms);
        let idle = crate::reaper::idle_ms(&state, now);
        // 与 CLI `space list --json` 同一组字段（0.5.0 的 mode/attached/pinned/idle_ms 不能漏）。
        rows.push(json!({
            "name": state.name,
            "mode": state.mode,
            "attached": state.is_attached(),
            "pinned": state.pinned,
            "pid": state.pid,
            "port": state.port,
            "alive": alive,
            "tabs": tabs,
            "uptime_ms": uptime_ms,
            "uptime": human_uptime(uptime_ms),
            "idle_ms": idle,
            "idle": human_uptime(idle),
            "kernel": state.kernel_kind,
            "version": state.kernel_version,
            "profile": state.user_data_dir,
        }));
    }
    Ok(json!({"ok": true, "count": rows.len(), "spaces": rows}))
}

/// `cdp_raw`：直接转发一条 CDP 命令。
///
/// `page = true` 走 page session（默认），否则走 browser 级。
pub async fn cdp_raw(ctx: &Ctx, method: &str, params: Value, page: bool) -> Result<Value> {
    if method.trim().is_empty() {
        return Err(AbError::BadArg("cdp_raw 需要 method".to_string()));
    }
    if !params.is_null() && !params.is_object() {
        return Err(AbError::BadArg(
            "cdp_raw 的 params 必须是 JSON 对象".to_string(),
        ));
    }
    let params = if params.is_null() { json!({}) } else { params };
    let mut session = ctx.session().await?;
    let result = if page {
        session.client.page_call(method, params).await?
    } else {
        session.client.browser_call(method, params).await?
    };
    session.touch()?;
    Ok(json!({
        "ok": true,
        "space": ctx.space,
        "method": method,
        "page": page,
        "result": result,
    }))
}

/// 与 CLI 的 `human_uptime` 同口径（`2d3h4m` / `3h4m` / `4m5s` / `5s`）。
fn human_uptime(ms: u64) -> String {
    let secs = ms / 1000;
    let (d, h, m, s) = (
        secs / 86_400,
        (secs % 86_400) / 3600,
        (secs % 3600) / 60,
        secs % 60,
    );
    if d > 0 {
        format!("{d}d{h}h{m}m")
    } else if h > 0 {
        format!("{h}h{m}m")
    } else if m > 0 {
        format!("{m}m{s}s")
    } else {
        format!("{s}s")
    }
}
