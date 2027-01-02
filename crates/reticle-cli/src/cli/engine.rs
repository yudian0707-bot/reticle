//! `reticle engine`：引擎管理（list / install|remove obscura|chromium）与全局引擎参数（0.10.0；chromium 0.11.0）。

use clap::{Args, Subcommand};
use reticle_core::error::{AbError, Result};
use reticle_core::kernel::detect::{self, KernelKind};
use reticle_core::kernel::engine as eng;
use reticle_core::kernel::obscura;
use reticle_core::kernel::LaunchOptions;
use reticle_core::space::SpaceState;
use serde_json::json;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::time::Duration;

pub(crate) use super::engine_io::{
    copy_dir_all, copy_dir_with_confined_symlinks, curl_download, safe_expand_archive,
    safe_expand_zip, wait_pid_exit, TmpGuard,
};
use super::*;

/// 全局引擎参数（`--engine` / `--obscura`）。
#[derive(Debug, Clone, Default, Args)]
pub struct EngineOpts {
    /// 引擎选择：chromium | obscura | auto（默认 chromium；已用 Obscura 的 Space 自动沿用）
    #[arg(long, global = true, value_name = "ENGINE", help_heading = "全局参数")]
    pub engine: Option<String>,
    /// 显式指定 obscura.exe 路径
    #[arg(
        long,
        global = true,
        value_name = "PATH",
        help_heading = "高级/内核参数"
    )]
    pub obscura: Option<PathBuf>,
}

/// `reticle engine` 子命令动作。
#[derive(Debug, Subcommand)]
pub enum EngineAction {
    /// 列出本机可用引擎（Chromium / Edge / Obscura）与能力摘要
    List,
    /// 安装引擎（obscura | chromium）
    Install {
        /// 引擎名（obscura | chromium）
        name: String,
        /// 版本：obscura 默认 v0.3.0；chromium 默认 stable（Chrome for Testing）或具体版本号
        #[arg(long)]
        version: Option<String>,
        /// 变体（仅 obscura）：stealth | standard | no-render-stealth
        #[arg(long, default_value = "stealth")]
        variant: String,
        /// 自定义 zip 包（http(s) URL 或本地路径；离线 / 测试用）
        #[arg(long, value_name = "URL|PATH")]
        url: Option<String>,
    },
    /// 卸载引擎（先停掉运行中的对应 Space；chromium 只卸自装引擎，不碰系统 Chrome/Edge）
    Remove {
        /// 引擎名（obscura | chromium）
        name: String,
        /// 直接删除，不再确认
        #[arg(long)]
        yes: bool,
    },
}

/// 把全局 `--engine` / `--obscura`（或 RETICLE_ENGINE）写进 LaunchOptions。
pub(crate) fn apply_engine_opts(launch: &mut LaunchOptions, opts: &EngineOpts) -> Result<()> {
    let raw = opts.engine.clone().or_else(|| {
        std::env::var("RETICLE_ENGINE")
            .ok()
            .filter(|v| !v.trim().is_empty())
    });
    if let Some(text) = raw {
        launch.engine = eng::EngineChoice::parse(&text)?;
        launch.engine_explicit = true;
    }
    if let Some(p) = &opts.obscura {
        launch.obscura_path = Some(p.clone());
    }
    Ok(())
}

fn first_of_kind(kind: KernelKind) -> Option<PathBuf> {
    detect::candidates()
        .into_iter()
        .filter(|(k, _)| *k == kind)
        .map(|(_, p)| p)
        .find(|p| p.is_file())
}

/// 引擎管理入口：`reticle engine list|install|remove`。
pub(crate) async fn engine_cmd(ctx: &Ctx, action: EngineAction) -> Result<u8> {
    match action {
        EngineAction::List => engine_list(ctx),
        EngineAction::Install {
            name,
            version,
            variant,
            url,
        } => {
            if name.eq_ignore_ascii_case("chromium") || name.eq_ignore_ascii_case("chrome") {
                if variant != "stealth" {
                    return Err(AbError::BadArg("--variant 只适用于 obscura".to_string()));
                }
                super::engine_chromium::install(
                    ctx,
                    version.as_deref().unwrap_or("stable"),
                    url.as_deref(),
                )
                .await
            } else if name.eq_ignore_ascii_case("obscura") {
                engine_install(
                    ctx,
                    &name,
                    version.as_deref().unwrap_or("v0.3.0"),
                    &variant,
                    url.as_deref(),
                )
                .await
            } else {
                Err(AbError::BadArg(format!(
                    "暂不支持安装引擎 `{name}`（可选：obscura | chromium）"
                )))
            }
        }
        EngineAction::Remove { name, yes } => {
            if name.eq_ignore_ascii_case("chromium") || name.eq_ignore_ascii_case("chrome") {
                super::engine_chromium::remove(ctx, yes).await
            } else if name.eq_ignore_ascii_case("obscura") {
                engine_remove(ctx, &name, yes).await
            } else {
                Err(AbError::BadArg(format!(
                    "暂不支持卸载引擎 `{name}`（可选：obscura | chromium）"
                )))
            }
        }
    }
}

fn engine_list(ctx: &Ctx) -> Result<u8> {
    let mut rows = Vec::new();
    for (name, kind) in [("chrome", KernelKind::Chrome), ("edge", KernelKind::Edge)] {
        let path = first_of_kind(kind);
        let version = path
            .as_deref()
            .map(detect::read_version)
            .unwrap_or_default();
        let caps = eng::caps_for(kind);
        rows.push((name, path, version, caps));
    }
    let ob_path = obscura::detect_path(ctx.launch.obscura_path.as_deref());
    let ob_ver = ob_path
        .as_deref()
        .map(obscura::read_version)
        .unwrap_or_default();
    rows.push((
        "obscura",
        ob_path,
        ob_ver,
        eng::caps_for(KernelKind::Obscura),
    ));

    if ctx.json {
        let engines: Vec<serde_json::Value> = rows
            .iter()
            .map(|(name, path, version, caps)| {
                json!({
                    "engine": name,
                    "installed": path.is_some(),
                    "version": if path.is_some() { version.clone() } else { String::new() },
                    "path": path.as_ref().map(|p| p.display().to_string()),
                    "caps": caps,
                })
            })
            .collect();
        ctx.emit_json(&json!({"ok": true, "engines": engines}));
        return Ok(0);
    }
    println!("{:<9} {:<9} {:<14} PATH", "ENGINE", "STATUS", "VERSION");
    for (name, path, version, caps) in &rows {
        let status = if path.is_some() {
            "installed"
        } else {
            "missing"
        };
        println!(
            "{:<9} {:<9} {:<14} {}",
            name,
            status,
            if version.is_empty() { "-" } else { version },
            path.as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| {
                    if *name == "obscura" {
                        format!(
                            "(cold start {}, install: reticle engine install obscura)",
                            caps.cold_start_tier
                        )
                    } else if *name == "chrome" {
                        "(system Chrome not found; install: reticle engine install chromium)"
                            .to_string()
                    } else {
                        "(system Edge not found)".to_string()
                    }
                })
        );
        if *name == "obscura" {
            println!(
                "           caps: isolated_world={} system_info_pid={} attach={} screencast={} overlay={}",
                caps.true_isolated_world, caps.system_info_pid, caps.attach_supported, caps.screencast_supported, caps.overlay_supported
            );
        }
    }
    Ok(0)
}

fn sha256_file(path: &Path) -> Result<String> {
    let mut f = std::fs::File::open(path)
        .map_err(|e| AbError::Other(format!("打开 {} 失败: {e}", path.display())))?;
    let mut h = Sha256::new();
    std::io::copy(&mut f, &mut h)
        .map_err(|e| AbError::Other(format!("读 {} 失败: {e}", path.display())))?;
    Ok(format!("{:x}", h.finalize()))
}

/// 从 SHA256SUMS 文本里找 `zip_name` 的 64-hex 哈希。
fn find_sum(text: &str, zip_name: &str) -> Option<String> {
    for line in text.lines() {
        let l = line.trim();
        if l.is_empty() {
            continue;
        }
        let toks: Vec<&str> = l.split_whitespace().collect();
        for t in &toks {
            let name = t.trim_start_matches('*');
            if name.eq_ignore_ascii_case(zip_name)
                && toks
                    .iter()
                    .any(|x| x.len() == 64 && x.chars().all(|c| c.is_ascii_hexdigit()))
            {
                return toks
                    .iter()
                    .find(|x| x.len() == 64 && x.chars().all(|c| c.is_ascii_hexdigit()))
                    .map(|x| x.to_ascii_lowercase());
            }
        }
    }
    None
}

/// 找解压目录里的 obscura 可执行文件（自身或一层子目录内）。
fn find_obscura_exe(dir: &Path) -> Option<PathBuf> {
    let bin = reticle_core::platform::exe_name("obscura");
    let direct = dir.join(&bin);
    if direct.is_file() {
        return Some(direct);
    }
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

async fn engine_install(
    ctx: &Ctx,
    name: &str,
    version: &str,
    variant: &str,
    url: Option<&str>,
) -> Result<u8> {
    if !name.eq_ignore_ascii_case("obscura") {
        return Err(AbError::BadArg(format!(
            "暂不支持安装引擎 `{name}`（目前只支持 obscura）"
        )));
    }
    if !matches!(variant, "stealth" | "standard" | "no-render-stealth") {
        return Err(AbError::BadArg(format!(
            "--variant 只支持 stealth | standard | no-render-stealth，收到: {variant}"
        )));
    }
    let ver_trimmed = version.trim();
    if ver_trimmed.is_empty()
        || ver_trimmed.len() > 32
        || !ver_trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-' || b == b'_')
    {
        return Err(AbError::BadArg(format!(
            "非法的 Obscura 版本号: {version:?}"
        )));
    }
    let dir = obscura::engine_dir();
    let engines_root = reticle_core::paths::root_dir().join("engines");
    let tmp_root = engines_root.join(format!(".tmp-install-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp_root);
    let _tmp_guard = TmpGuard::new(tmp_root.clone());
    std::fs::create_dir_all(&tmp_root)
        .map_err(|e| AbError::Other(format!("创建临时目录失败: {e}")))?;
    let zip_name = reticle_core::platform::obscura_asset_name(variant);
    let zip_path = tmp_root.join(&zip_name);
    let official = url.is_none();
    let zip_source = match url {
        Some(u) if u.starts_with("http://") || u.starts_with("https://") => {
            curl_download(u, &zip_path)?;
            u.to_string()
        }
        Some(p) => {
            let src = Path::new(p);
            if !src.is_file() {
                return Err(AbError::BadArg(format!("--url 本地文件不存在: {p}")));
            }
            std::fs::copy(src, &zip_path)
                .map_err(|e| AbError::Other(format!("复制 zip 失败: {e}")))?;
            p.to_string()
        }
        None => {
            let base =
                format!("https://github.com/h4ckf0r0day/obscura/releases/download/{version}");
            let url = format!("{base}/{zip_name}");
            curl_download(&url, &zip_path)?;
            let sums_path = tmp_root.join("SHA256SUMS");
            curl_download(&format!("{base}/SHA256SUMS"), &sums_path)?;
            let sums = std::fs::read_to_string(&sums_path)
                .map_err(|e| AbError::Other(format!("读 SHA256SUMS 失败: {e}")))?;
            let want = find_sum(&sums, &zip_name).ok_or_else(|| {
                AbError::Other(format!("SHA256SUMS 里找不到 {zip_name} 的校验值，拒绝安装"))
            })?;
            let got = sha256_file(&zip_path)?;
            if got != want {
                return Err(AbError::Other(format!(
                    "SHA-256 校验失败（拒绝落盘）：got {got} want {want}"
                )));
            }
            url
        }
    };
    let bytes = std::fs::metadata(&zip_path).map(|m| m.len()).unwrap_or(0);
    let extract = tmp_root.join("x");
    safe_expand_zip(&zip_path, &extract)?;
    let exe = find_obscura_exe(&extract)
        .ok_or_else(|| AbError::Other("解压包里找不到 obscura.exe".to_string()))?;
    let src_dir = exe.parent().unwrap_or(&extract).to_path_buf();
    let clean_ver = version.trim_start_matches('v');
    let stage_dir = engines_root.join(format!(".obscura-stage-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&stage_dir);
    let mut stage_guard = TmpGuard::new(stage_dir.clone());
    copy_dir_all(&src_dir, &stage_dir)?;
    std::fs::write(
        stage_dir.join("version.txt"),
        format!("obscura {clean_ver}\n"),
    )
    .map_err(|e| AbError::Other(format!("写 version.txt 失败: {e}")))?;
    let bin = reticle_core::platform::exe_name("obscura");
    let staged_exe = stage_dir.join(&bin);
    reticle_core::platform::make_executable(&staged_exe);
    let ver_out = std::process::Command::new(&staged_exe)
        .arg("--version")
        .output()
        .map_err(|e| AbError::Other(format!("运行 obscura --version 失败: {e}")))?;
    let ver_line = String::from_utf8_lossy(&ver_out.stdout)
        .lines()
        .next()
        .unwrap_or("")
        .trim()
        .to_string();
    if !ver_line.to_lowercase().contains("obscura") {
        return Err(AbError::Other(format!(
            "安装后验收失败（obscura --version 输出异常）: {ver_line}"
        )));
    }
    let old_backup = engines_root.join(format!(".obscura-old-{}", std::process::id()));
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
    let installed_exe = dir.join(&bin);
    if ctx.json {
        ctx.emit_json(&json!({
            "ok": true, "engine": "obscura", "version": clean_ver,
            "version_output": ver_line, "path": installed_exe.display().to_string(),
            "bytes": bytes, "zip": zip_source, "verified": official,
        }));
    } else {
        println!(
            "已安装 Obscura {clean_ver} → {}（{bytes} B，{}）\n  {}",
            installed_exe.display(),
            if official {
                "SHA256SUMS 校验通过"
            } else {
                "自定义包（未校验）"
            },
            ver_line
        );
    }
    Ok(0)
}

async fn engine_remove(ctx: &Ctx, name: &str, yes: bool) -> Result<u8> {
    if !name.eq_ignore_ascii_case("obscura") {
        return Err(AbError::BadArg(format!(
            "暂不支持卸载引擎 `{name}`（目前只支持 obscura）"
        )));
    }
    let running: Vec<SpaceState> = SpaceState::list_all()
        .into_iter()
        .filter(|s| s.kernel_kind == "obscura")
        .collect();
    if !running.is_empty() && !yes {
        let names: Vec<&str> = running.iter().map(|s| s.name.as_str()).collect();
        return Err(AbError::BadArg(format!(
            "有 {} 个运行中的 Obscura Space（{}）会被一起停掉；确认请加 --yes",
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
    let dir = obscura::engine_dir();
    let removed = dir.exists();
    if removed {
        std::fs::remove_dir_all(&dir)
            .map_err(|e| AbError::Other(format!("删除 {} 失败: {e}", dir.display())))?;
    }
    let external = if removed {
        None
    } else {
        obscura::detect_path(None).map(|p| p.display().to_string())
    };
    if ctx.json {
        ctx.emit_json(&json!({
            "ok": true, "engine": "obscura", "removed": removed,
            "stopped_spaces": running.len(), "external_path": external,
        }));
    } else if removed {
        println!(
            "已卸载 Obscura（{}），停止 {} 个 Space",
            dir.display(),
            running.len()
        );
    } else if let Some(p) = external {
        println!("引擎目录里没有 Obscura，但检测到另一份副本：{p}（未删除，请手动移除）");
    } else {
        println!("Obscura 未安装，无需卸载");
    }
    Ok(0)
}
