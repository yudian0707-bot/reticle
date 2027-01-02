//! Space 落盘状态、轻量对话框通道与全机 Space 概览（从 space/mod.rs 拆出）。

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Duration;

use crate::cdp::CdpClient;
use crate::error::{AbError, Result};
use crate::paths;

/// 落盘的 Space 进程信息（`spaces\<name>.json`）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SpaceState {
    /// Space 名
    pub name: String,
    /// 内核进程 pid
    pub pid: u32,
    /// 调试端口
    pub port: u16,
    /// browser 级 WebSocket 地址（含实例 uuid，用于身份校验，防止把别人的端口当成自己的）
    #[serde(default)]
    pub ws_url: String,
    /// 当前受控 tab 的 target id（保证跨 CLI 进程操作同一个 tab）
    #[serde(default)]
    pub target_id: Option<String>,
    /// 内核可执行文件路径
    #[serde(default)]
    pub kernel_path: String,
    /// 内核类型：chrome / edge / obscura
    #[serde(default)]
    pub kernel_kind: String,
    /// 内核版本号
    #[serde(default)]
    pub kernel_version: String,
    /// 该 Space 的 user-data-dir
    #[serde(default)]
    pub user_data_dir: String,
    /// 上次注册到该 tab 的 `Page.addScriptToEvaluateOnNewDocument` identifier
    #[serde(default)]
    pub snapshot_script_id: Option<String>,
    /// 下一个新文档的 ref 号起点（每次在新文档里注入引擎就 +1000）
    #[serde(default)]
    pub next_ref_seed: Option<u64>,
    /// 最近一次快照所属的文档身份（`Snapshot::doc_id`）
    #[serde(default)]
    pub snapshot_doc_id: Option<String>,
    /// 子 frame 里的 ref → frameId（S7：动作按它把点击/输入投递到对应 frame）
    #[serde(default)]
    pub frame_refs: BTreeMap<u32, String>,
    /// 首次创建时间（毫秒）
    #[serde(default)]
    pub created_at_ms: u64,
    /// 最近一次使用时间（毫秒）
    #[serde(default)]
    pub last_used_at_ms: u64,
    /// Space 模式：`owned` 或 `attached`
    #[serde(default = "default_mode")]
    pub mode: String,
    /// attached 模式下是否用 `--pin-tab` 钉住了 `target_id`
    #[serde(default)]
    pub pinned: bool,
    /// attached 模式的连接来源
    #[serde(default)]
    pub attach_source: String,
    /// attached 模式的 auth token 缓存 key
    #[serde(default)]
    pub attach_auth_key: Option<String>,
    /// attached 模式下所属的逻辑 Tab Group 名（`--tab-group`；0.11.0 Wave 3）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tab_group: Option<String>,
    /// attached 模式下逻辑 Tab Group 颜色（grey/blue/red/yellow/green/pink/purple/cyan/orange）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tab_group_color: Option<String>,
}

fn default_mode() -> String {
    SpaceState::MODE_OWNED.to_string()
}

impl SpaceState {
    /// 托管内核模式（reticle 自己拉起、可以杀）
    pub const MODE_OWNED: &'static str = "owned";
    /// 接管模式（用户已有的浏览器，只能断开、不能关）
    pub const MODE_ATTACHED: &'static str = "attached";

    /// 是否是接管的浏览器（`space reap` / `space close` 的分叉都看它）。
    pub fn is_attached(&self) -> bool {
        self.mode == Self::MODE_ATTACHED
    }

    /// 状态文件路径。
    pub fn path_for(name: &str) -> PathBuf {
        paths::space_state_path(name)
    }

    /// 读取状态；不存在或损坏都返回 `None`（损坏视为无状态，走重启）。
    pub fn load(name: &str) -> Option<Self> {
        let path = Self::path_for(name);
        let text = std::fs::read_to_string(&path).ok()?;
        match serde_json::from_str::<SpaceState>(&text) {
            Ok(state) => Some(state),
            Err(e) => {
                tracing::warn!(path = %path.display(), "Space 状态文件损坏，忽略: {e}");
                None
            }
        }
    }

    /// 写回状态文件（先写临时文件再改名，避免半截文件）。
    pub fn save(&self) -> Result<()> {
        paths::ensure_dir(&paths::spaces_dir())?;
        let path = Self::path_for(&self.name);
        static TMP_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let seq = TMP_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let tmp = path.with_extension(format!(
            "json.{}.{}.{}.tmp",
            std::process::id(),
            crate::paths::now_ms(),
            seq
        ));
        let text = serde_json::to_string_pretty(self)?;
        if let Err(e) = std::fs::write(&tmp, text) {
            let _ = std::fs::remove_file(&tmp);
            return Err(e.into());
        }
        if let Err(e) = std::fs::rename(&tmp, &path) {
            std::thread::sleep(std::time::Duration::from_millis(15));
            match std::fs::rename(&tmp, &path) {
                Ok(()) => {}
                Err(_) => {
                    let _ = std::fs::remove_file(&tmp);
                    return Err(e.into());
                }
            }
        }
        tracing::debug!(path = %path.display(), "Space 状态已落盘");
        Ok(())
    }

    /// 列出所有已落盘的 Space。
    pub fn list_all() -> Vec<Self> {
        let dir = paths::spaces_dir();
        let mut out = Vec::new();
        let entries = match std::fs::read_dir(&dir) {
            Ok(e) => e,
            Err(_) => return out,
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            if let Ok(text) = std::fs::read_to_string(&path) {
                if let Ok(state) = serde_json::from_str::<SpaceState>(&text) {
                    out.push(state);
                }
            }
        }
        out.sort_by(|a, b| a.name.cmp(&b.name));
        out
    }

    /// 其它 Space 已占用的端口。
    pub fn taken_ports_except(name: &str) -> Vec<u16> {
        let target = paths::sanitize(name);
        Self::list_all()
            .into_iter()
            .filter(|s| paths::sanitize(&s.name) != target)
            .map(|s| s.port)
            .collect()
    }
}

/// 轻量通道里 `Page.enable` 的上限：正常几十毫秒就回，卡住只可能是渲染进程被阻塞。
const DIALOG_ENABLE_TIMEOUT: Duration = Duration::from_millis(1200);

/// 处理 JS 对话框专用的轻量连接：只做「连 browser ws + attach page target」。
pub struct DialogChannel {
    client: CdpClient,
    session_id: String,
}

impl DialogChannel {
    /// 连到某个 Space 的内核并 attach 到它的受控 tab（不做任何 `*.enable`）。
    pub async fn connect(space: &str) -> Result<Self> {
        let state = SpaceState::load(space).ok_or_else(|| {
            AbError::kernel(format!(
                "Space `{space}` 不存在（没有状态文件）：先执行一次 open 把内核拉起来"
            ))
        })?;
        if state.ws_url.is_empty() {
            return Err(AbError::kernel(format!(
                "Space `{space}` 没有记录调试地址（ws_url）：先执行一次 open"
            )));
        }
        let client = if state.is_attached() {
            let key = state
                .attach_auth_key
                .clone()
                .unwrap_or_else(|| crate::attach::token_key(None, &state.ws_url));
            let token = crate::attach::load_token(&key);
            let (client, issued) = CdpClient::connect_with_token(
                &state.ws_url,
                crate::cdp::transport::CONNECT_TIMEOUT,
                token.as_deref(),
            )
            .await
            .map_err(|e| e.into_ab_error(&state.ws_url))?;
            if let Some(tok) = issued {
                crate::attach::save_token(&key, &tok);
            }
            client
        } else {
            CdpClient::connect(&state.ws_url).await?
        };
        let mut candidates: Vec<String> = Vec::new();
        if let Some(id) = state.target_id.clone() {
            if !id.is_empty() {
                candidates.push(id);
            }
        }
        for target in client.list_targets().await? {
            if target.kind == "page" && !candidates.contains(&target.target_id) {
                candidates.push(target.target_id);
            }
        }
        let mut last_err: Option<AbError> = None;
        for target_id in candidates {
            match client
                .browser_call(
                    "Target.attachToTarget",
                    serde_json::json!({ "targetId": target_id, "flatten": true }),
                )
                .await
            {
                Ok(attached) => match attached
                    .get("sessionId")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_string)
                {
                    Some(session_id) => return Ok(Self { client, session_id }),
                    None => {
                        last_err = Some(AbError::cdp(format!(
                            "attach target {target_id} 后没有拿到 sessionId"
                        )))
                    }
                },
                Err(e) => last_err = Some(e),
            }
        }
        Err(last_err
            .unwrap_or_else(|| AbError::kernel(format!("Space `{space}` 没有可 attach 的标签页"))))
    }

    /// 发 `Page.handleJavaScriptDialog`。
    pub async fn handle_dialog(&self, accept: bool) -> Result<()> {
        let verb = if accept { "接受" } else { "取消" };
        let enabled = tokio::time::timeout(
            DIALOG_ENABLE_TIMEOUT,
            self.client
                .session_call(&self.session_id, "Page.enable", serde_json::Value::Null),
        )
        .await;
        match enabled {
            Ok(Ok(_)) => {}
            Ok(Err(e)) => return Err(e),
            Err(_) => {
                return Err(AbError::Other(format!(
                    "无法{verb}：渲染进程正被 JS 阻塞（多半有对话框开着），而处理弹框的会话必须在弹框\
                     出现之前就 enable 过 Page —— 直连模式下每条命令都是新会话，接不住。\
                     起 `reticle serve` 常驻（它的缓存会话一直连着），再用 dialog accept/dismiss 就能处理"
                )))
            }
        }
        match self
            .client
            .session_call(
                &self.session_id,
                "Page.handleJavaScriptDialog",
                serde_json::json!({ "accept": accept }),
            )
            .await
        {
            Ok(_) => Ok(()),
            Err(e) => {
                let text = e.to_string().to_lowercase();
                if text.contains("no dialog") || text.contains("not showing") {
                    Err(AbError::Other(format!(
                        "当前没有打开的 JS 对话框，无法{verb}（对话框得由页面自己触发：alert / confirm / \
                         prompt；内核在调试会话全部断开时也会自动撤销它）"
                    )))
                } else {
                    Err(e)
                }
            }
        }
    }
}

/// 全机 Space 概览（`space list --json` 与 MCP `spaces` 工具共用同一份实现）。
pub async fn spaces_overview() -> serde_json::Value {
    use serde_json::json;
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
                let client =
                    crate::attach::probe_client(&state, std::time::Duration::from_secs(3)).await?;
                client.page_count().await.ok()
            };
            tokio::time::timeout(std::time::Duration::from_secs(5), probe)
                .await
                .ok()
                .flatten()
        } else {
            None
        };
        let uptime_ms = now.saturating_sub(state.created_at_ms);
        let idle = crate::reaper::idle_ms(&state, now);
        rows.push(json!({
            "name": state.name,
            "mode": state.mode,
            "attached": state.is_attached(),
            "pinned": state.pinned,
            "tab_group": state.tab_group,
            "tab_group_color": state.tab_group_color,
            "pid": state.pid,
            "port": state.port,
            "alive": alive,
            "tabs": tabs,
            "uptime_ms": uptime_ms,
            "uptime": human_uptime(uptime_ms),
            "idle_ms": idle,
            "idle": human_uptime(idle),
            "kernel": state.kernel_kind.clone(),
            "engine": state.kernel_kind,
            "version": state.kernel_version,
            "profile": state.user_data_dir,
        }));
    }
    json!({"ok": true, "count": rows.len(), "spaces": rows})
}

/// 与 CLI `space list` 同口径（`2d3h4m` / `3h4m` / `4m5s` / `5s`）。
pub fn human_uptime(ms: u64) -> String {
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
