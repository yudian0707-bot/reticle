//! attach 目标解析、自动发现与标签页挑选（从 attach.rs 拆出）。

use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::cdp::protocol::{TargetInfo, VersionInfo};
use crate::error::{AbError, Result};

use super::AttachSpec;

/// 探测 `/json/version` 的单次超时。
const PROBE_TIMEOUT: Duration = Duration::from_millis(2500);

/// 解析出来的可连接端点。
#[derive(Debug, Clone)]
pub(crate) struct ResolvedTarget {
    pub(crate) ws_url: String,
    pub(crate) port: u16,
    pub(crate) user_data_dir: Option<PathBuf>,
    pub(crate) info: Option<VersionInfo>,
    pub(crate) source: String,
    pub(crate) auto: bool,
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
pub(crate) fn parse_ws_host_port(ws_url: &str) -> Result<(String, u16)> {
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

pub(crate) async fn resolve_target(spec: &AttachSpec) -> Result<ResolvedTarget> {
    match spec {
        AttachSpec::Explicit(s) => resolve_explicit(s).await,
        AttachSpec::Auto { user_data_dir } => resolve_auto(user_data_dir.as_deref()).await,
    }
}

pub(crate) fn kind_from_product(product: &str) -> String {
    let lower = product.to_ascii_lowercase();
    if lower.contains("edg") {
        "edge".to_string()
    } else {
        "chrome".to_string()
    }
}

pub(crate) fn kernel_from_info(info: Option<&VersionInfo>) -> (String, String) {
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
pub(crate) fn pick_default<'a>(
    pages: &'a [TargetInfo],
    prefer: Option<&str>,
) -> Option<&'a TargetInfo> {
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
pub(crate) fn select_pinned<'a>(pages: &'a [TargetInfo], sel: &str) -> Result<&'a TargetInfo> {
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
