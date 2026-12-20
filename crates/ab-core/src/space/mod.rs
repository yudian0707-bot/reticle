//! Space 层：一个 Space = 一个独立浏览器进程 + 独立 user-data-dir + 独立端口。
//!
//! 关键约束（`docs/spec-s0-s1.md`）：内核进程必须独立于 CLI 进程存活。
//! 因此每次 CLI 调用的流程是：
//! 读 `%LOCALAPPDATA%\agent-browser\spaces\<name>.json` → 判断内核是否还活着
//! → 活着就复用 / 死了就自动重启 → 连接 CDP → 干活 → 状态写回 → CLI 退出（浏览器继续跑）。

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Duration;

use crate::cdp::CdpClient;
use crate::error::{AbError, Result};
use crate::kernel::{self, ExistingKernel, LaunchOptions, RunningKernel};
use crate::lock::SpaceLock;
use crate::paths;

/// 一次 `Session::open` 的墙钟上限：冷启动（探测内核 + 起浏览器 + 等 devtools + attach）
/// 实测 1-3 s，20 s 足够覆盖慢机器与首次冷启动，再久基本就是卡住了。
const OPEN_TIMEOUT: Duration = Duration::from_secs(20);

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
    /// 内核类型：chrome / edge
    #[serde(default)]
    pub kernel_kind: String,
    /// 内核版本号
    #[serde(default)]
    pub kernel_version: String,
    /// 该 Space 的 user-data-dir
    #[serde(default)]
    pub user_data_dir: String,
    /// 上次注册到该 tab 的 `Page.addScriptToEvaluateOnNewDocument` identifier
    /// （下一轮注册前先移除，避免同一 target 上越积越多）
    #[serde(default)]
    pub snapshot_script_id: Option<String>,
    /// 下一个新文档的 ref 号起点（每次在新文档里注入引擎就 +1000）。
    /// ref 号跨文档不复用，旧 ref 在新文档里只会「没分配过」，不会撞上别的元素。
    #[serde(default)]
    pub next_ref_seed: Option<u64>,
    /// 最近一次快照所属的文档身份（`Snapshot::doc_id`）。
    /// 动作前拿它校验 ref 是不是当前文档发出的 —— 跨文档的旧 ref 必须判 stale，
    /// 否则「快照 → 页面跳转 → 用旧 ref 点」会点到新页面上恰好同号的那个元素。
    #[serde(default)]
    pub snapshot_doc_id: Option<String>,
    /// 子 frame 里的 ref → frameId（S7：动作按它把点击/输入投递到对应 frame）。
    /// 跟着快照走，换文档时被新快照整体替换。
    #[serde(default)]
    pub frame_refs: BTreeMap<u32, String>,
    /// 首次创建时间（毫秒）
    #[serde(default)]
    pub created_at_ms: u64,
    /// 最近一次使用时间（毫秒）
    #[serde(default)]
    pub last_used_at_ms: u64,
}

impl SpaceState {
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
        let tmp = path.with_extension("json.tmp");
        let text = serde_json::to_string_pretty(self)?;
        std::fs::write(&tmp, text)?;
        std::fs::rename(&tmp, &path)?;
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

/// 一次已就绪的 Space 会话：落盘状态 + 已 attach 的 CDP 客户端。
pub struct Session {
    /// 落盘状态（操作完后调用方可以更新并 `save`）
    pub state: SpaceState,
    /// 已 attach 到 page target 的 CDP 客户端
    pub client: CdpClient,
    /// 本次使用的内核信息
    pub kernel: RunningKernel,
}

/// 处理 JS 对话框专用的**轻量**连接：只做「连 browser ws + attach page target」。
///
/// 为什么不能复用 [`Session::open`]：对话框（`alert` / `confirm` / `prompt`）开着时
/// 渲染进程被 JS 阻塞，`Page.enable` / `Runtime.enable` / `DOM.enable` 与任何
/// `Runtime.evaluate` 都会一直等不到回应（实测：`Page.enable` 直接超时，
/// `Session::open` 卡满 20 s 超时），而 `Target.attachToTarget` 与
/// `Page.handleJavaScriptDialog` 由浏览器进程处理，照样可用。所以这条路**只走这两步**，
/// 别往里加需要渲染器的命令（否则又变成「有对话框就卡死」）。
///
/// 另一个实测结论写在这里，免得以后有人问：内核在**最后一个调试会话断开**时会自动
/// 取消对话框。直连模式下「一次 CLI 触发弹框 → 下一次 CLI 再 accept」多半看到
/// 「没有对话框」（进程退出时就把框带走了）；想真正接住，得让某个会话一直连着
/// （常驻 `serve`，或者页面自己弹框时处理）。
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
        let client = CdpClient::connect(&state.ws_url).await?;
        // 先试记录的受控 tab；它可能已经被关掉了，那就退回第一个 page target。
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
    ///
    /// 三步都必须按顺序做，缺一不可（实测出来的约束，别简化）：
    /// 1. `Page.enable` —— 浏览器只把弹框交给「已经 enable 过 Page 的会话」，
    ///    没 enable 过的会话一律回 `No dialog is showing`（矩阵实验 other 模式）；
    /// 2. 所以 enable 这一步**只能在弹框出现之前**完成：弹框开着时它自己会卡住
    ///    （渲染进程被 JS 阻塞）→ 这里给 1.2 s 上限，超时就直接报「渲染进程被阻塞」；
    /// 3. 之后才开始 handle。
    ///
    /// 换句话说：直连模式下一条命令 = 一个新会话，接不住「上一条命令弹出、现在还开着」
    /// 的框；能接住的是常驻 `serve` 的缓存会话（它一直连着，早就 enable 过 Page）。
    pub async fn handle_dialog(&self, accept: bool) -> Result<()> {
        let verb = if accept { "接受" } else { "取消" };
        // 第 1 步：enable（有弹框时会卡住，给它一个短上限）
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
                     起 `agent-browser serve` 常驻（它的缓存会话一直连着），再用 dialog accept/dismiss 就能处理"
                )))
            }
        }
        // 第 3 步：handle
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

/// 轻量通道里 `Page.enable` 的上限：正常几十毫秒就回，卡住只可能是渲染进程被阻塞。
const DIALOG_ENABLE_TIMEOUT: Duration = Duration::from_millis(1200);

impl Session {
    /// 打开（或自动拉起）一个 Space，并 attach 到它的受控 tab。
    ///
    /// 整个流程受两道保护：
    /// 1. [`SpaceLock`]：同一 Space 串行化，锁能识别过期持有者（不会因为上次被
    ///    `taskkill /F` 就永远等下去）；
    /// 2. [`OPEN_TIMEOUT`]：这次 open 的墙钟上限，超时给出明确错误而不是吊住。
    pub async fn open(name: &str, opts: &LaunchOptions) -> Result<Self> {
        paths::ensure_runtime_dirs()
            .map_err(|e| AbError::kernel(format!("创建运行目录失败: {e}")))?;

        let name = name.trim();
        if name.is_empty() {
            return Err(AbError::BadArg("Space 名不能为空".to_string()));
        }

        crate::watchdog::stage("等待 Space 锁");
        let _lock = SpaceLock::acquire(name)?;

        // 机器级串行锁：并发冷启动时「选端口 + spawn + 等 DevTools」必须串行。
        // 否则两个进程会同时查到同一个空闲端口、各起一个内核；后起的那个被端口
        // 占用 / 单实例转发挡在 `wait_devtools`，表现成 `space new` 卡满超时并
        // 留下一个没有状态文件的孤儿内核（S3 并发压测实测到过）。
        crate::watchdog::stage("等待内核拉起锁");
        let _launch = SpaceLock::acquire_at(paths::spaces_dir().join(".launch.lock"), "内核拉起")?;

        match tokio::time::timeout(OPEN_TIMEOUT, Self::open_locked(name, opts)).await {
            Ok(result) => result,
            Err(_) => Err(AbError::kernel(format!(
                "打开 Space `{name}` 超时（{}s 内未完成，卡在阶段「{}」）",
                OPEN_TIMEOUT.as_secs(),
                crate::watchdog::current_stage()
            ))),
        }
    }

    /// 已持锁后的实际打开流程。
    async fn open_locked(name: &str, opts: &LaunchOptions) -> Result<Self> {
        let previous = SpaceState::load(name);
        let existing = previous.as_ref().map(|s| ExistingKernel {
            pid: s.pid,
            port: s.port,
            ws_url: s.ws_url.clone(),
        });
        let taken = SpaceState::taken_ports_except(name);
        let user_data_dir = paths::profile_dir_for(name);

        let mut kernel =
            kernel::ensure_kernel(existing.as_ref(), &user_data_dir, &taken, opts).await?;

        let prefer = previous.as_ref().and_then(|s| s.target_id.clone());
        crate::watchdog::stage("连接 CDP 并 attach page target");
        let client = CdpClient::connect_page(&kernel.ws_url, prefer.as_deref()).await?;

        // 落盘的 pid 必须指向**真正的主进程**，否则「杀内核」杀不到东西：
        // 发夹式证据见 `kernel/mod.rs` 与 `CdpClient::browser_process_id`。
        // 拿不到就沿用 spawn/落盘的 pid（不影响主流程）。
        match client.browser_process_id().await {
            Ok(real) if real != kernel.pid => {
                tracing::info!(
                    spawned = kernel.pid,
                    real,
                    "spawn 的进程已退出（启动器 stub），按 CDP 上报的主进程 pid 落盘"
                );
                kernel.pid = real;
            }
            Ok(_) => {}
            Err(e) => tracing::debug!(error = %e, "取内核主进程 pid 失败，沿用记录值"),
        }

        let now = paths::now_ms();
        let state = SpaceState {
            name: name.to_string(),
            pid: kernel.pid,
            port: kernel.port,
            ws_url: kernel.ws_url.clone(),
            target_id: Some(client.target_id().to_string()),
            kernel_path: kernel.path.display().to_string(),
            kernel_kind: kernel.kind.as_str().to_string(),
            kernel_version: kernel.version.clone(),
            user_data_dir: user_data_dir.display().to_string(),
            snapshot_script_id: previous.as_ref().and_then(|s| s.snapshot_script_id.clone()),
            next_ref_seed: previous.as_ref().and_then(|s| s.next_ref_seed),
            snapshot_doc_id: previous.as_ref().and_then(|s| s.snapshot_doc_id.clone()),
            frame_refs: previous
                .as_ref()
                .map(|s| s.frame_refs.clone())
                .unwrap_or_default(),
            created_at_ms: previous.map(|s| s.created_at_ms).unwrap_or(now),
            last_used_at_ms: now,
        };
        state.save()?;

        Ok(Self {
            state,
            client,
            kernel,
        })
    }

    /// 把最近使用时间刷新后落盘。
    pub fn touch(&mut self) -> Result<()> {
        self.state.last_used_at_ms = paths::now_ms();
        self.state.save()
    }

    /// 记下最近一次快照所属的文档身份（动作前用来判 stale）。
    pub fn remember_snapshot_doc(&mut self, doc_id: &str) {
        if self.state.snapshot_doc_id.as_deref() != Some(doc_id) {
            self.state.snapshot_doc_id = Some(doc_id.to_string());
        }
    }

    /// 记下子 frame 的 ref → frameId 映射（换文档时整体替换）。
    pub fn remember_frame_refs(&mut self, refs: &BTreeMap<u32, String>) {
        self.state.frame_refs = refs.clone();
    }

    /// 确保 snapshot 引擎（注入脚本）已常驻本 tab，并刷新当前文档里的实例。
    ///
    /// 幂等：已注入过的文档里脚本会在第一行就返回。每次命令都会调一次，
    /// 因为「CLI 进程 → 新 CDP 会话」意味着上一次的注册往往已随会话销毁。
    pub async fn ensure_snapshot(&mut self) -> Result<()> {
        // 当前文档里已经有引擎就直接用（省掉一次重注入，也保住已有 ref 号）。
        let installed = self
            .client
            .evaluate("!!(window.__ab && window.__ab.v>=2)")
            .await?
            .as_bool()
            .unwrap_or(false);
        if installed {
            return Ok(());
        }
        // 新文档 = 新的 ref 号段：起点每次 +1000。这样旧 ref 在新文档里
        // 只可能是「没分配过」，绝不会恰好撞上新文档的某个元素。
        let seed = self.state.next_ref_seed.unwrap_or(0) + 1000;
        let id =
            crate::snapshot::ensure(&self.client, self.state.snapshot_script_id.as_deref(), seed)
                .await?;
        self.state.next_ref_seed = Some(seed);
        self.state.snapshot_script_id = id;
        self.state.last_used_at_ms = paths::now_ms();
        self.state.save()?;
        Ok(())
    }
}
