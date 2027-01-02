//! `reticle engine install chromium` / `remove chromium`（0.11.0 Lite-First）。
//!
//! Lite 安装包不再内置 400 MB Chromium 内核：默认驱动系统 Chrome/Edge，需要「自带
//! 一份自己的 Chromium」时按需安装到 `<root>/engines/chromium/`（Google Chrome for
//! Testing 官方 `chrome-win64.zip`）。安装走暂存 → 安全解压 → 验收 → 原子替换，
//! Windows 下自动 icacls 授 AppContainer 读权限（同内置内核的 sandbox 要求）。

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use reticle_core::error::{AbError, Result};
use reticle_core::kernel::detect;
use reticle_core::space::SpaceState;
use serde_json::json;

use super::engine::{
    copy_dir_all, copy_dir_with_confined_symlinks, curl_download, safe_expand_archive,
    wait_pid_exit, TmpGuard,
};
use super::*;

const KGV_URL: &str =
    "https://googlechromelabs.github.io/chrome-for-testing/last-known-good-versions-with-downloads.json";
const CFTP_BASE: &str = "https://storage.googleapis.com/chrome-for-testing-public";

/// 严格校验 `--version` 参数：只允许空、`stable` 或纯 `[0-9]+(\.[0-9]+)*`（防路径穿越/换行注入）。
fn validate_version_arg(raw: &str) -> Result<String> {
    let v = raw.trim();
    if v.is_empty() || v.eq_ignore_ascii_case("stable") {
        return Ok("stable".to_string());
    }
    let clean = v.trim_start_matches('v');
    let ok = !clean.is_empty()
        && clean.len() <= 32
        && clean
            .split('.')
            .all(|seg| !seg.is_empty() && seg.bytes().all(|b| b.is_ascii_digit()));
    if !ok {
        return Err(AbError::BadArg(format!(
            "非法的 Chromium 版本号: {raw:?}（示例：stable 或 140.0.7339.80）"
        )));
    }
    Ok(clean.to_string())
}

/// 从版本输出串里抽第一个 `x.y.z` 形态版本号（用于 `--url` 未传 `--version` 时写合法 `version.txt`）。
fn extract_numeric_version(text: &str) -> Option<String> {
    text.split_whitespace().find_map(|tok| {
        let t = tok.trim_matches(|c: char| !c.is_ascii_digit() && c != '.');
        if t.contains('.')
            && t.len() <= 32
            && t.split('.')
                .all(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
        {
            Some(t.to_string())
        } else {
            None
        }
    })
}

/// 在解压目录里找平台对应的 chrome 可执行文件（根目录或一层子目录）。
fn find_chrome_exe(dir: &Path) -> Option<PathBuf> {
    let rels: &[&str] = if cfg!(windows) {
        &["chrome.exe", "chrome-win64/chrome.exe"]
    } else if cfg!(target_os = "macos") {
        &[
            "Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing",
            "chrome-mac-arm64/Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing",
            "chrome-mac-x64/Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing",
            "chrome",
        ]
    } else {
        &["chrome", "chrome-linux64/chrome"]
    };
    for rel in rels {
        let p = dir.join(rel);
        if p.is_file() {
            return Some(p);
        }
    }
    let bin = reticle_core::platform::exe_name("chrome");
    for e in std::fs::read_dir(dir).ok()?.flatten() {
        let p = e.path();
        if p.is_dir() {
            let c = p.join(&bin);
            if c.is_file() {
                return Some(c);
            }
        }
    }
    None
}

/// 拉官方「最后已知稳定版」元数据：返回 (版本号, 当前平台 zip URL)。
fn stable_metadata(tmp_root: &Path) -> Result<(String, String)> {
    let meta_path = tmp_root.join("kgv.json");
    curl_download(KGV_URL, &meta_path)?;
    let text = std::fs::read_to_string(&meta_path)
        .map_err(|e| AbError::Other(format!("读 KGV 元数据失败: {e}")))?;
    let v: serde_json::Value = serde_json::from_str(&text)
        .map_err(|e| AbError::Other(format!("KGV JSON 解析失败: {e}")))?;
    let stable = &v["channels"]["Stable"];
    let version = validate_version_arg(
        stable["version"]
            .as_str()
            .ok_or_else(|| AbError::Other("KGV 元数据缺 channels.Stable.version".to_string()))?,
    )?;
    let plat = reticle_core::platform::chrome_for_testing_platform();
    let url = stable["downloads"]["chrome"]
        .as_array()
        .and_then(|a| {
            a.iter()
                .find(|d| d["platform"].as_str() == Some(plat))
                .and_then(|d| d["url"].as_str())
                .map(str::to_string)
        })
        .ok_or_else(|| AbError::Other(format!("KGV 元数据里找不到 chrome {plat} 下载地址")))?;
    if !url.starts_with("https://storage.googleapis.com/") {
        return Err(AbError::Other(format!(
            "KGV 返回了非官方存储域下载地址（拒绝）: {url}"
        )));
    }
    Ok((version, url))
}

/// 给目录授 AppContainer「ALL RESTRICTED APPLICATION PACKAGES」读执行权限（仅 Windows sandbox 需要）。
fn grant_appcontainer(dir: &Path) -> bool {
    #[cfg(windows)]
    {
        let out = std::process::Command::new("icacls")
            .arg(dir)
            .args(["/grant", "*S-1-15-2-1:(OI)(CI)(RX)", "/T", "/Q"])
            .output();
        matches!(out, Ok(o) if o.status.success())
    }
    #[cfg(not(windows))]
    {
        let _ = dir;
        true
    }
}

/// 零进程读取 PE `FileVersion`（仅 Windows；非 Windows 返回空，走 `--version` 验收）。
fn pe_file_version(exe: &Path) -> String {
    #[cfg(windows)]
    {
        std::process::Command::new("powershell")
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "(Get-Item -LiteralPath $env:RETICLE_EXE).VersionInfo.FileVersion",
            ])
            .env("RETICLE_EXE", exe)
            .output()
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
            .unwrap_or_default()
    }
    #[cfg(not(windows))]
    {
        let _ = exe;
        String::new()
    }
}

/// 实跑 `--version` 验收（仅在 PE FileVersion 为空时启用，例如 stub 测试二进制）：
/// stdout/stderr 重定向到临时文件彻底避免管道死锁和孙进程继承挂起，超时杀整棵进程树。
fn probe_version_output(exe: &Path, tmp_root: &Path) -> String {
    let out_file = tmp_root.join("chrome-ver.out");
    let udd = tmp_root.join("probe-udd");
    let _ = std::fs::create_dir_all(&udd);
    let Ok(f_out) = std::fs::File::create(&out_file) else {
        return String::new();
    };
    let Ok(f_err) = f_out.try_clone() else {
        return String::new();
    };
    let Ok(mut child) = std::process::Command::new(exe)
        .arg("--version")
        .arg(format!("--user-data-dir={}", udd.display()))
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::from(f_out))
        .stderr(std::process::Stdio::from(f_err))
        .spawn()
    else {
        return String::new();
    };
    let pid = child.id();
    let started = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) => {
                if started.elapsed() > Duration::from_secs(8) {
                    reticle_core::kernel::kill_pid(pid);
                    wait_pid_exit(pid, Duration::from_secs(2));
                    let _ = child.wait();
                    break;
                }
                std::thread::sleep(Duration::from_millis(80));
            }
            Err(_) => break,
        }
    }
    wait_pid_exit(pid, Duration::from_secs(1));
    std::fs::read_to_string(&out_file)
        .unwrap_or_default()
        .lines()
        .next()
        .unwrap_or("")
        .trim()
        .to_string()
}

pub(crate) async fn install(ctx: &Ctx, version: &str, url: Option<&str>) -> Result<u8> {
    let validated_ver = validate_version_arg(version)?;
    let dir = detect::chromium_engine_dir();
    let engines_root = reticle_core::paths::root_dir().join("engines");
    let tmp_root = engines_root.join(format!(".tmp-install-chromium-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp_root);
    let _tmp_guard = TmpGuard::new(tmp_root.clone());
    std::fs::create_dir_all(&tmp_root)
        .map_err(|e| AbError::Other(format!("创建临时目录失败: {e}")))?;
    let plat = reticle_core::platform::chrome_for_testing_platform();
    let zip_path = tmp_root.join(format!("chrome-{plat}.zip"));
    let (clean_ver, zip_source, official) = match url {
        Some(u) if u.starts_with("http://") || u.starts_with("https://") => {
            curl_download(u, &zip_path)?;
            (validated_ver, u.to_string(), false)
        }
        Some(p) => {
            let src = Path::new(p);
            if !src.is_file() {
                return Err(AbError::BadArg(format!("--url 本地文件不存在: {p}")));
            }
            std::fs::copy(src, &zip_path)
                .map_err(|e| AbError::Other(format!("复制 zip 失败: {e}")))?;
            (validated_ver, p.to_string(), false)
        }
        None => {
            let (ver, dl) = if validated_ver == "stable" {
                stable_metadata(&tmp_root)?
            } else {
                (
                    validated_ver.clone(),
                    format!("{CFTP_BASE}/{validated_ver}/{plat}/chrome-{plat}.zip"),
                )
            };
            curl_download(&dl, &zip_path)?;
            (ver, dl, true)
        }
    };
    let bytes = std::fs::metadata(&zip_path).map(|m| m.len()).unwrap_or(0);
    let extract = tmp_root.join("x");
    let mac_bundle_mode = cfg!(target_os = "macos");
    safe_expand_archive(&zip_path, &extract, mac_bundle_mode)?;
    let exe = find_chrome_exe(&extract)
        .ok_or_else(|| AbError::Other("解压包里找不到 chrome 可执行文件".to_string()))?;
    // macOS 官方 Chrome for Testing 位于 `.../Google Chrome for Testing.app/Contents/MacOS/...`：
    // 必须整棵 `.app` bundle 落盘到 `engines/chromium/<AppName>.app/`，不能只拷 `Contents/MacOS`。
    let app_bundle = exe.ancestors().find(|p| {
        p.extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("app"))
    });
    let (src_dir, exe_rel) = if let Some(app_dir) = app_bundle {
        let parent = app_dir.parent().unwrap_or(&extract).to_path_buf();
        let rel = exe
            .strip_prefix(&parent)
            .map(PathBuf::from)
            .unwrap_or_else(|_| PathBuf::from(exe.file_name().unwrap_or_default()));
        (parent, rel)
    } else {
        let parent = exe.parent().unwrap_or(&extract).to_path_buf();
        let rel = exe
            .file_name()
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(reticle_core::platform::exe_name("chrome")));
        (parent, rel)
    };
    let stage_dir = engines_root.join(format!(".chromium-stage-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&stage_dir);
    let mut stage_guard = TmpGuard::new(stage_dir.clone());
    if mac_bundle_mode {
        copy_dir_with_confined_symlinks(&src_dir, &stage_dir)?;
    } else {
        copy_dir_all(&src_dir, &stage_dir)?;
    }
    let granted = grant_appcontainer(&stage_dir);
    let staged_exe = stage_dir.join(&exe_rel);
    reticle_core::platform::make_executable(&staged_exe);

    // 优先零进程读取 PE FileVersion（真 Chrome 在 Windows 上直接 --version 可能起进程锁目录）；
    // PE FileVersion 为空时（例如测试 stub 二进制）再走文件重定向 `--version` 验收。
    let pe_ver = pe_file_version(&staged_exe);
    let ver_line = if pe_ver.is_empty() {
        probe_version_output(&staged_exe, &tmp_root)
    } else {
        format!("Chromium {pe_ver}")
    };
    let ok = !pe_ver.is_empty() || ver_line.to_lowercase().contains("chrom");
    if !ok {
        return Err(AbError::Other(format!(
            "安装后验收失败（chrome --version 输出异常: {ver_line:?}；PE FileVersion 空）"
        )));
    }
    let display_ver = if clean_ver != "stable" {
        clean_ver.clone()
    } else {
        extract_numeric_version(&pe_ver)
            .or_else(|| extract_numeric_version(&ver_line))
            .unwrap_or_else(|| "custom".to_string())
    };
    std::fs::write(
        stage_dir.join("version.txt"),
        format!("chromium {display_ver}\n"),
    )
    .map_err(|e| AbError::Other(format!("写 version.txt 失败: {e}")))?;

    let old_backup = engines_root.join(format!(".chromium-old-{}", std::process::id()));
    let had_old = dir.exists();
    if had_old {
        std::fs::rename(&dir, &old_backup)
            .map_err(|e| AbError::Other(format!("备份旧引擎失败: {e}")))?;
    }
    if let Err(e) = std::fs::rename(&stage_dir, &dir) {
        if had_old {
            let _ = std::fs::rename(&old_backup, &dir);
        }
        return Err(AbError::Other(format!("替换引擎目录失败: {e}")));
    }
    stage_guard.disarm();
    if had_old {
        let _ = std::fs::remove_dir_all(&old_backup);
    }
    let _ = grant_appcontainer(&dir);
    let installed_exe = dir.join(&exe_rel);
    if ctx.json {
        ctx.emit_json(&json!({
            "ok": true, "engine": "chromium", "version": display_ver,
            "version_output": ver_line, "path": installed_exe.display().to_string(),
            "bytes": bytes, "zip": zip_source, "official": official, "verified": false,
            "icacls": granted, "version_txt": dir.join("version.txt").display().to_string(),
        }));
    } else {
        println!(
            "已安装 Chromium {display_ver} → {}（{bytes} B，{}）\n  {}\n  引擎目录: {}（AppContainer 授权: {}）",
            installed_exe.display(),
            if official { "官方 Chrome for Testing（HTTPS）" } else { "自定义包（未校验）" },
            ver_line,
            dir.display(),
            if granted { "已授予" } else { "icacls 未成功（可手动执行 AppContainer 授权）" }
        );
    }
    Ok(0)
}

pub(crate) async fn remove(ctx: &Ctx, yes: bool) -> Result<u8> {
    let dir = detect::chromium_engine_dir();
    let dir_prefix = format!(
        "{}/",
        dir.display()
            .to_string()
            .replace('\\', "/")
            .trim_end_matches('/')
            .to_ascii_lowercase()
    );
    let running: Vec<SpaceState> = SpaceState::list_all()
        .into_iter()
        .filter(|s| {
            !s.is_attached()
                && s.kernel_kind == "chrome"
                && s.kernel_path
                    .replace('\\', "/")
                    .to_ascii_lowercase()
                    .starts_with(&dir_prefix)
        })
        .collect();
    if !running.is_empty() && !yes {
        let names: Vec<&str> = running.iter().map(|s| s.name.as_str()).collect();
        return Err(AbError::BadArg(format!(
            "有 {} 个正在用自装 Chromium 引擎的 Space（{}）会被一起停掉；确认请加 --yes",
            running.len(),
            names.join(", ")
        )));
    }
    for s in &running {
        crate::remote::space_close(&s.name).await;
        reticle_core::kernel::kill_pid(s.pid);
        wait_pid_exit(s.pid, Duration::from_secs(3));
        let _ = std::fs::remove_file(SpaceState::path_for(&s.name));
    }
    let removed = dir.exists();
    if removed {
        std::fs::remove_dir_all(&dir)
            .map_err(|e| AbError::Other(format!("删除 {} 失败: {e}", dir.display())))?;
    }
    let system_chrome = detect::candidates()
        .into_iter()
        .filter(|(k, _)| *k == detect::KernelKind::Chrome)
        .map(|(_, p)| p)
        .find(|p| {
            p.is_file()
                && !p
                    .display()
                    .to_string()
                    .replace('\\', "/")
                    .to_ascii_lowercase()
                    .starts_with(&dir_prefix)
        })
        .map(|p| p.display().to_string());
    if ctx.json {
        ctx.emit_json(&json!({
            "ok": true, "engine": "chromium", "removed": removed,
            "stopped_spaces": running.len(),
            "external_path": if removed { None } else { system_chrome.clone() },
            "note": "系统 Chrome/Edge 不在卸载范围",
        }));
    } else if removed {
        println!(
            "已卸载自装 Chromium 引擎（{}），停止 {} 个 Space（系统 Chrome/Edge 未动）",
            dir.display(),
            running.len()
        );
    } else if let Some(p) = system_chrome {
        println!("引擎目录里没有自装 Chromium；系统 Chrome 仍在：{p}（不归 engine remove 管）");
    } else {
        println!("自装 Chromium 引擎未安装，无需卸载");
    }
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::{extract_numeric_version, validate_version_arg};

    #[test]
    fn rejects_traversal_and_newlines_in_version() {
        assert_eq!(validate_version_arg("stable").unwrap(), "stable");
        assert_eq!(
            validate_version_arg("v140.0.7339.80").unwrap(),
            "140.0.7339.80"
        );
        assert!(validate_version_arg("140/../../evil").is_err());
        assert!(validate_version_arg("140.0\nEvil").is_err());
        assert!(validate_version_arg("140..1").is_err());
    }

    #[test]
    fn extracts_numeric_version_for_custom_zip() {
        assert_eq!(
            extract_numeric_version("Chromium 999.0.0.0 (reticle test stub)").as_deref(),
            Some("999.0.0.0")
        );
        assert_eq!(extract_numeric_version("no-ver"), None);
    }
}
