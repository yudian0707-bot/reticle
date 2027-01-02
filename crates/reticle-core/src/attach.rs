//! attach：接管用户已经在运行的浏览器（Chrome / Edge）。
//!
//! 三条硬约束（`docs/ROADMAP.md` 0.5.0 §2）：
//! 1. **绝不杀用户的浏览器**：attached Space 只记 pid（供展示/判断存活），
//!    `space reap` 对它们只输出 `skip_attached`，`space close` 只断开不关浏览器；
//! 2. **钉住的标签页有明确语义**：`--pin-tab` 后标签页被关 → `tab_gone`；
//!    被别的 Space 钉住、或渲染进程卡死 → `tab_locked`；都不静默换成别的 tab；
//! 3. **Chrome 144+ 的授权确认框（≤20 s，每次新连接弹一次）**：
//!    - 首次连接等 [`CONSENT_TIMEOUT`]（默认 25 s，可用 `--consent-timeout` 调）；
//!    - 批准后 Chrome 在 WebSocket 升级响应里回 `X-DevTools-Auth-Token`，这里缓存到
//!      `<RETICLE_HOME>/attach-tokens.json`，之后每条 CLI 命令重连都带上它，不再弹框；
//!    - 超时 → `consent_timeout`（退出码 3），403 → `consent_denied`（退出码 3），
//!      文案里写清楚「为什么 + 怎么办」；**不自动重试**（每次连接都是一次新的弹框）；
//!    - 调用方可以选 `--on-timeout fallback` 降级为 reticle 托管的隔离内核。

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::cdp::protocol::{TargetInfo, VersionInfo};
use crate::cdp::transport::WsConnectError;
use crate::cdp::CdpClient;
use crate::error::{AbError, Result};
use crate::kernel::detect::KernelKind;
use crate::lock::SpaceLock;
use crate::paths;
use crate::proc::pid_alive;
use crate::space::SpaceState;

/// Chrome 144+ 授权确认框的等待上限：Chrome 侧约 20 s 自动收回，多留 5 s 余量。
pub const CONSENT_TIMEOUT: Duration = Duration::from_secs(25);
/// 显式 `connect <port|url|ws>` 的握手超时（普通 `--remote-debugging-port` 不需要授权框）。
pub const EXPLICIT_TIMEOUT: Duration = Duration::from_secs(10);
/// attach 之后 `Page/Runtime/DOM.enable` 的上限：正常几十 ms，卡住只可能是渲染进程被阻塞。
pub const ATTACH_ENABLE_TIMEOUT: Duration = Duration::from_secs(3);
/// 探测 `/json/version` 的单次超时。
const PROBE_TIMEOUT: Duration = Duration::from_millis(2500);

/// `connect` 的目标。
#[derive(Debug, Clone)]
pub enum AttachSpec {
    /// `connect <port|host:port|http://…|ws://…>`
    Explicit(String),
    /// `connect --auto-connect [--user-data-dir DIR]`：读默认 Chrome/Edge profile 的 DevToolsActivePort
    Auto { user_data_dir: Option<PathBuf> },
}

/// `connect` 的选项。
#[derive(Debug, Clone, Default)]
pub struct AttachOptions {
    /// `--pin-tab`：None = 不钉；Some("") = 钉默认标签页；Some(sel) = 1-based 序号 / targetId / URL 或标题片段
    pub pin_tab: Option<String>,
    /// 授权确认框等待上限（None = 自动：auto 25 s / 显式 10 s；环境变量 RETICLE_CONSENT_TIMEOUT_SECS 可覆盖）
    pub consent_timeout: Option<Duration>,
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
    pub tabs: usize,
    pub mode: String,
    pub source: String,
    pub auto: bool,
    /// 本次是否带了缓存的 auth token 去连接
    pub used_token: bool,
    /// 本次是否从服务端拿到了新的 auth token（说明授权通过 / 轮换）
    pub token_issued: bool,
    /// 之后的连接能不能免确认（手里有缓存的 auth token：本次带上了或刚拿到）。
    /// Chrome 159 的授权框只对**当前这一条 WebSocket 连接**有效、不发 token
    /// （见 Chromium `DevToolsConnectionDialog`）→ 这里为 false：下一条 CLI 命令重连时
    /// 还会再弹一次「要允许远程调试吗？」，文案要明确告诉用户怎么少弹（serve 常驻）。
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
        if let Some(notice) = self.notice() {
            text.push_str("\n⚠️ ");
            text.push_str(&notice);
        }
        text
    }
}

// ---------------------------------------------------------------------------
// 目标解析 / 自动发现
// ---------------------------------------------------------------------------

/// 解析出来的可连接端点。
#[derive(Debug, Clone)]
struct ResolvedTarget {
    ws_url: String,
    port: u16,
    user_data_dir: Option<PathBuf>,
    /// 从 `/json/version` 探测到的版本信息（显式端口/HTTP 时一般有；ws 直连可能没有）
    info: Option<VersionInfo>,
    source: String,
    auto: bool,
}

fn is_http_url(s: &str) -> bool {
    let lower = s.to_ascii_lowercase();
    lower.starts_with("http://") || lower.starts_with("https://")
}

fn is_ws_url(s: &str) -> bool {
    let lower = s.to_ascii_lowercase();
    lower.starts_with("ws://") || lower.starts_with("wss://")
}

/// 从 `ws(s)://host:port/...` 里取出 `host:port` 和端口号。取不到端口报参数错。
fn parse_ws_host_port(ws_url: &str) -> Result<(String, u16)> {
    let rest = ws_url
        .split_once("://")
        .map(|(_, r)| r)
        .ok_or_else(|| AbError::BadArg(format!("不是合法的 WebSocket 地址: {ws_url}")))?;
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let authority = authority.rsplit('@').next().unwrap_or(authority);
    let (host, port) = authority
        .rsplit_once(':')
        .ok_or_else(|| AbError::BadArg(format!("WebSocket 地址里缺少端口: {ws_url}")))?;
    let port: u16 = port
        .parse()
        .map_err(|_| AbError::BadArg(format!("WebSocket 地址里的端口不合法: {ws_url}")))?;
    Ok((format!("{host}:{port}"), port))
}

async fn probe_http_version(base: &str) -> Result<VersionInfo> {
    // 0.11.0：reqwest → 零依赖本机 HTTP（直连，不读代理环境变量）。
    let url = if base.ends_with("/json/version") {
        base.to_string()
    } else {
        format!("{}/json/version", base.trim_end_matches('/'))
    };
    let parsed =
        url::Url::parse(&url).map_err(|e| AbError::kernel(format!("{url} 不是合法 URL: {e}")))?;
    if parsed.scheme() != "http" {
        return Err(AbError::kernel(format!(
            "CDP HTTP 探测只支持 http://，收到 {}（若连 WSS 请直接传 ws:// / wss://）",
            parsed.scheme()
        )));
    }
    let host = parsed
        .host_str()
        .map(|h| h.trim_start_matches('[').trim_end_matches(']').to_string())
        .ok_or_else(|| AbError::kernel(format!("{url} 缺少主机名")))?;
    let port = parsed.port_or_known_default().unwrap_or(80);
    let path = match parsed.query() {
        Some(q) => format!("{}?{}", parsed.path(), q),
        None => parsed.path().to_string(),
    };
    let resp = crate::net::http_local::request(&host, port, "GET", &path, &[], None, PROBE_TIMEOUT)
        .await
        .map_err(|e| AbError::kernel(format!("{url} 不可达: {e}")))?;
    if !(200..300).contains(&resp.status) {
        return Err(AbError::kernel(format!(
            "{url} 返回 HTTP {}（不是 Chrome 的调试端口？）",
            resp.status
        )));
    }
    serde_json::from_slice::<VersionInfo>(&resp.body)
        .map_err(|e| AbError::kernel(format!("{url} 返回非预期 JSON: {e}")))
}

/// 解析 `connect` 的显式目标：端口号 / host:port / http(s) URL / ws(s) URL。
async fn resolve_explicit(raw: &str) -> Result<ResolvedTarget> {
    let target = raw.trim();
    if target.is_empty() {
        return Err(AbError::BadArg(
            "connect 目标不能为空：要端口（9222）/ host:port / http://host:port / ws://…/devtools/browser/…".to_string(),
        ));
    }
    if let Ok(port) = target.parse::<u16>() {
        let base = format!("http://127.0.0.1:{port}");
        let info = probe_http_version(&base).await?;
        let ws_url = info
            .web_socket_debugger_url
            .clone()
            .filter(|u| is_ws_url(u))
            .ok_or_else(|| {
                AbError::kernel(format!(
                    "{base}/json/version 没有返回 webSocketDebuggerUrl（不是 CDP 调试端口？）"
                ))
            })?;
        return Ok(ResolvedTarget {
            ws_url,
            port,
            user_data_dir: None,
            info: Some(info),
            source: target.to_string(),
            auto: false,
        });
    }
    if is_ws_url(target) {
        let (host_port, port) = parse_ws_host_port(target)?;
        let info = probe_http_version(&format!("http://{host_port}"))
            .await
            .ok();
        return Ok(ResolvedTarget {
            ws_url: target.to_string(),
            port,
            user_data_dir: None,
            info,
            source: target.to_string(),
            auto: false,
        });
    }
    let http_base = if is_http_url(target) {
        target
            .trim_end_matches('/')
            .trim_end_matches("/json/version")
            .to_string()
    } else if target.contains(':') && !target.contains('/') {
        format!("http://{target}")
    } else {
        return Err(AbError::BadArg(format!(
            "无法识别的 connect 目标 `{target}`：要端口（9222）/ host:port / http://host:port / ws://…"
        )));
    };
    let info = probe_http_version(&http_base).await?;
    let ws_url = info
        .web_socket_debugger_url
        .clone()
        .filter(|u| is_ws_url(u))
        .ok_or_else(|| {
            AbError::kernel(format!(
                "{http_base}/json/version 没有返回 webSocketDebuggerUrl（不是 CDP 调试端口？）"
            ))
        })?;
    let (_, port) = parse_ws_host_port(&ws_url)?;
    Ok(ResolvedTarget {
        ws_url,
        port,
        user_data_dir: None,
        info: Some(info),
        source: target.to_string(),
        auto: false,
    })
}

/// 自动发现时要查的浏览器默认 user-data-dir（Chrome 144+ 的 active port 把
/// `DevToolsActivePort` 写在这里）。
fn default_user_data_dirs() -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Some(dir) = std::env::var_os("RETICLE_AUTOCONNECT_DIR") {
        out.push(PathBuf::from(dir));
    }
    #[cfg(windows)]
    {
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            let base = PathBuf::from(local);
            for rel in [
                "Google/Chrome/User Data",
                "Google/Chrome Beta/User Data",
                "Google/Chrome Dev/User Data",
                "Google/Chrome SxS/User Data",
                "Microsoft/Edge/User Data",
                "Chromium/User Data",
            ] {
                out.push(base.join(rel));
            }
        }
    }
    #[cfg(target_os = "macos")]
    {
        if let Some(home) = std::env::var_os("HOME") {
            let base = PathBuf::from(home).join("Library/Application Support");
            for rel in [
                "Google/Chrome",
                "Google/Chrome Beta",
                "Google/Chrome Canary",
                "Microsoft Edge",
                "Chromium",
            ] {
                out.push(base.join(rel));
            }
        }
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        if let Some(home) = std::env::var_os("HOME") {
            let base = PathBuf::from(home).join(".config");
            for rel in [
                "google-chrome",
                "google-chrome-beta",
                "google-chrome-unstable",
                "chromium",
                "microsoft-edge",
            ] {
                out.push(base.join(rel));
            }
        }
    }
    out
}

/// 读 `<dir>/DevToolsActivePort`：第一行端口，第二行 browser ws 路径。
fn read_active_port(dir: &Path) -> Option<(u16, String)> {
    let text = std::fs::read_to_string(dir.join("DevToolsActivePort")).ok()?;
    let mut lines = text.lines().map(str::trim).filter(|l| !l.is_empty());
    let port: u16 = lines.next()?.parse().ok()?;
    let path = lines.next()?.to_string();
    if port == 0 || !path.starts_with('/') {
        return None;
    }
    Some((port, path))
}

fn port_listening(port: u16) -> bool {
    use std::net::{SocketAddr, TcpStream};
    TcpStream::connect_timeout(
        &SocketAddr::from(([127, 0, 0, 1], port)),
        Duration::from_millis(300),
    )
    .is_ok()
}

/// `--auto-connect`：找本机正在运行、已开启远程调试的 Chrome/Edge。
async fn resolve_auto(user_data_dir: Option<&Path>) -> Result<ResolvedTarget> {
    let dirs: Vec<PathBuf> = match user_data_dir {
        Some(d) => vec![d.to_path_buf()],
        None => default_user_data_dirs(),
    };
    let mut checked: Vec<String> = Vec::new();
    for dir in &dirs {
        match read_active_port(dir) {
            Some((port, ws_path)) if port_listening(port) => {
                let ws_url = format!("ws://127.0.0.1:{port}{ws_path}");
                let info = probe_http_version(&format!("http://127.0.0.1:{port}"))
                    .await
                    .ok();
                return Ok(ResolvedTarget {
                    ws_url,
                    port,
                    user_data_dir: Some(dir.clone()),
                    info,
                    source: format!("auto-connect:{}", dir.display()),
                    auto: true,
                });
            }
            Some((port, _)) => checked.push(format!(
                "{}（DevToolsActivePort={port}，但端口没人监听）",
                dir.display()
            )),
            None => checked.push(format!("{}（没有 DevToolsActivePort）", dir.display())),
        }
    }
    let list = if checked.is_empty() {
        "（没有可查的 profile 目录）".to_string()
    } else {
        checked.join("；")
    };
    Err(AbError::kernel(format!(
        "没有发现正在运行、且已开启远程调试的 Chrome/Edge。查了：{list}。\
         Chrome 144+ 用法：在浏览器地址栏打开 chrome://inspect/#remote-debugging → 打开 Allow remote debugging，\
         保持浏览器运行后重试（连接时浏览器会弹「允许远程调试」确认框，点允许）；\
         旧版或自启浏览器：用 `reticle connect <port>`（浏览器需带 --remote-debugging-port=9222 --user-data-dir=<独立目录> 启动）"
    )))
}

async fn resolve_target(spec: &AttachSpec) -> Result<ResolvedTarget> {
    match spec {
        AttachSpec::Explicit(s) => resolve_explicit(s).await,
        AttachSpec::Auto { user_data_dir } => resolve_auto(user_data_dir.as_deref()).await,
    }
}

// ---------------------------------------------------------------------------
// auth token 缓存（Chrome 144+ 的 X-DevTools-Auth-Token）
// ---------------------------------------------------------------------------

fn tokens_path() -> PathBuf {
    paths::root_dir().join("attach-tokens.json")
}

fn normalize_key(key: &str) -> String {
    key.trim()
        .replace('\\', "/")
        .trim_end_matches('/')
        .to_ascii_lowercase()
}

/// token 缓存的 key：能知道 user-data-dir 就用它（Chrome 144+ 授权的天然归属），
/// 否则退回 `host:port`（显式连到一个 active port 时用）。
pub fn token_key(user_data_dir: Option<&Path>, ws_url: &str) -> String {
    if let Some(dir) = user_data_dir {
        return normalize_key(&dir.display().to_string());
    }
    match parse_ws_host_port(ws_url) {
        Ok((host_port, _)) => normalize_key(&host_port),
        Err(_) => normalize_key(ws_url),
    }
}

fn read_token_map() -> serde_json::Map<String, Value> {
    std::fs::read_to_string(tokens_path())
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default()
}

/// 读缓存的 auth token（没有/文件坏 → None）。
pub fn load_token(key: &str) -> Option<String> {
    let map = read_token_map();
    map.get(&normalize_key(key))
        .and_then(Value::as_str)
        .map(str::to_string)
        .filter(|t| !t.is_empty())
}

/// 写入/轮换 auth token（先写临时文件再改名）。
pub fn save_token(key: &str, token: &str) {
    let mut map = read_token_map();
    map.insert(normalize_key(key), Value::String(token.to_string()));
    let path = tokens_path();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let tmp = path.with_extension("json.tmp");
    if let Ok(text) = serde_json::to_string_pretty(&Value::Object(map)) {
        if std::fs::write(&tmp, text).is_ok() {
            let _ = std::fs::rename(&tmp, &path);
        }
    }
}

/// 删除缓存的 auth token（token 失效 / 被 403 拒绝时）。
pub fn clear_token(key: &str) {
    let mut map = read_token_map();
    if map.remove(&normalize_key(key)).is_some() {
        let path = tokens_path();
        let tmp = path.with_extension("json.tmp");
        if let Ok(text) = serde_json::to_string_pretty(&Value::Object(map)) {
            if std::fs::write(&tmp, text).is_ok() {
                let _ = std::fs::rename(&tmp, &path);
            }
        }
    }
}

// ---------------------------------------------------------------------------
// 标签页租约（--pin-tab）：一个标签页同一时间只让一个 attached Space 钉住
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
struct TabLock {
    space: String,
    target_id: String,
    pinned_at_ms: u64,
}

fn tab_locks_dir() -> PathBuf {
    paths::spaces_dir().join(".tab-locks")
}

fn tab_lock_path(target_id: &str) -> PathBuf {
    tab_locks_dir().join(format!("{}.json", paths::sanitize(target_id)))
}

fn read_tab_lock(target_id: &str) -> Option<TabLock> {
    let text = std::fs::read_to_string(tab_lock_path(target_id)).ok()?;
    serde_json::from_str::<TabLock>(&text).ok()
}

/// 租约是否还被某个「活着的」attached Space 持有：owner 的状态文件仍是
/// attached + pinned + 同一个 target。状态文件没了 / 不匹配 = 陈旧租约，可接管。
fn tab_lock_live(lock: &TabLock) -> bool {
    match SpaceState::load(&lock.space) {
        Some(st) => {
            st.is_attached()
                && st.pinned
                && st.target_id.as_deref() == Some(lock.target_id.as_str())
        }
        None => false,
    }
}

/// 尝试钉住一个标签页。被别的 attached Space 钉着 → `tab_locked`。
pub fn acquire_tab_lock(target_id: &str, space: &str) -> Result<()> {
    if let Some(lock) = read_tab_lock(target_id) {
        if lock.space != space && tab_lock_live(&lock) {
            return Err(AbError::TabLocked(format!(
                "标签页 `{target_id}` 已被 Space `{}` 用 --pin-tab 占用：先 `reticle space close {}` 释放，\
                 或换一个标签页（`reticle connect <target> --pin-tab <序号>`）",
                lock.space, lock.space
            )));
        }
    }
    let _ = std::fs::create_dir_all(tab_locks_dir());
    let lock = TabLock {
        space: space.to_string(),
        target_id: target_id.to_string(),
        pinned_at_ms: paths::now_ms(),
    };
    let path = tab_lock_path(target_id);
    let tmp = path.with_extension("json.tmp");
    let text = serde_json::to_string_pretty(&lock)?;
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, &path)?;
    Ok(())
}

/// 检查某个标签页是否正被**别的**活 Space 钉住（open 路径的兜底校验）。
pub fn check_tab_lock(target_id: &str, space: &str) -> Result<()> {
    if let Some(lock) = read_tab_lock(target_id) {
        if lock.space != space && tab_lock_live(&lock) {
            return Err(AbError::TabLocked(format!(
                "标签页 `{target_id}` 已被 Space `{}` 用 --pin-tab 占用：先 `reticle space close {}` 释放",
                lock.space, lock.space
            )));
        }
    }
    Ok(())
}

/// 释放某个 Space 持有的全部标签页租约（`space close` / 重钉其它 tab 时）。
pub fn release_tab_locks(space: &str) {
    let dir = tab_locks_dir();
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        if let Ok(text) = std::fs::read_to_string(&path) {
            if let Ok(lock) = serde_json::from_str::<TabLock>(&text) {
                if lock.space == space {
                    let _ = std::fs::remove_file(&path);
                }
            }
        }
    }
}

/// 释放某一个 target 上属于该 Space 的租约。
pub fn release_tab_lock(target_id: &str, space: &str) {
    if let Some(lock) = read_tab_lock(target_id) {
        if lock.space == space {
            let _ = std::fs::remove_file(tab_lock_path(target_id));
        }
    }
}

// ---------------------------------------------------------------------------
// attach 主流程
// ---------------------------------------------------------------------------

/// 只读探活（doctor / spaces / space list）：attached Space 连的时候带上缓存的 auth token，
/// 否则 Chrome 144+ 会为每一次「看一眼」弹一次「允许远程调试」确认框。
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
            // 缓存的 token 失效（Chrome 重启 / 轮换）：清掉，不带 token 重连一次。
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

    // 版本信息（Browser.getVersion 的 product 形如 Chrome/159.0.8154.113 或 Edg/…）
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
    let pinned_requested = opts.pin_tab.is_some();
    let chosen: TargetInfo = match &opts.pin_tab {
        Some(sel) => select_pinned(&pages, sel)?.clone(),
        None => match pick_default(&pages, previous_target.as_deref()) {
            Some(t) => t.clone(),
            None => {
                // 用户浏览器一个 page target 都没有（极少见）：开一个空白页。
                let id = client.create_target("about:blank").await?;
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
        // 同一个 Space 之前钉过别的标签页：先放掉旧租约。
        if let Some(prev_tid) = previous
            .as_ref()
            .filter(|s| s.is_attached() && s.pinned)
            .and_then(|s| s.target_id.clone())
        {
            if prev_tid != chosen.target_id {
                release_tab_lock(&prev_tid, name);
            }
        }
        acquire_tab_lock(&chosen.target_id, name)?;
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
    // attach 失败时回滚刚拿到的 tab lock，别让「这次 connect 失败」把标签页锁给别的 Space。
    if pinned_requested && !matches!(attach_res, Ok(Ok(()))) {
        release_tab_lock(&chosen.target_id, name);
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
        tabs: pages.len(),
        mode: SpaceState::MODE_ATTACHED.to_string(),
        source: target.source.clone(),
        auto,
        used_token,
        token_issued,
        consent_reusable: used_token || token_issued,
        elapsed_ms: started.elapsed().as_millis(),
    })
}

/// 握手失败 → 面向用户的错误（Chrome 144+ 授权框的降级/超时文案就写在这里）。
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

fn kind_from_product(product: &str) -> String {
    let lower = product.to_ascii_lowercase();
    if lower.contains("edg") {
        "edge".to_string()
    } else {
        "chrome".to_string()
    }
}

fn kernel_from_info(info: Option<&VersionInfo>) -> (String, String) {
    let Some(info) = info else {
        return ("chrome".to_string(), "unknown".to_string());
    };
    let product = if !info.product.is_empty() {
        info.product.as_str()
    } else {
        info.browser.as_str()
    };
    let kind = kind_from_product(product);
    let version = product
        .rsplit_once('/')
        .map(|(_, v)| v.to_string())
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| info.version_number());
    (kind, version)
}

fn is_internal_url(url: &str) -> bool {
    let lower = url.trim().to_ascii_lowercase();
    [
        "chrome://",
        "edge://",
        "chrome-extension://",
        "extension://",
        "devtools://",
        "chrome-untrusted://",
        "chrome-error://",
        "about:",
    ]
    .iter()
    .any(|p| lower.starts_with(p))
}

/// 不钉 tab 时的默认挑选：上次的 target（还在的话）→ about:blank → 第一个非内置页 → 第一个 page。
fn pick_default<'a>(pages: &'a [TargetInfo], prefer: Option<&str>) -> Option<&'a TargetInfo> {
    prefer
        .and_then(|want| pages.iter().find(|t| t.target_id == want))
        .or_else(|| {
            pages
                .iter()
                .find(|t| t.url.trim().eq_ignore_ascii_case("about:blank"))
        })
        .or_else(|| pages.iter().find(|t| !is_internal_url(&t.url)))
        .or_else(|| pages.first())
}

/// `--pin-tab` 的选择：空串 = 默认（第一个非内置页）；数字 = 1-based 序号；
/// 否则按 targetId（精确）→ URL 片段 → 标题片段匹配。
fn select_pinned<'a>(pages: &'a [TargetInfo], sel: &str) -> Result<&'a TargetInfo> {
    let sel = sel.trim();
    if sel.is_empty() {
        return pages
            .iter()
            .find(|t| !is_internal_url(&t.url))
            .or_else(|| pages.first())
            .ok_or_else(|| {
                AbError::BadArg("--pin-tab: 这个浏览器没有可钉住的 page 标签页".to_string())
            });
    }
    if let Ok(idx) = sel.parse::<usize>() {
        if idx >= 1 && idx <= pages.len() {
            return Ok(&pages[idx - 1]);
        }
        return Err(AbError::BadArg(format!(
            "--pin-tab {sel}: 只有 {} 个 page 标签页（序号从 1 开始）",
            pages.len()
        )));
    }
    if let Some(t) = pages.iter().find(|t| t.target_id.eq_ignore_ascii_case(sel)) {
        return Ok(t);
    }
    if let Some(t) = pages.iter().find(|t| t.url.contains(sel)) {
        return Ok(t);
    }
    if let Some(t) = pages.iter().find(|t| t.title.contains(sel)) {
        return Ok(t);
    }
    Err(AbError::BadArg(format!(
        "--pin-tab {sel}: 没找到匹配的标签页（可用 1-based 序号 / targetId / URL 或标题片段）"
    )))
}

/// 把记录里的 kernel_kind 字符串还原成枚举（`Session::open_attached` 用）。
pub fn kind_enum(name: &str) -> KernelKind {
    KernelKind::from_name(name)
}

/// 只断开接管：删状态文件 + 放掉该 Space 的标签页租约，**绝不碰浏览器进程**
/// （`space close` 与 `--on-timeout fallback` 降级走这里）。返回被删掉的状态（如有）。
pub fn detach_space(name: &str) -> Result<Option<SpaceState>> {
    let state = SpaceState::load(name);
    release_tab_locks(name);
    let path = SpaceState::path_for(name);
    if path.exists() {
        std::fs::remove_file(&path)?;
    }
    Ok(state)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(id: &str, url: &str, title: &str) -> TargetInfo {
        TargetInfo {
            target_id: id.to_string(),
            kind: "page".to_string(),
            url: url.to_string(),
            title: title.to_string(),
        }
    }

    #[test]
    fn parse_ws_host_port_works() {
        let (hp, port) = parse_ws_host_port("ws://127.0.0.1:9222/devtools/browser/abc").unwrap();
        assert_eq!(hp, "127.0.0.1:9222");
        assert_eq!(port, 9222);
        assert!(parse_ws_host_port("ws://127.0.0.1/devtools/browser/abc").is_err());
        assert!(parse_ws_host_port("ws://127.0.0.1:notaport/x").is_err());
    }

    #[test]
    fn select_pinned_variants() {
        let pages = vec![
            page("AAA", "chrome://inspect", "Inspect"),
            page("BBB", "https://example.com/a", "Example A"),
            page("CCC", "https://example.org/b", "Org B"),
        ];
        // 空 = 第一个非内置页
        assert_eq!(select_pinned(&pages, "").unwrap().target_id, "BBB");
        // 序号 1-based（含内置页）
        assert_eq!(select_pinned(&pages, "1").unwrap().target_id, "AAA");
        assert_eq!(select_pinned(&pages, "3").unwrap().target_id, "CCC");
        assert!(select_pinned(&pages, "4").is_err());
        // targetId / URL 片段 / 标题片段
        assert_eq!(select_pinned(&pages, "ccc").unwrap().target_id, "CCC");
        assert_eq!(
            select_pinned(&pages, "example.com").unwrap().target_id,
            "BBB"
        );
        assert_eq!(select_pinned(&pages, "Org B").unwrap().target_id, "CCC");
        assert!(select_pinned(&pages, "no-such").is_err());
    }

    #[test]
    fn pick_default_prefers_prefer_then_blank_then_non_internal() {
        let pages = vec![
            page("AAA", "chrome://settings", "Settings"),
            page("BBB", "about:blank", ""),
            page("CCC", "https://example.com/", "Example"),
        ];
        assert_eq!(pick_default(&pages, Some("CCC")).unwrap().target_id, "CCC");
        // prefer 不在 → about:blank
        assert_eq!(pick_default(&pages, Some("ZZZ")).unwrap().target_id, "BBB");
        let no_blank = vec![
            page("AAA", "chrome://settings", "Settings"),
            page("CCC", "https://example.com/", "Example"),
        ];
        assert_eq!(pick_default(&no_blank, None).unwrap().target_id, "CCC");
        assert!(pick_default(&[], None).is_none());
    }

    #[test]
    fn token_key_normalizes() {
        assert_eq!(
            token_key(
                Some(Path::new(r"C:\Users\X\Chrome\User Data")),
                "ws://127.0.0.1:1/x"
            ),
            "c:/users/x/chrome/user data"
        );
        assert_eq!(
            token_key(None, "ws://127.0.0.1:9222/devtools/browser/abc"),
            "127.0.0.1:9222"
        );
    }

    #[test]
    fn kind_from_product_detects_edge() {
        assert_eq!(kind_from_product("Edg/159.0.1.2"), "edge");
        assert_eq!(kind_from_product("Chrome/159.0.8154.113"), "chrome");
        assert_eq!(kind_from_product("HeadlessChrome/159.0.1.2"), "chrome");
    }
}
