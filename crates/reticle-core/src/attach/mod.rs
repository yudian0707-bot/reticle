//! attach：接管用户已经在运行的浏览器（Chrome / Edge）。
//!
//! 三条硬约束（`docs/ROADMAP.md` 0.5.0 §2）：
//! 1. **绝不杀用户的浏览器**：attached Space 只记 pid，`space reap` 输出 `skip_attached`，
//!    `space close` 只断开不关浏览器；
//! 2. **钉住的标签页有明确语义**：`--pin-tab` 后标签页被关 → `tab_gone`；被别的 Space 钉住或卡死 → `tab_locked`；
//! 3. **Chrome 144+ 的授权确认框（≤20 s）**：缓存 `X-DevTools-Auth-Token`，超时 `consent_timeout`，403 `consent_denied`。

mod discover;
mod lease;
#[cfg(test)]
mod tests;

pub use lease::{
    acquire_tab_lock, check_tab_lock, clear_token, load_token, release_tab_lock, release_tab_locks,
    save_token, token_key,
};

use std::path::PathBuf;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::cdp::protocol::TargetInfo;
use crate::cdp::transport::WsConnectError;
use crate::cdp::CdpClient;
use crate::error::{AbError, Result};
use crate::kernel::detect::KernelKind;
use crate::lock::SpaceLock;
use crate::paths;
use crate::proc::pid_alive;
use crate::space::SpaceState;

use discover::{
    kernel_from_info, kind_from_product, pick_default, resolve_target, select_pinned,
    ResolvedTarget,
};

/// Chrome 144+ 授权确认框的等待上限：Chrome 侧约 20 s 自动收回，多留 5 s 余量。
pub const CONSENT_TIMEOUT: Duration = Duration::from_secs(25);
/// 显式 `connect <port|url|ws>` 的握手超时。
pub const EXPLICIT_TIMEOUT: Duration = Duration::from_secs(10);
/// attach 之后 `Page/Runtime/DOM.enable` 的上限。
pub const ATTACH_ENABLE_TIMEOUT: Duration = Duration::from_secs(3);

/// `connect` 的目标。
#[derive(Debug, Clone)]
pub enum AttachSpec {
    /// `connect <port|host:port|http://…|ws://…>`
    Explicit(String),
    /// `connect --auto-connect [--user-data-dir DIR]`
    Auto { user_data_dir: Option<PathBuf> },
}

/// 合法的 Chrome Tab Group 颜色名（对齐 Chrome `tabGroups.ColorEnum`）。
pub const TAB_GROUP_COLORS: [&str; 9] = [
    "grey", "blue", "red", "yellow", "green", "pink", "purple", "cyan", "orange",
];

/// 校验并归一化 `--tab-group` 与 `--tab-group-color`。
pub fn validate_tab_group(
    group: Option<&str>,
    color: Option<&str>,
) -> Result<(Option<String>, Option<String>)> {
    match group {
        None => {
            if color.is_some() {
                return Err(AbError::BadArg(
                    "--tab-group-color 必须配合 --tab-group 使用".to_string(),
                ));
            }
            Ok((None, None))
        }
        Some(raw) => {
            let name = raw.trim();
            if name.is_empty() || name.chars().count() > 48 {
                return Err(AbError::BadArg(
                    "--tab-group 名称不能为空且不超过 48 字符".to_string(),
                ));
            }
            let norm_color = match color.map(|c| c.trim().to_ascii_lowercase()) {
                None => "blue".to_string(),
                Some(c) if TAB_GROUP_COLORS.contains(&c.as_str()) => c,
                Some(other) => {
                    return Err(AbError::BadArg(format!(
                        "--tab-group-color 必须是 {} 之一，收到: {other}",
                        TAB_GROUP_COLORS.join("|")
                    )))
                }
            };
            Ok((Some(name.to_string()), Some(norm_color)))
        }
    }
}

/// `connect` 的选项。
#[derive(Debug, Clone, Default)]
pub struct AttachOptions {
    /// `--pin-tab`：None = 不钉；Some("") = 钉默认标签页；Some(sel) = 1-based / targetId / URL / 标题
    pub pin_tab: Option<String>,
    /// 授权确认框等待上限
    pub consent_timeout: Option<Duration>,
    /// `--tab-group`：逻辑 Tab Group 隔离名（多 Agent 共享浏览器时自动钉住独立标签并记录组标识）
    pub tab_group: Option<String>,
    /// `--tab-group-color`：组颜色（默认 blue）
    pub tab_group_color: Option<String>,
}

impl AttachOptions {
    /// 本次连接实际使用的握手超时。
    pub fn effective_timeout(&self, auto: bool) -> Duration {
        if let Some(d) = self.consent_timeout {
            return d;
        }
        if auto {
            if let Some(secs) = std::env::var("RETICLE_CONSENT_TIMEOUT_SECS")
                .ok()
                .and_then(|v| v.trim().parse::<u64>().ok())
                .filter(|v| *v > 0)
            {
                return Duration::from_secs(secs);
            }
            return CONSENT_TIMEOUT;
        }
        EXPLICIT_TIMEOUT
    }
}

/// `connect` 的结果（CLI 渲染 JSON / 人类可读文本用）。
#[derive(Debug, Clone)]
pub struct AttachReport {
    pub space: String,
    pub pid: u32,
    pub port: u16,
    pub ws_url: String,
    pub kernel_kind: String,
    pub kernel_version: String,
    pub target_id: String,
    pub target_url: String,
    pub target_title: String,
    pub pinned: bool,
    pub tab_group: Option<String>,
    pub tab_group_color: Option<String>,
    pub tabs: usize,
    pub mode: String,
    pub source: String,
    pub auto: bool,
    pub used_token: bool,
    pub token_issued: bool,
    pub consent_reusable: bool,
    pub elapsed_ms: u128,
}

impl AttachReport {
    /// `--json` 结构。
    pub fn to_json(&self) -> Value {
        json!({
            "ok": true,
            "space": self.space,
            "mode": self.mode,
            "attached": true,
            "pid": self.pid,
            "port": self.port,
            "ws_url": self.ws_url,
            "kernel": self.kernel_kind,
            "version": self.kernel_version,
            "target_id": self.target_id,
            "url": self.target_url,
            "title": self.target_title,
            "pinned": self.pinned,
            "tab_group": self.tab_group,
            "tab_group_color": self.tab_group_color,
            "group_mode": self.tab_group.as_ref().map(|_| "lease-isolated"),
            "tabs": self.tabs,
            "source": self.source,
            "auto": self.auto,
            "used_token": self.used_token,
            "token_issued": self.token_issued,
            "consent_reusable": self.consent_reusable,
            "notice": self.notice(),
            "elapsed_ms": self.elapsed_ms,
        })
    }

    /// 需要提醒用户的话（没有就是空）。
    pub fn notice(&self) -> Option<String> {
        if self.auto && !self.consent_reusable {
            Some(
                "这次 Chrome 的「允许远程调试」确认框只对当前连接有效（没有发 X-DevTools-Auth-Token）：\
                 下一条 CLI 命令重连时会再弹一次「要允许远程调试吗？」。想只确认一次：起 `reticle serve` 常驻（复用同一条 CDP 连接），\
                 或改用带 --remote-debugging-port 的独立 profile 浏览器（不弹框）。"
                    .to_string(),
            )
        } else {
            None
        }
    }

    /// 人类可读文本。
    pub fn to_human(&self) -> String {
        let mut text = format!(
            "Space `{}` 已接管 {} {}（pid={} port={} 标签页={} target={} {}）{}",
            self.space,
            self.kernel_kind,
            self.kernel_version,
            self.pid,
            self.port,
            self.tabs,
            self.target_id,
            if self.target_title.is_empty() {
                self.target_url.as_str()
            } else {
                self.target_title.as_str()
            },
            if self.pinned {
                " · 已钉住（--pin-tab）"
            } else {
                ""
            }
        );
        if let Some(group) = &self.tab_group {
            let color = self.tab_group_color.as_deref().unwrap_or("blue");
            text.push_str(&format!(" · Tab Group `{group}` ({color}, lease-isolated)"));
        }
        if let Some(notice) = self.notice() {
            text.push_str("\n⚠️ ");
            text.push_str(&notice);
        }
        text
    }
}

/// 只读探活（doctor / spaces / space list）：attached Space 连的时候带上缓存的 auth token。
pub async fn probe_client(state: &SpaceState, timeout: Duration) -> Option<CdpClient> {
    if state.ws_url.is_empty() {
        return None;
    }
    let key = state
        .attach_auth_key
        .clone()
        .unwrap_or_else(|| token_key(None, &state.ws_url));
    let token = load_token(&key);
    let (client, issued) = CdpClient::connect_with_token(&state.ws_url, timeout, token.as_deref())
        .await
        .ok()?;
    if let Some(tok) = issued {
        save_token(&key, &tok);
    }
    Some(client)
}

/// 把 `Space` 标记为 attached（接管已有浏览器）并落盘。
pub async fn attach_space(
    name: &str,
    spec: &AttachSpec,
    opts: &AttachOptions,
) -> Result<AttachReport> {
    paths::ensure_runtime_dirs().map_err(|e| AbError::kernel(format!("创建运行目录失败: {e}")))?;
    let name = name.trim();
    if paths::sanitize(name) != name || name.is_empty() {
        return Err(AbError::BadArg(format!(
            "Space 名只能包含 [A-Za-z0-9_-]，收到: {name}"
        )));
    }
    let (tab_group, tab_group_color) =
        validate_tab_group(opts.tab_group.as_deref(), opts.tab_group_color.as_deref())?;
    let started = Instant::now();
    let _lock = SpaceLock::acquire_async(name).await?;
    let previous = SpaceState::load(name);
    if let Some(prev) = &previous {
        if !prev.is_attached() && prev.pid != 0 && pid_alive(prev.pid) {
            return Err(AbError::BadArg(format!(
                "Space `{name}` 是 reticle 自己托管的内核（mode=owned，pid={}）：接管已有浏览器请换一个 Space 名\
                 （例如 --space attach），或先 `reticle space close {name}` 再 connect",
                prev.pid
            )));
        }
    }

    crate::watchdog::stage("解析 connect 目标");
    let target = resolve_target(spec).await?;
    let auto = target.auto;
    let timeout = opts.effective_timeout(auto);
    let auth_key = token_key(target.user_data_dir.as_deref(), &target.ws_url);
    let stored_token = load_token(&auth_key);
    let mut used_token = stored_token.is_some();

    if auto && stored_token.is_none() {
        eprintln!(
            "⏳ 正在连接 {}… 如果浏览器弹出「允许远程调试」确认框，请在浏览器里点「允许」（最多等 {}s）",
            target.source,
            timeout.as_secs()
        );
    }

    crate::watchdog::stage("连接 CDP WebSocket");
    let first =
        CdpClient::connect_with_token(&target.ws_url, timeout, stored_token.as_deref()).await;
    let (mut client, issued_token) = match first {
        Ok(v) => v,
        Err(WsConnectError::Forbidden(_)) if used_token => {
            tracing::info!(key = %auth_key, "缓存的 auth token 被 403 拒绝，清掉后重试一次");
            clear_token(&auth_key);
            used_token = false;
            if auto {
                eprintln!(
                    "⏳ 缓存的授权已失效，浏览器会重新弹「允许远程调试」确认框，请点「允许」（最多等 {}s）",
                    timeout.as_secs()
                );
            }
            match CdpClient::connect_with_token(&target.ws_url, timeout, None).await {
                Ok(v) => v,
                Err(e) => {
                    return Err(map_connect_error(
                        e,
                        &target,
                        opts.consent_timeout.is_some(),
                    ))
                }
            }
        }
        Err(e) => {
            return Err(map_connect_error(
                e,
                &target,
                opts.consent_timeout.is_some(),
            ))
        }
    };
    let token_issued = issued_token.is_some();
    if let Some(token) = &issued_token {
        save_token(&auth_key, token);
        used_token = true;
    }

    let (mut kernel_kind, mut kernel_version) = kernel_from_info(target.info.as_ref());
    if let Ok(v) = client.browser_call("Browser.getVersion", Value::Null).await {
        let product = v.get("product").and_then(Value::as_str).unwrap_or("");
        if !product.is_empty() {
            kernel_kind = kind_from_product(product);
            if let Some((_, ver)) = product.rsplit_once('/') {
                if !ver.is_empty() {
                    kernel_version = ver.to_string();
                }
            }
        }
    }
    let pid = client.browser_process_id().await.unwrap_or(0);

    crate::watchdog::stage("挑选要接管的标签页");
    let targets = client.list_targets().await?;
    let pages: Vec<TargetInfo> = targets.into_iter().filter(|t| t.kind == "page").collect();

    let previous_target = previous
        .as_ref()
        .filter(|s| s.is_attached())
        .and_then(|s| s.target_id.clone());
    let pinned_requested = opts.pin_tab.is_some() || tab_group.is_some();
    let mut created_tab_id: Option<String> = None;
    let chosen: TargetInfo = match &opts.pin_tab {
        Some(sel) => select_pinned(&pages, sel)?.clone(),
        None if tab_group.is_some() => {
            // `--tab-group` 未显式指定 `--pin-tab` 时新建一个独立 Agent 标签页并钉住，
            // 仅当同一 Space 已在同一 tab_group 且 pinned 状态下重连才复用旧 tab，绝不劫持用户的个人标签页。
            let reusable = previous.as_ref().and_then(|s| {
                if s.is_attached() && s.pinned && s.tab_group == tab_group {
                    s.target_id
                        .as_deref()
                        .and_then(|id| pages.iter().find(|t| t.target_id == id))
                        .cloned()
                } else {
                    None
                }
            });
            if let Some(existing) = reusable {
                existing
            } else {
                let id = client.create_target("about:blank").await?;
                created_tab_id = Some(id.clone());
                TargetInfo {
                    target_id: id,
                    kind: "page".to_string(),
                    url: "about:blank".to_string(),
                    title: String::new(),
                }
            }
        }
        None => match pick_default(&pages, previous_target.as_deref()) {
            Some(t) => t.clone(),
            None => {
                let id = client.create_target("about:blank").await?;
                created_tab_id = Some(id.clone());
                TargetInfo {
                    target_id: id,
                    kind: "page".to_string(),
                    url: "about:blank".to_string(),
                    title: String::new(),
                }
            }
        },
    };

    if pinned_requested {
        if let Some(prev_tid) = previous
            .as_ref()
            .filter(|s| s.is_attached() && s.pinned)
            .and_then(|s| s.target_id.clone())
        {
            if prev_tid != chosen.target_id {
                release_tab_lock(&prev_tid, name);
            }
        }
        if let Err(e) = acquire_tab_lock(&chosen.target_id, name) {
            if let Some(new_id) = created_tab_id.as_deref() {
                let _ = client
                    .browser_call(
                        "Target.closeTarget",
                        serde_json::json!({ "targetId": new_id }),
                    )
                    .await;
            }
            return Err(e);
        }
    } else if let Some(prev_tid) = previous
        .as_ref()
        .filter(|s| s.is_attached() && s.pinned)
        .and_then(|s| s.target_id.as_deref())
    {
        release_tab_lock(prev_tid, name);
    }

    crate::watchdog::stage("attach page target");
    let attach = client.attach_target(&chosen.target_id, false);
    let attach_res = tokio::time::timeout(ATTACH_ENABLE_TIMEOUT, attach).await;
    if !matches!(attach_res, Ok(Ok(()))) {
        if pinned_requested {
            release_tab_lock(&chosen.target_id, name);
        }
        if let Some(new_id) = created_tab_id.as_deref() {
            let _ = client
                .browser_call(
                    "Target.closeTarget",
                    serde_json::json!({ "targetId": new_id }),
                )
                .await;
        }
    }
    match attach_res {
        Ok(Ok(())) => {}
        Ok(Err(e)) => {
            let text = e.to_string();
            if text.contains("No target with given id")
                || text.contains("No such target")
                || text.contains("Session with given id not found")
            {
                return Err(AbError::TabGone(format!(
                    "标签页 `{}` 在 attach 时已经不存在（刚被关掉？）：重新执行 connect 选一个标签页",
                    chosen.target_id
                )));
            }
            return Err(e);
        }
        Err(_) => {
            return Err(AbError::TabLocked(format!(
                "标签页 `{}` 在 {}s 内没有响应（渲染进程被 JS 对话框或死循环卡住，或被其它调试器独占）：\
                 先处理页面上的对话框（reticle dialog accept/dismiss），或 `reticle connect <target>` 换一个标签页",
                chosen.target_id,
                ATTACH_ENABLE_TIMEOUT.as_secs()
            )));
        }
    }

    let now = paths::now_ms();
    let same_tab = previous
        .as_ref()
        .map(|s| s.is_attached() && s.target_id.as_deref() == Some(chosen.target_id.as_str()))
        .unwrap_or(false);
    let prev_ref = previous.as_ref().filter(|_| same_tab);
    let state = SpaceState {
        name: name.to_string(),
        pid,
        port: target.port,
        ws_url: target.ws_url.clone(),
        target_id: Some(chosen.target_id.clone()),
        kernel_path: String::new(),
        kernel_kind: kernel_kind.clone(),
        kernel_version: kernel_version.clone(),
        user_data_dir: target
            .user_data_dir
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_default(),
        snapshot_script_id: prev_ref.and_then(|s| s.snapshot_script_id.clone()),
        next_ref_seed: prev_ref.and_then(|s| s.next_ref_seed),
        snapshot_doc_id: prev_ref.and_then(|s| s.snapshot_doc_id.clone()),
        frame_refs: prev_ref.map(|s| s.frame_refs.clone()).unwrap_or_default(),
        created_at_ms: prev_ref.map(|s| s.created_at_ms).unwrap_or(now),
        last_used_at_ms: now,
        mode: SpaceState::MODE_ATTACHED.to_string(),
        pinned: pinned_requested,
        attach_source: target.source.clone(),
        attach_auth_key: Some(auth_key.clone()),
        tab_group: tab_group.clone(),
        tab_group_color: tab_group_color.clone(),
    };
    state.save()?;

    Ok(AttachReport {
        space: name.to_string(),
        pid,
        port: target.port,
        ws_url: target.ws_url.clone(),
        kernel_kind,
        kernel_version,
        target_id: chosen.target_id.clone(),
        target_url: chosen.url.clone(),
        target_title: chosen.title.clone(),
        pinned: pinned_requested,
        tab_group,
        tab_group_color,
        tabs: pages.len() + usize::from(created_tab_id.is_some()),
        mode: SpaceState::MODE_ATTACHED.to_string(),
        source: target.source.clone(),
        auto,
        used_token,
        token_issued,
        consent_reusable: used_token || token_issued,
        elapsed_ms: started.elapsed().as_millis(),
    })
}

fn map_connect_error(
    e: WsConnectError,
    target: &ResolvedTarget,
    explicit_consent_timeout: bool,
) -> AbError {
    match e {
        WsConnectError::Timeout { secs } => {
            if target.auto || explicit_consent_timeout {
                AbError::Consent(format!(
                    "等了 {secs}s，浏览器没有批准这次远程调试连接。Chrome 144+ 会在浏览器里弹「允许远程调试」确认框\
                     （约 20s 自动收回，不会叠弹窗）：先确认已在 chrome://inspect/#remote-debugging 启用远程调试，\
                     弹框出现时点「允许」后再重试（别连续重试——每次连接都是一次新的弹框）。\
                     也可以：① `reticle connect <port>` 连接自己带 --remote-debugging-port 启动的浏览器（不弹框）；\
                     ② connect 时加 `--on-timeout fallback`，超时自动降级为 reticle 托管的隔离内核"
                ))
            } else {
                AbError::Cdp(format!(
                    "连接 CDP WebSocket 超时（{secs}s 内未完成握手）: {}（如果这是 Chrome 144+ 在 \
                     chrome://inspect/#remote-debugging 开的端口，它正在等浏览器里的「允许远程调试」确认框：\
                     加 `--consent-timeout 25` 再试）",
                    target.ws_url
                ))
            }
        }
        WsConnectError::Forbidden(detail) => {
            if target.auto || explicit_consent_timeout {
                AbError::ConsentDenied(format!(
                    "浏览器拒绝了这次远程调试连接（HTTP 403 {detail}）：多半是在「允许远程调试」确认框里点了拒绝。\
                     重新执行 connect，并在弹框出现时点「允许」；或加 `--on-timeout fallback` 降级为托管内核"
                ))
            } else {
                WsConnectError::Forbidden(detail).into_ab_error(&target.ws_url)
            }
        }
        other => other.into_ab_error(&target.ws_url),
    }
}

/// 把记录里的 kernel_kind 字符串还原成枚举（`Session::open_attached` 用）。
pub fn kind_enum(name: &str) -> KernelKind {
    KernelKind::from_name(name)
}

/// 只断开接管：删状态文件 + 放掉该 Space 的标签页租约，**绝不碰浏览器进程**。
pub fn detach_space(name: &str) -> Result<Option<SpaceState>> {
    let state = SpaceState::load(name);
    release_tab_locks(name);
    let path = SpaceState::path_for(name);
    if path.exists() {
        std::fs::remove_file(&path)?;
    }
    Ok(state)
}
