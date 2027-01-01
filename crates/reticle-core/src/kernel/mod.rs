//! 内核层：探测、端口分配、独立 user-data-dir 启动、崩溃自愈重启。
//!
//! 三条硬约束：
//! 1. 内核进程必须独立于 CLI 进程存活（CLI 退出后浏览器继续跑）；
//! 2. 每个 Space 一个独立 `--user-data-dir` + 独立端口，绝不碰用户真实 Chrome profile；
//! 3. `--remote-debugging-port` 被占用时 Chrome 会静默换端口，因此**以
//!    `DevToolsActivePort` 文件为准**取真实端口，而不是相信传进去的参数。

pub mod detect;
pub mod engine;
pub mod obscura;
pub use engine::{EngineCaps, EngineChoice};

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use serde_json::Value;

use crate::cdp::protocol::VersionInfo;
use crate::error::{AbError, Result};
use detect::{KernelKind, KernelSpec};

/// 动态端口分配的起点（与 spec 一致：从 9222 起找空闲）。
const PORT_MIN: u16 = 9222;
/// 动态端口分配的上限（留足余量又不至于扫太久）。
const PORT_MAX: u16 = 9400;
/// 等待 devtools 就绪的总上限（spec：40 次 × 250ms = 10s，这里留一倍余量）。
const DEVTOOLS_TIMEOUT: Duration = Duration::from_secs(20);
/// 单次探测的时间预算（HTTP 请求 1.5s 上限，单轮最多两次探测）。
const PROBE_TIMEOUT: Duration = Duration::from_millis(1500);
/// 探测轮询间隔。
const PROBE_INTERVAL: Duration = Duration::from_millis(250);
/// 「既有内核是否存活」的探测次数：单次探测会被内核忙（冷启动首帧、页面重绘、
/// 大量子进程拉起）拖到超时，一次失败就判定死亡会导致误杀 + 重启。
const ALIVE_ATTEMPTS: u32 = 3;
/// 存活探测的重试间隔。
const ALIVE_RETRY_INTERVAL: Duration = Duration::from_millis(250);
/// 杀掉旧内核后，等它把调试端口交还出来的上限。
const PORT_RELEASE_TIMEOUT: Duration = Duration::from_secs(3);

/// 内核启动选项。
#[derive(Debug, Clone)]
pub struct LaunchOptions {
    /// 显式指定内核路径（`--chrome`）
    pub kernel_path: Option<PathBuf>,
    /// 是否无头运行（默认 true：给 agent 用不弹窗口；需要人工接管时显式设 false）
    pub headless: bool,
    /// 窗口尺寸
    pub window_size: (u32, u32),
    /// 追加给内核的命令行参数（`--chrome-arg`，可重复）
    pub extra_args: Vec<String>,
    /// 引擎选择（0.10.0）：默认 Chromium（100% 兼容旧行为）
    pub engine: EngineChoice,
    /// 是否由用户显式指定引擎（`--engine` / `RETICLE_ENGINE`）
    pub engine_explicit: bool,
    /// 显式指定 obscura.exe（`--obscura`）
    pub obscura_path: Option<PathBuf>,
    /// `--block-private-network`（0.10.0 Wave 2）：Obscura 启动时不再传 --allow-private-network
    pub block_private_network: bool,
}

impl Default for LaunchOptions {
    fn default() -> Self {
        Self {
            kernel_path: None,
            headless: true,
            window_size: (1280, 900),
            extra_args: Vec::new(),
            engine: EngineChoice::Chromium,
            engine_explicit: false,
            obscura_path: None,
            block_private_network: false,
        }
    }
}

/// 落盘状态里记录的既有内核（用于判断能否复用）。
#[derive(Debug, Clone)]
pub struct ExistingKernel {
    /// 上次记录的内核进程 pid
    pub pid: u32,
    /// 上次使用的调试端口
    pub port: u16,
    /// 上次握手到的 browser WebSocket 地址（内含实例 uuid，用作身份校验）
    pub ws_url: String,
}

/// 一个确定可用的内核实例。
#[derive(Debug, Clone)]
pub struct RunningKernel {
    /// 内核进程 pid
    pub pid: u32,
    /// 实际调试端口
    pub port: u16,
    /// browser 级 WebSocket 地址
    pub ws_url: String,
    /// 内核版本号
    pub version: String,
    /// 内核可执行文件
    pub path: PathBuf,
    /// 内核类型
    pub kind: KernelKind,
    /// 是否复用（false = 本次新拉起）
    pub reused: bool,
}

/// 探测单个端口的 devtools 服务（一次尝试）。
pub async fn probe_version(port: u16) -> Result<VersionInfo> {
    // 探测客户端只建一次（0.6.0）：`probe_version` 在冷启动轮询（每 250ms 一次）
    // 与 `doctor` 每个 Space 都会调用，每次 new 一个 reqwest::Client 是白付 TLS/连接池初始化。
    static PROBE_CLIENT: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    let client = PROBE_CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .timeout(PROBE_TIMEOUT)
            // CDP 端点永远在 loopback 上，必须绕开任何环境代理：
            // reqwest 默认会读 HTTP_PROXY / ALL_PROXY，机器上开着 Clash 之类时
            // `http://127.0.0.1:9222/json/version` 会被代理吞掉（表现为探测一直失败或吊住）。
            .no_proxy()
            .build()
            .expect("reqwest 客户端构造失败")
    });
    let url = format!("http://127.0.0.1:{port}/json/version");
    let resp = client
        .get(&url)
        .send()
        .await
        .map_err(|e| AbError::kernel(format!("{url} 不可达: {e}")))?;
    let info: VersionInfo = resp
        .json()
        .await
        .map_err(|e| AbError::kernel(format!("{url} 返回非预期 JSON: {e}")))?;
    Ok(info)
}

/// 内核是否仍然活着（端口可探测 + 实例 uuid 匹配）。
///
/// **探测失败要重试**，不能一次失败就判定死亡：内核忙的时候
/// （冷启动首帧、页面重绘、Edge 同时拉十几个子进程）`/json/version`
/// 很容易超过单次探测预算。误判的代价很大——杀掉一个其实活着的内核后，
/// 用同一个 `--user-data-dir` 再起一个会被 Edge 的单实例转发吃掉，
/// 新进程立刻退出、`DevToolsActivePort` 不再更新，最终表现为
/// 「20 秒等不到 devtools 端点 → 退出码 3」，而下一条命令又能连上老内核。
pub async fn is_alive(port: u16, expect_ws_url: &str) -> bool {
    // 端口没人监听时立刻判死：对一个已关闭的端口做 HTTP 探测，实测在 Windows 上
    // 会白等满单次探测预算（`doctor` 逐个探失效 Space 时能慢到 30 秒）。
    // 反过来「端口在听但暂时答不上来」才值得重试。
    if !port_listening(port) {
        tracing::debug!(port, "端口没有监听，判定内核已失效");
        return false;
    }
    for attempt in 1..=ALIVE_ATTEMPTS {
        match probe_version(port).await {
            Ok(info) => {
                let matches = match info.web_socket_debugger_url.as_deref() {
                    Some(actual) if !expect_ws_url.is_empty() => actual == expect_ws_url,
                    Some(_) => true,
                    None => false,
                };
                if !matches {
                    // uuid 不匹配是确定性的（端口被别的实例占用），重试没有意义。
                    tracing::debug!(port, "CDP 实例 uuid 与落盘记录不一致");
                }
                return matches;
            }
            Err(e) => {
                tracing::debug!(attempt, attempts = ALIVE_ATTEMPTS, error = %e, "存活探测失败");
                if attempt < ALIVE_ATTEMPTS {
                    tokio::time::sleep(ALIVE_RETRY_INTERVAL).await;
                }
            }
        }
    }
    false
}

/// 等端口被交还出来（`taskkill` 之后系统回收端口有延迟）。
pub(crate) async fn wait_port_released(port: u16) -> bool {
    let deadline = tokio::time::Instant::now() + PORT_RELEASE_TIMEOUT;
    loop {
        if port_is_free(port) {
            return true;
        }
        if tokio::time::Instant::now() >= deadline {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// 端口是否空闲。
fn port_is_free(port: u16) -> bool {
    std::net::TcpListener::bind(("127.0.0.1", port)).is_ok()
}

/// 端口上是否有进程在监听（廉价的 TCP 预检，不做 HTTP 握手）。
fn port_listening(port: u16) -> bool {
    use std::net::{SocketAddr, TcpStream};
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    TcpStream::connect_timeout(&addr, Duration::from_millis(300)).is_ok()
}

/// 分配一个空闲调试端口：优先 `preferred`，否则从 9222 递增扫描。
///
/// `taken` 是其它 Space 已占用的端口，避免把同一个端口分配给两个 Space。
pub fn pick_port(preferred: Option<u16>, taken: &[u16]) -> Result<u16> {
    if let Some(p) = preferred {
        if !taken.contains(&p) && port_is_free(p) {
            return Ok(p);
        }
    }
    for port in PORT_MIN..=PORT_MAX {
        if taken.contains(&port) {
            continue;
        }
        if port_is_free(port) {
            return Ok(port);
        }
    }
    Err(AbError::kernel(format!(
        "在 {PORT_MIN}-{PORT_MAX} 之间找不到空闲端口"
    )))
}

/// 从 `DevToolsActivePort` 读出 `(端口, ws 路径)`。
fn read_active_port_file(user_data_dir: &Path) -> Option<(u16, String)> {
    let path = user_data_dir.join("DevToolsActivePort");
    let text = std::fs::read_to_string(path).ok()?;
    let mut lines = text.lines();
    let port: u16 = lines.next()?.trim().parse().ok()?;
    let ws_path = lines.next().unwrap_or_default().trim().to_string();
    Some((port, ws_path))
}

/// 构造内核命令行（不含启动）。
fn build_kernel_command(
    spec: &KernelSpec,
    port: u16,
    user_data_dir: &Path,
    opts: &LaunchOptions,
) -> Command {
    let mut cmd = Command::new(&spec.path);
    cmd.arg(format!("--remote-debugging-port={port}"))
        .arg(format!("--user-data-dir={}", user_data_dir.display()))
        .arg("--no-first-run")
        .arg("--no-default-browser-check")
        .arg("--disable-blink-features=AutomationControlled")
        .arg("--disable-features=Translate,OptimizationHints")
        .arg("--restore-last-session=false")
        // 内核被强杀后重开时，避免「恢复页面」气泡挡住页面区域影响截图
        .arg("--disable-session-crashed-bubble")
        .arg("--hide-crash-restore-bubble")
        // 窗口被别的窗口遮挡 / 不在前台时，不让 Chrome 降级渲染与节流定时器
        // （否则 document.visibilityState 会变 hidden，rAF 与定时器被限速）
        .arg("--disable-backgrounding-occluded-windows")
        .arg("--disable-renderer-backgrounding")
        .arg("--disable-background-timer-throttling")
        .arg(format!(
            "--window-size={},{}",
            opts.window_size.0, opts.window_size.1
        ));
    for arg in &opts.extra_args {
        cmd.arg(arg);
    }
    cmd.arg("about:blank");
    if opts.headless {
        cmd.arg("--headless=new");
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    cmd
}

/// Windows：spawn 期间临时清掉当前进程 std 句柄的「可继承」标志。
///
/// 为什么需要它：Rust 的 `Command` 在 Windows 上始终以 `bInheritHandles=TRUE` 启动子进程，
/// 于是**所有**可继承句柄都会漏给 Chrome——即使我们已经把子进程 stdio 设成 NUL。
/// 后果是 Chrome 一直持有调用方 stdout/stderr 管道的写端，`reticle open | cat`
/// 这类管道永远等不到 EOF（命令实际上早就成功了，却看起来像卡死）。实测踩过。
#[cfg(windows)]
mod win_inherit {
    use std::ffi::c_void;

    const HANDLE_FLAG_INHERIT: u32 = 1;
    const STD_INPUT_HANDLE: u32 = -10i32 as u32;
    const STD_OUTPUT_HANDLE: u32 = -11i32 as u32;
    const STD_ERROR_HANDLE: u32 = -12i32 as u32;
    const INVALID_HANDLE_VALUE: isize = -1;

    #[link(name = "kernel32")]
    extern "system" {
        fn GetStdHandle(which: u32) -> *mut c_void;
        fn GetHandleInformation(handle: *mut c_void, flags: *mut u32) -> i32;
        fn SetHandleInformation(handle: *mut c_void, mask: u32, flags: u32) -> i32;
    }

    /// 作用域结束后自动恢复原状态。
    pub struct HandleShield {
        saved: Vec<(*mut c_void, u32)>,
    }

    impl HandleShield {
        pub fn new() -> Self {
            let mut saved = Vec::new();
            for which in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
                // SAFETY: 只调用 kernel32 的句柄查询/设置接口，参数均为当前进程 std 句柄。
                unsafe {
                    let handle = GetStdHandle(which);
                    if handle.is_null() || handle as isize == INVALID_HANDLE_VALUE {
                        continue;
                    }
                    let mut flags: u32 = 0;
                    if GetHandleInformation(handle, &mut flags) == 0 {
                        continue;
                    }
                    if flags & HANDLE_FLAG_INHERIT == 0 {
                        continue;
                    }
                    if SetHandleInformation(handle, HANDLE_FLAG_INHERIT, 0) != 0 {
                        saved.push((handle, flags));
                    }
                }
            }
            Self { saved }
        }
    }

    impl Drop for HandleShield {
        fn drop(&mut self) {
            for (handle, flags) in self.saved.drain(..) {
                // SAFETY: 句柄来自本结构体创建时的查询，仍属于当前进程。
                unsafe {
                    SetHandleInformation(handle, HANDLE_FLAG_INHERIT, flags & HANDLE_FLAG_INHERIT);
                }
            }
        }
    }
}

/// 以「脱离父进程」的方式启动内核，返回 pid。
///
/// 关键点：`DETACHED_PROCESS` + `CREATE_NEW_PROCESS_GROUP` 让浏览器不受 CLI 生命周期影响；
/// `CREATE_BREAKAWAY_FROM_JOB` 再让它跳出调用方所在的 Job Object（否则 Job 关闭会连坐杀掉浏览器）。
/// 部分环境不允许 breakaway，此时回退为普通脱离启动。
fn spawn_detached(
    spec: &KernelSpec,
    port: u16,
    user_data_dir: &Path,
    opts: &LaunchOptions,
) -> Result<u32> {
    crate::paths::ensure_dir(user_data_dir)?;
    // 清掉上一次残留的端口文件，否则会读到旧的端口/uuid。
    let _ = std::fs::remove_file(user_data_dir.join("DevToolsActivePort"));

    let spawn_with = |breakaway: bool| -> std::io::Result<std::process::Child> {
        let mut cmd = build_kernel_command(spec, port, user_data_dir, opts);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
            const DETACHED_PROCESS: u32 = 0x0000_0008;
            const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
            let mut flags = CREATE_NEW_PROCESS_GROUP | DETACHED_PROCESS;
            if breakaway {
                flags |= CREATE_BREAKAWAY_FROM_JOB;
            }
            cmd.creation_flags(flags);
        }
        cmd.spawn()
    };

    // 句柄屏蔽只在 spawn 这一瞬间生效，避免 Chrome 继承调用方的 std 管道。
    #[cfg(windows)]
    let _inherit_shield = win_inherit::HandleShield::new();

    let child = match spawn_with(true) {
        Ok(child) => child,
        Err(e) => {
            tracing::debug!("带 breakaway 的启动失败（{e}），回退普通脱离启动");
            spawn_with(false).map_err(|e2| {
                AbError::kernel(format!("启动内核失败 {}: {e2}", spec.path.display()))
            })?
        }
    };

    let pid = child.id();
    tracing::info!(
        pid,
        port,
        kernel = %spec.path.display(),
        user_data_dir = %user_data_dir.display(),
        "内核进程已启动（脱离 CLI 生命周期）"
    );
    // 故意不 wait：进程要活到 CLI 退出之后。
    std::mem::drop(child);
    Ok(pid)
}

/// 杀掉一个进程（含子进程树）。失败只记日志，不当作致命错误。
pub fn kill_pid(pid: u32) {
    if pid == 0 {
        return;
    }
    #[cfg(windows)]
    {
        let mut cmd = Command::new("taskkill");
        cmd.args(["/PID", &pid.to_string(), "/T", "/F"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
        match cmd.status() {
            Ok(status) => tracing::debug!(pid, ?status, "taskkill 已执行"),
            Err(e) => tracing::debug!(pid, "taskkill 执行失败: {e}"),
        }
    }
    #[cfg(unix)]
    {
        let _ = Command::new("kill")
            .args(["-9", &pid.to_string()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

/// 等待 devtools 端点就绪，返回 `(真实端口, browser ws 地址, 版本信息)`。
///
/// 整个等待受 [`DEVTOOLS_TIMEOUT`] 约束（不只是「尝试 N 次」）：
/// 单次探测本身也可能耗时（HTTP 连接卡在 TCP 握手），按次数算上限会让总耗时
/// 随每次探测的耗时放大，实测最坏能到两分钟。这里改成按**墙钟**截止。
async fn wait_devtools(
    requested_port: u16,
    user_data_dir: &Path,
) -> Result<(u16, String, Option<VersionInfo>)> {
    let deadline = tokio::time::Instant::now() + DEVTOOLS_TIMEOUT;
    let mut attempt = 0u32;
    loop {
        attempt += 1;
        // 首选 DevToolsActivePort：Chrome 在端口冲突时会静默换端口，只有这个文件说真话。
        if let Some((port, ws_path)) = read_active_port_file(user_data_dir) {
            if let Ok(info) = probe_version(port).await {
                let ws_url = info
                    .web_socket_debugger_url
                    .clone()
                    .unwrap_or_else(|| format!("ws://127.0.0.1:{port}{ws_path}"));
                return Ok((port, ws_url, Some(info)));
            }
        }
        // 回退：直接探请求的端口。
        if let Ok(info) = probe_version(requested_port).await {
            if let Some(ws_url) = info.web_socket_debugger_url.clone() {
                return Ok((requested_port, ws_url, Some(info)));
            }
        }
        if tokio::time::Instant::now() >= deadline {
            break;
        }
        tokio::time::sleep(PROBE_INTERVAL).await;
    }
    Err(AbError::kernel(format!(
        "内核未在 {}s 内暴露 devtools 端点（端口 {requested_port}，探测了 {attempt} 轮）",
        DEVTOOLS_TIMEOUT.as_secs()
    )))
}

/// 直接复用落盘记录里的内核（不重启）。
fn reuse_kernel(ex: &ExistingKernel, opts: &LaunchOptions) -> Result<RunningKernel> {
    crate::watchdog::stage("探测内核可执行文件");
    let spec = detect::detect_kernel(opts.kernel_path.as_deref())?;
    tracing::debug!(pid = ex.pid, port = ex.port, "复用已存活的内核");
    Ok(RunningKernel {
        pid: ex.pid,
        port: ex.port,
        ws_url: ex.ws_url.clone(),
        version: spec.version,
        path: spec.path,
        kind: spec.kind,
        reused: true,
    })
}

/// 确保有一个可用的内核，必要时（首次 / 崩溃后）自动拉起。
///
/// - `existing`：落盘状态里的既有内核信息，命中且实例 uuid 一致则直接复用；
/// - `taken_ports`：其它 Space 已占用的端口，避免端口串用。
pub async fn ensure_kernel(
    existing: Option<&ExistingKernel>,
    user_data_dir: &Path,
    taken_ports: &[u16],
    opts: &LaunchOptions,
) -> Result<RunningKernel> {
    let want_obscura = match opts.engine {
        EngineChoice::Obscura => true,
        EngineChoice::Auto => obscura::available(opts.obscura_path.as_deref()),
        EngineChoice::Chromium => false,
    };
    if want_obscura {
        return obscura::ensure_kernel(existing, user_data_dir, taken_ports, opts).await;
    }
    if let Some(ex) = existing {
        crate::watchdog::stage("检查既有内核是否存活");
        if is_alive(ex.port, &ex.ws_url).await {
            return reuse_kernel(ex, opts);
        }
        tracing::info!(pid = ex.pid, port = ex.port, "既有内核已失效，执行自动重启");
        // 清掉可能残留的僵尸进程，避免端口/进程堆积。
        kill_pid(ex.pid);
        // 杀掉之后必须确认端口真的交还出来了，否则新内核起不来。
        crate::watchdog::stage("等待旧内核交还调试端口");
        if !wait_port_released(ex.port).await {
            // 端口还在响应：说明记录的 pid 只是启动器 stub（Edge 的 msedge.exe 会
            // 先起一个真正的主进程再自己退出），杀它并没有杀到真正的内核。
            // 这时**绝不能**再用同一个 profile 起第二个实例——Edge 的单实例转发会让
            // 新进程立刻退出、DevToolsActivePort 不再更新，最后只能等 20 秒超时
            // （退出码 3），而下一条命令又能连上这个老内核。既然它还活着，就复用它。
            if is_alive(ex.port, &ex.ws_url).await {
                tracing::warn!(
                    pid = ex.pid,
                    port = ex.port,
                    "杀掉记录的 pid 后内核仍存活（记的是启动器 stub），改为复用而不是重起"
                );
                return reuse_kernel(ex, opts);
            }
            return Err(AbError::kernel(format!(
                "调试端口 {} 仍被其他进程占用，无法启动新内核（记录的内核 pid={} 已不存在，\
                 残留进程未能释放端口；请手动结束占用该端口的进程后重试）",
                ex.port, ex.pid
            )));
        }
    }

    crate::watchdog::stage("探测内核可执行文件");
    let spec = detect::detect_kernel(opts.kernel_path.as_deref())?;
    crate::watchdog::stage("分配调试端口");
    let port = pick_port(existing.map(|e| e.port), taken_ports)?;
    crate::watchdog::stage("启动内核进程");
    let pid = spawn_detached(&spec, port, user_data_dir, opts)?;
    crate::watchdog::stage("等待 devtools 端点");
    let (real_port, ws_url, info) = match wait_devtools(port, user_data_dir).await {
        Ok(ready) => ready,
        Err(e) => {
            // 启动失败就不要留下半死的进程。
            kill_pid(pid);
            // 诊断提示：这次的端口上如果没有出现我们的实例，但同 profile 里
            // `DevToolsActivePort` 指向另一个端口，说明新进程被单实例转发吃掉了。
            let hint = match read_active_port_file(user_data_dir) {
                Some((other, _)) if other != port => format!(
                    "；同 profile 下已存在另一个实例（端口 {other}），新内核很可能被 Edge 单实例转发吃掉"
                ),
                _ => String::new(),
            };
            return Err(AbError::kernel(format!("{e}{hint}")));
        }
    };

    let version = info
        .as_ref()
        .map(|i| i.version_number())
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| spec.version.clone());

    tracing::info!(
        pid,
        port = real_port,
        version = %version,
        kind = spec.kind.as_str(),
        "内核就绪"
    );

    Ok(RunningKernel {
        pid,
        port: real_port,
        ws_url,
        version,
        path: spec.path,
        kind: spec.kind,
        reused: false,
    })
}

/// 取一个 URL 的 devtools 版本信息（供 doctor 用）。
pub async fn describe(port: u16) -> Value {
    match probe_version(port).await {
        Ok(info) => serde_json::json!({
            "ok": true,
            "browser": info.browser,
            "protocol_version": info.protocol_version,
            "ws_url": info.web_socket_debugger_url,
        }),
        Err(e) => serde_json::json!({ "ok": false, "error": e.to_string() }),
    }
}
