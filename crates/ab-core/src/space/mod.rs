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
