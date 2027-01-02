//! Obscura 第二引擎（纯 Rust 无头 CDP）探测 / 启动 / 就绪探测（0.10.0 Wave 1）。
//!
//! 真机事实（v0.3.0 实测）：
//! * `obscura.exe serve --port P --ready-file F --storage-dir D --stealth --quiet --allow-private-network` 约 21ms 就绪；
//! * 就绪文件是 JSON `{pid,host,port,websocket_path}`，ws 固定 `ws://127.0.0.1:<port>/devtools/browser`；
//! * 每个 CDP WebSocket 连接独占一个 V8 isolate（连接一关 target 即销毁）。

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use crate::cdp::protocol::VersionInfo;
use crate::error::{AbError, Result};

/// 引擎数据根：`<RETICLE_HOME>/engines/obscura`。
pub fn engine_dir() -> PathBuf {
    crate::paths::root_dir().join("engines").join("obscura")
}

/// `obscura.exe` 探测优先级：explicit → RETICLE_OBSCURA → <root>/engines/obscura →
/// %LOCALAPPDATA%\Programs\reticle\engines\obscura → PATH。
pub fn detect_path(explicit: Option<&Path>) -> Option<PathBuf> {
    if let Some(p) = explicit {
        return if p.is_file() {
            Some(p.to_path_buf())
        } else {
            None
        };
    }
    if let Some(v) = std::env::var_os("RETICLE_OBSCURA") {
        let p = PathBuf::from(v);
        if p.is_file() {
            return Some(p);
        }
    }
    let bin = crate::platform::exe_name("obscura");
    let local = engine_dir().join(&bin);
    if local.is_file() {
        return Some(local);
    }
    #[cfg(windows)]
    if let Some(base) = std::env::var_os("LOCALAPPDATA") {
        let p = PathBuf::from(base)
            .join("Programs")
            .join("reticle")
            .join("engines")
            .join("obscura")
            .join(&bin);
        if p.is_file() {
            return Some(p);
        }
    }
    if let Some(paths) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&paths) {
            let p = dir.join(&bin);
            if p.is_file() {
                return Some(p);
            }
        }
    }
    None
}

/// 是否已安装 Obscura。
pub fn available(explicit: Option<&Path>) -> bool {
    detect_path(explicit).is_some()
}

/// 读版本：优先同目录 `version.txt`（安装时写入），否则跑一次 `obscura --version`。
pub fn read_version(exe: &Path) -> String {
    if let Some(dir) = exe.parent() {
        if let Ok(text) = std::fs::read_to_string(dir.join("version.txt")) {
            for line in text.lines() {
                let t = line.trim();
                if !t.is_empty() {
                    return t.strip_prefix("obscura").unwrap_or(t).trim().to_string();
                }
            }
        }
    }
    if let Ok(out) = Command::new(exe)
        .arg("--version")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
    {
        let text = String::from_utf8_lossy(&out.stdout);
        for line in text.lines() {
            let t = line.trim();
            if let Some(v) = t.strip_prefix("obscura") {
                let v = v.trim();
                if !v.is_empty() {
                    return v.to_string();
                }
            }
        }
    }
    "unknown".to_string()
}

/// ready 文件内容。
#[derive(Debug, Clone, serde::Deserialize)]
pub struct ReadyInfo {
    #[serde(default)]
    pub pid: u32,
    #[serde(default)]
    pub port: u16,
    #[serde(default = "default_ws_path")]
    pub websocket_path: String,
}

fn default_ws_path() -> String {
    "/devtools/browser".to_string()
}

/// ready 文件路径（写在 Space 的 user_data_dir 里）。
pub fn ready_file(user_data_dir: &Path) -> PathBuf {
    user_data_dir.join("obscura.ready")
}

pub fn read_ready(user_data_dir: &Path) -> Option<ReadyInfo> {
    let text = std::fs::read_to_string(ready_file(user_data_dir)).ok()?;
    serde_json::from_str::<ReadyInfo>(text.trim()).ok()
}

/// 过滤 Chromium 专属 flag：只透传 Obscura v0.3.0 `serve --help` 实际认得的参数
/// （`--proxy` / `--font-dir` / `--user-agent`）。
/// 注意：`--proxy-server=…`、`--block-private-network` 会让 obscura 以 rc=2 直接退出；
/// `--allow-private-network` 由 `spawn` 固定传入（重复出现同样 rc=2），这里也一律过滤。
pub fn filter_obscura_args(extra: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < extra.len() {
        let a = &extra[i];
        let two_token = a == "--proxy" || a == "--font-dir" || a == "--user-agent";
        let eq_form = a.starts_with("--proxy=")
            || a.starts_with("--font-dir=")
            || a.starts_with("--user-agent=");
        let flag_only = false;
        if two_token {
            out.push(a.clone());
            if let Some(v) = extra.get(i + 1) {
                if !v.starts_with("--") {
                    out.push(v.clone());
                    i += 1;
                }
            }
        } else if eq_form || flag_only {
            out.push(a.clone());
        }
        i += 1;
    }
    out
}

/// 脱离父进程启动 `obscura serve`，返回 spawn 出来的 pid。
pub fn spawn(
    exe: &Path,
    port: u16,
    user_data_dir: &Path,
    extra_args: &[String],
    allow_private: bool,
) -> Result<u32> {
    crate::paths::ensure_dir(user_data_dir)?;
    let _ = std::fs::remove_file(ready_file(user_data_dir));
    let build = || -> Command {
        let mut cmd = Command::new(exe);
        cmd.arg("serve")
            .arg("--port")
            .arg(port.to_string())
            .arg("--ready-file")
            .arg(ready_file(user_data_dir))
            .arg("--storage-dir")
            .arg(user_data_dir)
            .arg("--stealth")
            .arg("--quiet");
        if allow_private {
            // 默认放行 127.0.0.1/局域网；--block-private-network 时不传：
            // 由 Obscura 原生 Rust 网络栈在 socket 层兜底（连同防 DNS rebinding）。
            cmd.arg("--allow-private-network");
        }
        for a in filter_obscura_args(extra_args) {
            cmd.arg(a);
        }
        cmd.stdin(Stdio::null()).stdout(Stdio::null());
        let err_path = user_data_dir.join("obscura.stderr.log");
        match std::fs::File::create(&err_path) {
            Ok(f) => {
                cmd.stderr(Stdio::from(f));
            }
            Err(_) => {
                cmd.stderr(Stdio::null());
            }
        }
        cmd
    };
    #[cfg(windows)]
    let _shield = super::HandleShield::new();
    let spawn_one = |breakaway: bool| -> std::io::Result<std::process::Child> {
        let mut cmd = build();
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            let mut flags = 0x0000_0200u32 | 0x0000_0008u32; // NEW_PROCESS_GROUP | DETACHED_PROCESS
            if breakaway {
                flags |= 0x0100_0000u32; // CREATE_BREAKAWAY_FROM_JOB
            }
            cmd.creation_flags(flags);
        }
        #[cfg(not(windows))]
        let _ = breakaway;
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            cmd.process_group(0);
        }
        cmd.spawn()
    };
    let child = match spawn_one(true) {
        Ok(c) => c,
        Err(e) => {
            tracing::debug!("obscura breakaway spawn 失败（{e}），回退普通脱离启动");
            spawn_one(false).map_err(|e2| {
                AbError::kernel(format!("启动 Obscura 失败 {}: {e2}", exe.display()))
            })?
        }
    };
    let pid = child.id();
    tracing::info!(pid, port, exe = %exe.display(), "Obscura 进程已启动（脱离 CLI 生命周期）");
    std::mem::drop(child);
    Ok(pid)
}

/// 读 `obscura.stderr.log` 最后一段（≤400 字符），给启动失败诊断用。
pub fn stderr_tail(user_data_dir: &Path) -> String {
    let path = user_data_dir.join("obscura.stderr.log");
    let text = std::fs::read_to_string(path).unwrap_or_default();
    let t = text.trim();
    if t.is_empty() {
        return String::new();
    }
    let tail: String = t
        .chars()
        .rev()
        .take(400)
        .collect::<String>()
        .chars()
        .rev()
        .collect();
    format!("；stderr: {tail}")
}

/// 等 Obscura 就绪：读 ready 文件 + 探 `/json/version`（墙钟 10s，探测间隔 50ms）。
pub async fn wait_ready(
    requested_port: u16,
    user_data_dir: &Path,
    pid: u32,
) -> Result<(u16, String, Option<VersionInfo>)> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        if pid != 0 && !crate::proc::pid_alive(pid) {
            return Err(AbError::kernel(format!(
                "Obscura 启动后立即退出（检查可执行文件/依赖 DLL/参数）{}",
                stderr_tail(user_data_dir)
            )));
        }
        let (port, ws_path) = match read_ready(user_data_dir) {
            Some(r) => {
                let p = if r.port != 0 { r.port } else { requested_port };
                (p, r.websocket_path)
            }
            None => (requested_port, default_ws_path()),
        };
        if let Ok(info) = super::probe_version(port).await {
            let ws = info
                .web_socket_debugger_url
                .clone()
                .unwrap_or_else(|| format!("ws://127.0.0.1:{port}{ws_path}"));
            return Ok((port, ws, Some(info)));
        }
        if tokio::time::Instant::now() >= deadline {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    Err(AbError::kernel(format!(
        "Obscura 在 10s 内没有就绪（端口 {requested_port}）"
    )))
}

/// 既有 Obscura 内核是否仍活着：pid 存活 + 端口 /json/version ws 匹配。
pub async fn is_alive(pid: u32, port: u16, ws_url: &str) -> bool {
    if pid == 0 || !crate::proc::pid_alive(pid) {
        return false;
    }
    super::is_alive(port, ws_url).await
}

/// 确保有可用的 Obscura 内核（复用既有 / 自动拉起）。与 Chromium 的 `ensure_kernel` 对称。
pub(crate) async fn ensure_kernel(
    existing: Option<&super::ExistingKernel>,
    user_data_dir: &Path,
    taken_ports: &[u16],
    opts: &super::LaunchOptions,
) -> Result<super::RunningKernel> {
    if let Some(ex) = existing {
        if is_alive(ex.pid, ex.port, &ex.ws_url).await {
            let exe = detect_path(opts.obscura_path.as_deref());
            let version = exe
                .as_deref()
                .map(read_version)
                .unwrap_or_else(|| "unknown".to_string());
            return Ok(super::RunningKernel {
                pid: ex.pid,
                port: ex.port,
                ws_url: ex.ws_url.clone(),
                version,
                path: exe.unwrap_or_else(|| PathBuf::from(crate::platform::exe_name("obscura"))),
                kind: super::detect::KernelKind::Obscura,
                reused: true,
            });
        }
        tracing::info!(
            pid = ex.pid,
            port = ex.port,
            "既有 Obscura 内核已失效，执行自动重启"
        );
        super::kill_pid(ex.pid);
        let _ = super::wait_port_released(ex.port).await;
    }
    let exe = detect_path(opts.obscura_path.as_deref()).ok_or_else(|| {
        AbError::kernel(
            "未安装 Obscura 引擎：运行 `reticle engine install obscura` 按需安装，或用 `--engine chromium`"
                .to_string(),
        )
    })?;
    let port = super::pick_port(existing.map(|e| e.port), taken_ports)?;
    let pid = spawn(
        &exe,
        port,
        user_data_dir,
        &opts.extra_args,
        !opts.block_private_network,
    )?;
    let (real_port, ws_url, info) = match wait_ready(port, user_data_dir, pid).await {
        Ok(r) => r,
        Err(e) => {
            super::kill_pid(pid);
            return Err(e);
        }
    };
    let mut version = read_version(&exe);
    if version == "unknown" {
        if let Some(i) = info {
            if let Some(v) = i.web_socket_debugger_url.clone() {
                let _ = v;
            }
            let parsed = i.version_number();
            if !parsed.is_empty() {
                version = parsed;
            }
        }
    }
    tracing::info!(pid, port = real_port, version = %version, kind = "obscura", "内核就绪");
    Ok(super::RunningKernel {
        pid,
        port: real_port,
        ws_url,
        version,
        path: exe,
        kind: super::detect::KernelKind::Obscura,
        reused: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters_chromium_only_flags() {
        // Obscura serve 只认 --proxy / --font-dir / --user-agent / --allow-private-network；
        // --proxy-server= / --block-private-network 在 v0.3.0 实测直接 rc=2 退出，必须过滤。
        let extra = vec![
            "--proxy=http://127.0.0.1:7890".to_string(),
            "--proxy-server=http://127.0.0.1:7890".to_string(),
            "--headless=new".to_string(),
            "--block-private-network".to_string(),
            "--disable-blink-features=AutomationControlled".to_string(),
            "--font-dir=C:/fonts".to_string(),
            "--user-agent".to_string(),
            "Mozilla/5.0".to_string(),
            "about:blank".to_string(),
        ];
        let got = filter_obscura_args(&extra);
        assert_eq!(
            got,
            vec![
                "--proxy=http://127.0.0.1:7890".to_string(),
                "--font-dir=C:/fonts".to_string(),
                "--user-agent".to_string(),
                "Mozilla/5.0".to_string(),
            ]
        );
    }

    #[test]
    fn parses_ready_json_variants() {
        let dir = std::env::temp_dir().join(format!("obscura-ready-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            ready_file(&dir),
            r#"{"pid":123,"host":"127.0.0.1","port":9301,"websocket_path":"/devtools/browser"}"#,
        )
        .unwrap();
        let r = read_ready(&dir).unwrap();
        assert_eq!((r.pid, r.port), (123, 9301));
        assert_eq!(r.websocket_path, "/devtools/browser");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn version_txt_wins_and_strips_prefix() {
        let dir = std::env::temp_dir().join(format!("obscura-ver-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("obscura.exe");
        std::fs::write(&exe, b"stub").unwrap();
        std::fs::write(dir.join("version.txt"), "obscura 0.3.0\n").unwrap();
        assert_eq!(read_version(&exe), "0.3.0");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
