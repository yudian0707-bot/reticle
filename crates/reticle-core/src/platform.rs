//! 跨平台抽象层（0.11.0 Wave 3）：Windows / macOS / Linux 统一入口。
//!
//! 收口所有 OS 差异：数据根目录、可执行文件名后缀、脱离式浏览器启动、
//! 可执行权限、`Chrome for Testing` 与 `Obscura` 下载平台标识。

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::error::{AbError, Result};

/// OS 标准数据根目录（不含 `RETICLE_HOME` 覆盖，调用方先查环境变量）。
///
/// - Windows: `%LOCALAPPDATA%\reticle`
/// - macOS:   `~/Library/Application Support/reticle`
/// - Linux:   `$XDG_DATA_HOME/reticle` 或 `~/.local/share/reticle`
pub fn data_root_dir() -> PathBuf {
    #[cfg(windows)]
    {
        std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir)
            .join("reticle")
    }
    #[cfg(target_os = "macos")]
    {
        std::env::var_os("HOME")
            .map(|h| {
                PathBuf::from(h)
                    .join("Library")
                    .join("Application Support")
                    .join("reticle")
            })
            .unwrap_or_else(|| std::env::temp_dir().join("reticle"))
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        if let Some(xdg) = std::env::var_os("XDG_DATA_HOME").filter(|v| !v.is_empty()) {
            return PathBuf::from(xdg).join("reticle");
        }
        std::env::var_os("HOME")
            .map(|h| {
                PathBuf::from(h)
                    .join(".local")
                    .join("share")
                    .join("reticle")
            })
            .unwrap_or_else(|| std::env::temp_dir().join("reticle"))
    }
}

/// 平台可执行文件名（Windows 追加 `.exe`，Unix 保持原名）。
pub fn exe_name(base: &str) -> String {
    #[cfg(windows)]
    {
        format!("{base}.exe")
    }
    #[cfg(not(windows))]
    {
        base.to_string()
    }
}

/// Unix 赋予 `0o755` 可执行权限；Windows 为空操作。
pub fn make_executable(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Ok(meta) = std::fs::metadata(path) {
            let mut perms = meta.permissions();
            perms.set_mode(perms.mode() | 0o755);
            let _ = std::fs::set_permissions(path, perms);
        }
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
}

/// `Chrome for Testing` 官方平台键（`win64` / `mac-arm64` / `mac-x64` / `linux64`）。
pub fn chrome_for_testing_platform() -> &'static str {
    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    {
        "win64"
    }
    #[cfg(all(target_os = "windows", not(target_arch = "x86_64")))]
    {
        "win32"
    }
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    {
        "mac-arm64"
    }
    #[cfg(all(target_os = "macos", not(target_arch = "aarch64")))]
    {
        "mac-x64"
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        "linux64"
    }
}

/// Obscura 发布资产名（按 OS 与架构）。
pub fn obscura_asset_name(variant: &str) -> String {
    let target = if cfg!(target_os = "windows") {
        "x86_64-windows"
    } else if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        "aarch64-macos"
    } else if cfg!(target_os = "macos") {
        "x86_64-macos"
    } else if cfg!(target_arch = "aarch64") {
        "aarch64-linux"
    } else {
        "x86_64-linux"
    };
    let ext = if cfg!(target_os = "windows") {
        "zip"
    } else {
        "tar.gz"
    };
    if variant == "standard" {
        format!("obscura-{target}.{ext}")
    } else {
        format!("obscura-{target}-{variant}.{ext}")
    }
}

/// 脱离父进程启动持久化 headful 浏览器（`profile launch` / `connect --launch-profile`）。
///
/// - Windows：经 WMI `Win32_Process.Create`，避免 MSYS/bash 管道句柄被 Chrome 孙进程继承导致挂死。
/// - Unix：`Command::spawn` 且三流全部 `Stdio::null()`，直接脱离并返回子进程 pid。
pub fn spawn_detached_browser(
    exe: &Path,
    user_data_dir: &Path,
    port: u16,
    url: &str,
) -> Result<u32> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let cmdline = format!(
            "\"{}\" --user-data-dir=\"{}\" --remote-debugging-port={} --no-first-run --no-default-browser-check --disable-background-networking \"{}\"",
            exe.display(),
            user_data_dir.display(),
            port,
            url
        );
        let script = format!(
            "$r = Invoke-CimMethod -ClassName Win32_Process -MethodName Create -Arguments @{{CommandLine='{}'}}; if ($r.ReturnValue -ne 0) {{ Write-Error \"WMI Create failed: $($r.ReturnValue)\" }} else {{ $r.ProcessId }}",
            cmdline.replace('\'', "''")
        );
        let output = Command::new("powershell")
            .args(["-NoProfile", "-WindowStyle", "Hidden", "-Command", &script])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .creation_flags(0x0800_0000)
            .output()
            .map_err(|e| AbError::kernel(format!("调用 WMI 启动浏览器失败: {e}")))?;
        if !output.status.success() {
            return Err(AbError::kernel(format!(
                "启动浏览器失败: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            )));
        }
        let pid_text = String::from_utf8_lossy(&output.stdout).trim().to_string();
        let pid = pid_text
            .lines()
            .last()
            .and_then(|l| l.trim().parse::<u32>().ok())
            .unwrap_or(0);
        Ok(pid)
    }

    #[cfg(not(windows))]
    {
        let mut cmd = Command::new(exe);
        cmd.arg(format!("--user-data-dir={}", user_data_dir.display()))
            .arg(format!("--remote-debugging-port={port}"))
            .arg("--no-first-run")
            .arg("--no-default-browser-check")
            .arg("--disable-background-networking")
            .arg(url)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            cmd.process_group(0);
        }
        let child = cmd
            .spawn()
            .map_err(|e| AbError::kernel(format!("启动浏览器失败 {}: {e}", exe.display())))?;
        let pid = child.id();
        std::mem::drop(child);
        Ok(pid)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn platform_helpers_return_non_empty_values() {
        assert!(!chrome_for_testing_platform().is_empty());
        assert!(obscura_asset_name("stealth").contains("stealth"));
        assert!(!obscura_asset_name("standard").contains("stealth"));
        assert!(data_root_dir().ends_with("reticle"));
        assert!(exe_name("chrome").starts_with("chrome"));
    }
}
