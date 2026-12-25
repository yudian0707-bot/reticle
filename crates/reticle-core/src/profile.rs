//! `profile launch`（0.6.0）：独立持久化的**真浏览器** + 固定调试端口 + 自动 attach。
//!
//! 与 `connect --auto-connect` 的区别：
//! - 这里用 reticle 自己的 profile 目录（`<RETICLE_HOME>/user-profiles/<name>`），
//!   第一次手工登录后 cookie / 登录态一直在，下次一条命令就能接着用；
//! - 端口固定（默认 9222），Chrome 144+ 不会弹「要允许远程调试吗」——
//!   因为调试口是启动参数开出来的，不是后来连上去的；
//! - 不碰用户真实的 Chrome profile（`docs/spec-s0-s1.md` 的硬约束）。
//!
//! Space 会被标成 `mode=attached`，`space reap` 的 `skip_attached` 会跳过它。

#[cfg(windows)]
use std::os::windows::process::CommandExt;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::attach::{self, AttachOptions, AttachSpec};
use crate::error::{AbError, Result};
use crate::kernel::{self, detect};
use crate::paths;

/// `profile launch` 的结果。
pub struct LaunchReport {
    pub space: String,
    pub profile: String,
    pub profile_dir: String,
    pub pid: u32,
    pub port: u16,
    pub exe: String,
    pub kind: String,
    pub url: String,
    pub attach: attach::AttachReport,
}

impl LaunchReport {
    pub fn to_json(&self) -> Value {
        json!({
            "ok": true,
            "space": self.space,
            "profile": self.profile,
            "dir": self.profile_dir,
            "pid": self.pid,
            "port": self.port,
            "exe": self.exe,
            "kernel": self.kind,
            "url": self.url,
            "mode": "attached",
            "attach": self.attach.to_json(),
        })
    }

    pub fn to_human(&self) -> String {
        let reused = if self.pid == 0 {
            "（复用已在跑的浏览器）"
        } else {
            ""
        };
        format!(
            "profile `{}` 已启动并接管{reused}\n  Space: {}（mode=attached）\n  端口: {}\n  目录: {}\n  页面: {}\n  {}",
            self.profile,
            self.space,
            self.port,
            self.profile_dir,
            self.url,
            self.attach.to_human()
        )
    }
}

/// 启动（或复用）一个持久化 profile 并把它 attach 到 `space`。
pub async fn launch(space: &str, name: &str, port: Option<u16>, url: &str) -> Result<LaunchReport> {
    let name = name.trim();
    if name.is_empty()
        || !name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Err(AbError::BadArg(
            "profile 名只能用字母 / 数字 / - / _，且不能为空".to_string(),
        ));
    }
    let dir = paths::root_dir().join("user-profiles").join(name);
    paths::ensure_dir(&dir)
        .map_err(|e| AbError::other(format!("创建 profile 目录失败 {}: {e}", dir.display())))?;

    let spec = detect::detect_kernel(None)?;
    let port = port.unwrap_or(9222);
    if port == 0 {
        return Err(AbError::BadArg("--port 必须大于 0".to_string()));
    }

    // 已有同端口的浏览器（同一个 profile 上次没关干净）：直接复用并接管。
    let mut pid = 0u32;
    if kernel::probe_version(port).await.is_err() {
        // 用 WMI（`Win32_Process.Create`）起浏览器：
        // - 进程由 WmiPrvSE 创建，**不继承**调用方（bash / reticle）的任何句柄；
        //   直接 Command::spawn / `cmd start` 都会把 MSYS bash 的管道句柄漏给
        //   Chrome 的 crashpad / utility 子进程，导致 `A=$(reticle ...)` 一直等 EOF。
        // - 浏览器窗口照常可见（headful）；我们还能直接拿到 pid。
        let cmdline = format!(
            "\"{}\" --user-data-dir=\"{}\" --remote-debugging-port={} --no-first-run --no-default-browser-check --disable-background-networking \"{}\"",
            spec.path.display(),
            dir.display(),
            port,
            url
        );
        let script = format!(
            "$r = Invoke-CimMethod -ClassName Win32_Process -MethodName Create -Arguments @{{CommandLine='{}'}}; if ($r.ReturnValue -ne 0) {{ Write-Error \"WMI Create failed: $($r.ReturnValue)\" }} else {{ $r.ProcessId }}",
            cmdline.replace("'", "''")
        );
        let output = Command::new("powershell")
            .args(["-NoProfile", "-WindowStyle", "Hidden", "-Command", &script])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .creation_flags(0x0800_0000)
            .output()
            .map_err(|e| AbError::kernel(format!("调用 WMI 启动浏览器失败: {e}")))?;
        let pid_text = String::from_utf8_lossy(&output.stdout).trim().to_string();
        pid = pid_text
            .lines()
            .last()
            .and_then(|l| l.trim().parse::<u32>().ok())
            .unwrap_or(0);
        if !output.status.success() {
            return Err(AbError::kernel(format!(
                "启动浏览器失败: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            )));
        }

        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            if kernel::probe_version(port).await.is_ok() {
                break;
            }
            if Instant::now() >= deadline {
                return Err(AbError::kernel(format!(
                    "浏览器已启动（pid={pid}），但调试端口 {port} 在 20s 内没有就绪"
                )));
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    }

    // attach：固定端口 + 手上有 profile 的登录态，不会再弹授权框。
    let report = attach::attach_space(
        space,
        &AttachSpec::Explicit(port.to_string()),
        &AttachOptions::default(),
    )
    .await?;

    Ok(LaunchReport {
        space: space.to_string(),
        profile: name.to_string(),
        profile_dir: dir.display().to_string(),
        pid,
        port,
        exe: spec.path.display().to_string(),
        kind: spec.kind.as_str().to_string(),
        url: url.to_string(),
        attach: report,
    })
}
