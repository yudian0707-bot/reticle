//! Space 层：一个 Space = 一个独立浏览器进程 + 独立 user-data-dir + 独立端口。
//!
//! 关键约束（`docs/spec-s0-s1.md`）：内核进程必须独立于 CLI 进程存活。
//! 因此每次 CLI 调用的流程是：
//! 读 `%LOCALAPPDATA%\reticle\spaces\<name>.json` → 判断内核是否还活着
//! → 活着就复用 / 死了就自动重启 → 连接 CDP → 干活 → 状态写回 → CLI 退出（浏览器继续跑）。

mod pool;
pub use pool::{CachedSession, SessionPool};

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
    /// Space 模式：`owned`（reticle 自己拉起的受控内核，默认）或 `attached`（接管用户已有的浏览器，
    /// 由 `reticle connect` 写入）。attached Space 的 pid 只用于展示/存活判断，**绝不 taskkill**。
    #[serde(default = "default_mode")]
    pub mode: String,
    /// attached 模式下是否用 `--pin-tab` 钉住了 `target_id`：钉住后标签页被关报 `tab_gone`、
    /// 被别的 Space 钉住报 `tab_locked`，不会静默换成别的 tab。
    #[serde(default)]
    pub pinned: bool,
    /// attached 模式的连接来源（原始 connect 目标，或 `auto-connect:<profile>`）
    #[serde(default)]
    pub attach_source: String,
    /// attached 模式的 auth token 缓存 key（Chrome 144+ 的 `X-DevTools-Auth-Token` 按它存/取）
    #[serde(default)]
    pub attach_auth_key: Option<String>,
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
        // 唯一临时文件名：并发 save 不能共用 `*.json.tmp`（会互相覆盖或 rename 失败）。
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
            // Windows 上目标被别的句柄短暂占用时重试一次；仍失败就清掉临时文件。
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

/// 一次已就绪的 Space 会话：落盘状态 + 已 attach 的 CDP 客户端。
pub struct Session {
    /// 落盘状态（操作完后调用方可以更新并 `save`）
    pub state: SpaceState,
    /// 已 attach 到 page target 的 CDP 客户端
    pub client: CdpClient,
    /// 本次使用的内核信息
    pub kernel: RunningKernel,
    /// 最近一次 `state.save()` 的毫秒时间（`touch` 用它合并短时间内的多次写盘）
    last_saved_ms: u64,
    /// 有没有还没落盘的改动（`Drop` 时补一次，避免丢失 last_used / target_id）
    dirty: bool,
}

impl Drop for Session {
    fn drop(&mut self) {
        if self.dirty {
            let _ = self.state.save();
        }
    }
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
        // attached Space 可能带 Chrome 144+ 的 auth token：连的时候带上（不然会再弹确认框）。
        let (client, issued) = if state.is_attached() {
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
            (client, true)
        } else {
            (CdpClient::connect(&state.ws_url).await?, false)
        };
        let _ = issued;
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
                     起 `reticle serve` 常驻（它的缓存会话一直连着），再用 dialog accept/dismiss 就能处理"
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

        // 两道锁都改成异步获取，并和 open 本体共用同一个 OPEN_TIMEOUT 预算：
        // 同步锁（std::thread::sleep）堵 tokio worker，最坏 20s（Space 锁）+ 20s
        // （内核拉起锁）叠在超时之外，实测能把一次 open 拖到 40s。
        // attached Space 可能在等 Chrome 144+ 的「允许远程调试」确认框（CONSENT_TIMEOUT）：
        // 外层预算必须比它长，AbError::Consent 才可能到调用方手里。
        let attached = SpaceState::load(name)
            .map(|s| s.is_attached())
            .unwrap_or(false);
        let budget = if attached {
            crate::attach::CONSENT_TIMEOUT + Duration::from_secs(5)
        } else {
            OPEN_TIMEOUT
        };
        match tokio::time::timeout(budget, async {
            crate::watchdog::stage("等待 Space 锁");
            let _lock = SpaceLock::acquire_async(name).await?;

            // 机器级串行锁：并发冷启动时「选端口 + spawn + 等 DevTools」必须串行。
            // 否则两个进程会同时查到同一个空闲端口、各起一个内核；后起的那个被端口
            // 占用 / 单实例转发挡在 `wait_devtools`，表现成 `space new` 卡满超时并
            // 留下一个没有状态文件的孤儿内核（S3 并发压测实测到过）。
            crate::watchdog::stage("等待内核拉起锁");
            let _launch =
                SpaceLock::acquire_at_async(paths::spaces_dir().join(".launch.lock"), "内核拉起")
                    .await?;

            Self::open_locked(name, opts).await
        })
        .await
        {
            Ok(result) => result,
            Err(_) => Err(AbError::kernel(format!(
                "打开 Space `{name}` 超时（{}s 内未完成，卡在阶段「{}」）",
                budget.as_secs(),
                crate::watchdog::current_stage()
            ))),
        }
    }

    /// 已持锁后的实际打开流程。
    async fn open_locked(name: &str, opts: &LaunchOptions) -> Result<Self> {
        let previous = SpaceState::load(name);
        // attached Space：不拉起任何内核、更不 kill 任何进程，只重连用户已有的浏览器。
        if let Some(prev) = previous.as_ref() {
            if prev.is_attached() {
                return Self::open_attached_locked(name, prev.clone()).await;
            }
        }
        let existing = previous.as_ref().map(|s| ExistingKernel {
            pid: s.pid,
            port: s.port,
            ws_url: s.ws_url.clone(),
        });
        let taken = SpaceState::taken_ports_except(name);
        let user_data_dir = paths::profile_dir_for(name);

        // 引擎决议（0.10.0）：未显式指定 → 沿用落盘引擎；显式冲突 → 清晰报错。
        let stored_kind = previous
            .as_ref()
            .map(|s| s.kernel_kind.clone())
            .filter(|k| !k.is_empty());
        let obscura_ok = kernel::obscura::available(opts.obscura_path.as_deref());
        let resolved = kernel::engine::resolve_engine(
            stored_kind.as_deref(),
            opts.engine,
            opts.engine_explicit,
            obscura_ok,
        )?;
        let mut eff_opts = opts.clone();
        eff_opts.engine = resolved;
        eff_opts.engine_explicit = true;
        let mut kernel =
            kernel::ensure_kernel(existing.as_ref(), &user_data_dir, &taken, &eff_opts).await?;

        let prefer = previous.as_ref().and_then(|s| s.target_id.clone());
        crate::watchdog::stage("连接 CDP 并 attach page target");
        let client = CdpClient::connect_page(&kernel.ws_url, prefer.as_deref()).await?;

        // 落盘的 pid 必须指向**真正的主进程**，否则「杀内核」杀不到东西：
        // 发夹式证据见 `kernel/mod.rs` 与 `CdpClient::browser_process_id`。
        // 拿不到就沿用 spawn/落盘的 pid（不影响主流程）。
        // 复用内核时没有必要再问一次主进程 pid（同一个内核，pid 不会变）。
        // 只有新 spawn（或落盘 pid 丢了）才查：省一次 SystemInfo 往返。
        // Obscura 没有 SystemInfo 域：直接用 spawn 出来的 pid（进程本身就是内核）。
        if kernel.kind != kernel::detect::KernelKind::Obscura && (!kernel.reused || kernel.pid == 0)
        {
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
            // 只有复用同一个内核时旧的 ref 编号/docId/frame 映射才还成立；
            // 内核重启（!kernel.reused）时全部作废，不能继承。
            snapshot_script_id: if kernel.reused {
                previous.as_ref().and_then(|s| s.snapshot_script_id.clone())
            } else {
                None
            },
            next_ref_seed: if kernel.reused {
                previous.as_ref().and_then(|s| s.next_ref_seed)
            } else {
                None
            },
            snapshot_doc_id: if kernel.reused {
                previous.as_ref().and_then(|s| s.snapshot_doc_id.clone())
            } else {
                None
            },
            frame_refs: if kernel.reused {
                previous
                    .as_ref()
                    .map(|s| s.frame_refs.clone())
                    .unwrap_or_default()
            } else {
                BTreeMap::new()
            },
            created_at_ms: previous.map(|s| s.created_at_ms).unwrap_or(now),
            last_used_at_ms: now,
            mode: SpaceState::MODE_OWNED.to_string(),
            pinned: false,
            attach_source: String::new(),
            attach_auth_key: None,
        };
        state.save()?;

        Ok(Self {
            state,
            client,
            kernel,
            last_saved_ms: paths::now_ms(),
            dirty: false,
        })
    }

    /// attached Space 的「打开」= 连回用户已经在运行的浏览器并 attach 到受控 tab。
    ///
    /// 和 owned 模式的区别：
    /// - 不探测/拉起内核，不 `kill_pid`；
    /// - `--pin-tab` 钉住的 tab 没了 → `tab_gone`；被别的 Space 钉住或标签页无响应 → `tab_locked`；
    /// - 重连时带上 `attach_auth_key` 对应的 `X-DevTools-Auth-Token`（Chrome 144+ 批准过一次后
    ///   后续连接不再弹「允许远程调试」确认框）；服务端轮换了 token 就顺手更新缓存。
    async fn open_attached_locked(name: &str, mut state: SpaceState) -> Result<Self> {
        if state.ws_url.is_empty() {
            return Err(AbError::Kernel(format!(
                "Space `{name}` 是接管模式（attached）但没有记录调试地址：重新执行 `reticle connect <port|url|ws>`"
            )));
        }
        crate::watchdog::stage("连接被接管的浏览器");
        let auth_key = state
            .attach_auth_key
            .clone()
            .unwrap_or_else(|| crate::attach::token_key(None, &state.ws_url));
        let token = crate::attach::load_token(&auth_key);
        // 有 token 或本来就不需要授权的（显式端口）→ 10s；没 token 但属于授权型 profile → 等确认框 25s
        let timeout = if token.is_some() || state.attach_auth_key.is_none() {
            crate::cdp::transport::CONNECT_TIMEOUT
        } else {
            crate::attach::CONSENT_TIMEOUT
        };
        let (mut client, issued) =
            match CdpClient::connect_with_token(&state.ws_url, timeout, token.as_deref()).await {
                Ok(v) => v,
                Err(crate::cdp::transport::WsConnectError::Timeout { secs }) => {
                    return Err(AbError::Consent(format!(
                        "连接被接管的浏览器超时（{secs}s 内没完成握手）：可能浏览器已关闭/挂起，\
                         或 Chrome 144+ 又在等「允许远程调试」确认框（每条新连接都要点一次「允许」；\
                         想只确认一次就起 `reticle serve` 常驻复用同一条 CDP 连接）。\
                         重新 `reticle connect <target>` 可刷新授权；不再需要接管就 `reticle space close {name}`"
                    )))
                }
                Err(crate::cdp::transport::WsConnectError::Forbidden(detail)) => {
                    // token 失效：清掉缓存，下一次 connect 会重新走确认框
                    crate::attach::clear_token(&auth_key);
                    return Err(AbError::ConsentDenied(format!(
                        "浏览器拒绝了这次连接（HTTP 403 {detail}）：授权 token 已失效或在确认框里点了拒绝。\
                         重新 `reticle connect <target>` 并在弹框出现时点「允许」；或 `reticle space close {name}` 断开接管"
                    )));
                }
                Err(crate::cdp::transport::WsConnectError::Other(msg)) => {
                    return Err(AbError::Kernel(format!(
                        "接管的浏览器连不上（{}）：{msg}。浏览器可能已退出：重新 `reticle connect <target>`，\
                         或 `reticle space close {name}` 断开接管",
                        state.ws_url
                    )))
                }
            };
        if let Some(token) = issued {
            crate::attach::save_token(&auth_key, &token);
        }

        let pinned_id = state.target_id.clone().unwrap_or_default();
        if state.pinned {
            let targets = client.list_targets().await?;
            let exists = targets
                .iter()
                .any(|t| t.kind == "page" && t.target_id == pinned_id);
            if !exists {
                return Err(AbError::TabGone(format!(
                    "钉住的标签页 `{pinned_id}` 已经不在了（被关闭或崩溃）。\
                     重新 `reticle connect <target> --pin-tab` 选一个标签页，或 `reticle space close {name}` 断开接管"
                )));
            }
            crate::attach::check_tab_lock(&pinned_id, name)?;
            crate::watchdog::stage("attach 钉住的标签页");
            match tokio::time::timeout(
                crate::attach::ATTACH_ENABLE_TIMEOUT,
                client.attach_target(&pinned_id, false),
            )
            .await
            {
                Ok(Ok(())) => {}
                Ok(Err(e)) => {
                    let text = e.to_string();
                    if text.contains("No target with given id") || text.contains("No such target") {
                        return Err(AbError::TabGone(format!(
                            "钉住的标签页 `{pinned_id}` 已经不在了（刚被关掉）。重新 `reticle connect <target> --pin-tab` 选一个标签页"
                        )));
                    }
                    return Err(e);
                }
                Err(_) => {
                    return Err(AbError::TabLocked(format!(
                        "钉住的标签页 `{pinned_id}` 在 {}s 内没有响应（渲染进程被 JS 对话框或死循环卡住）：\
                         先用 `reticle dialog accept/dismiss` 处理对话框，或重新 connect 换一个标签页",
                        crate::attach::ATTACH_ENABLE_TIMEOUT.as_secs()
                    )));
                }
            }
        } else {
            crate::watchdog::stage("连接 CDP 并 attach page target");
            client
                .attach_page_ex(state.target_id.as_deref(), false)
                .await?;
        }

        if let Ok(real) = client.browser_process_id().await {
            if real != 0 {
                state.pid = real;
            }
        }
        state.target_id = Some(client.target_id().to_string());
        state.last_used_at_ms = paths::now_ms();
        state.save()?;

        let kernel = RunningKernel {
            pid: state.pid,
            port: state.port,
            ws_url: state.ws_url.clone(),
            version: state.kernel_version.clone(),
            path: PathBuf::from(&state.kernel_path),
            kind: crate::attach::kind_enum(&state.kernel_kind),
            reused: true,
        };
        Ok(Self {
            state,
            client,
            kernel,
            last_saved_ms: paths::now_ms(),
            dirty: false,
        })
    }

    /// 把最近使用时间刷新后落盘。
    pub fn touch(&mut self) -> Result<()> {
        self.state.last_used_at_ms = paths::now_ms();
        let now = self.state.last_used_at_ms;
        // 1 秒内的多次 touch 合并成一次写盘（`script` 20 步只写 1 次）；
        // 未落盘的改动记在 dirty 上，`Drop` 兜底再写一次。
        if now.saturating_sub(self.last_saved_ms) < 1000 {
            self.dirty = true;
            return Ok(());
        }
        self.state.save()?;
        self.last_saved_ms = now;
        self.dirty = false;
        Ok(())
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
        // 引擎在 isolated world：探针也必须去那个 world 里问（页面主世界的 __ab 是 undefined）。
        let installed = self
            .client
            .evaluate_isolated("!!(window.__ab && window.__ab.v>=2)")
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

/// 全机 Space 概览（`space list --json` 与 MCP `spaces` 工具共用同一份实现）。
///
/// 不需要目标 Space 存活：逐条读状态文件，尽力探活（5s 上限），探不到就 `alive=false`。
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
