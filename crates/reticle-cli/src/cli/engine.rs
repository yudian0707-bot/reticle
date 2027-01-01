//! `reticle engine`：引擎管理（list / install obscura / remove obscura）与全局引擎参数（0.10.0）。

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

use super::*;

/// 全局引擎参数（`--engine` / `--obscura`）。
#[derive(Debug, Clone, Default, Args)]
pub struct EngineOpts {
    /// 引擎选择：chromium | obscura | auto（默认 chromium；已用 Obscura 的 Space 自动沿用）
    #[arg(long, global = true, value_name = "ENGINE", help_heading = "全局参数")]
    pub engine: Option<String>,
    /// 显式指定 obscura.exe 路径
    #[arg(long, global = true, value_name = "PATH", help_heading = "全局参数")]
    pub obscura: Option<PathBuf>,
}

/// `reticle engine` 子命令动作。
#[derive(Debug, Subcommand)]
pub enum EngineAction {
    /// 列出本机可用引擎（Chromium / Edge / Obscura）与能力摘要
    List,
    /// 安装引擎（目前支持 obscura）
    Install {
        /// 引擎名（obscura）
        name: String,
        /// 版本 tag（默认 v0.3.0）
        #[arg(long, default_value = "v0.3.0")]
        version: String,
        /// 变体：stealth | standard | no-render-stealth
        #[arg(long, default_value = "stealth")]
        variant: String,
        /// 自定义 zip 包（http(s) URL 或本地路径；离线 / 测试用）
        #[arg(long, value_name = "URL|PATH")]
        url: Option<String>,
    },
    /// 卸载引擎（先停掉运行中的对应 Space）
    Remove {
        /// 引擎名（obscura）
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
        } => engine_install(ctx, &name, &version, &variant, url.as_deref()).await,
        EngineAction::Remove { name, yes } => engine_remove(ctx, &name, yes).await,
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
                .unwrap_or_else(|| format!(
                    "(cold start {}, install: reticle engine install obscura)",
                    caps.cold_start_tier
                ))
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

fn curl_download(url: &str, dest: &Path) -> Result<()> {
    let st = std::process::Command::new("curl.exe")
        .args([
            "-L",
            "--fail",
            "--silent",
            "--show-error",
            "--retry",
            "2",
            "-o",
        ])
        .arg(dest)
        .arg(url)
        .output()
        .map_err(|e| AbError::Other(format!("调用 curl 失败: {e}")))?;
    if !st.status.success() {
        let err = String::from_utf8_lossy(&st.stderr);
        return Err(AbError::Other(format!(
            "下载失败 {url}: {}",
            err.trim().chars().take(200).collect::<String>()
        )));
    }
    Ok(())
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

/// 找解压目录里的 obscura.exe（自身或一层子目录内）。
fn find_obscura_exe(dir: &Path) -> Option<PathBuf> {
    let direct = dir.join("obscura.exe");
    if direct.is_file() {
        return Some(direct);
    }
    for e in std::fs::read_dir(dir).ok()?.flatten() {
        let p = e.path();
        if p.is_dir() {
            let c = p.join("obscura.exe");
            if c.is_file() {
                return Some(c);
            }
        }
    }
    None
}

fn copy_dir_all(src: &Path, dst: &Path) -> Result<()> {
    std::fs::create_dir_all(dst).map_err(|e| AbError::Other(format!("创建目录失败: {e}")))?;
    for e in std::fs::read_dir(src)
        .map_err(|e| AbError::Other(format!("读目录失败: {e}")))?
        .flatten()
    {
        let p = e.path();
        let t = dst.join(e.file_name());
        if p.is_dir() {
            copy_dir_all(&p, &t)?;
        } else {
            std::fs::copy(&p, &t)
                .map_err(|e| AbError::Other(format!("复制 {} 失败: {e}", p.display())))?;
        }
    }
    Ok(())
}

/// 临时目录守卫：任何提前返回（curl/解压/验收失败）都自动清掉 `.tmp-install-*`。
struct TmpGuard(PathBuf);

impl Drop for TmpGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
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
    let dir = obscura::engine_dir();
    let tmp_root = reticle_core::paths::root_dir()
        .join("engines")
        .join(format!(".tmp-install-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp_root);
    let _tmp_guard = TmpGuard(tmp_root.clone());
    std::fs::create_dir_all(&tmp_root)
        .map_err(|e| AbError::Other(format!("创建临时目录失败: {e}")))?;
    // 官方资产命名：stealth / no-render-stealth 带后缀；standard 无后缀（obscura-x86_64-windows.zip）。
    let zip_name = if variant == "standard" {
        "obscura-x86_64-windows.zip".to_string()
    } else {
        format!("obscura-x86_64-windows-{variant}.zip")
    };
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
                let _ = std::fs::remove_dir_all(&tmp_root);
                return Err(AbError::Other(format!(
                    "SHA-256 校验失败（拒绝落盘）：got {got} want {want}"
                )));
            }
            url
        }
    };
    let bytes = std::fs::metadata(&zip_path).map(|m| m.len()).unwrap_or(0);
    let extract = tmp_root.join("x");
    let ps = format!(
        "Expand-Archive -LiteralPath '{}' -DestinationPath '{}' -Force",
        zip_path.display(),
        extract.display()
    );
    let out = std::process::Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", &ps])
        .output()
        .map_err(|e| AbError::Other(format!("调用 Expand-Archive 失败: {e}")))?;
    if !out.status.success() {
        let _ = std::fs::remove_dir_all(&tmp_root);
        return Err(AbError::Other(format!(
            "解压失败: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        )));
    }
    let exe = find_obscura_exe(&extract)
        .ok_or_else(|| AbError::Other("解压包里找不到 obscura.exe".to_string()))?;
    let src_dir = exe.parent().unwrap_or(&extract).to_path_buf();
    let clean_ver = version.trim_start_matches('v');
    // 先落到暂存目录并验收（--version），成功才替换正式目录；失败不破坏旧安装。
    let engines_root = reticle_core::paths::root_dir().join("engines");
    let stage_dir = engines_root.join(format!(".obscura-stage-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&stage_dir);
    copy_dir_all(&src_dir, &stage_dir)?;
    let vtxt = format!("obscura {clean_ver}");
    std::fs::write(
        stage_dir.join("version.txt"),
        vtxt + "
",
    )
    .map_err(|e| AbError::Other(format!("写 version.txt 失败: {e}")))?;
    let staged_exe = stage_dir.join("obscura.exe");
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
        let _ = std::fs::remove_dir_all(&stage_dir);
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
        let _ = std::fs::remove_dir_all(&stage_dir);
        return Err(AbError::Other(format!("替换引擎目录失败: {e}")));
    }
    if had_old {
        let _ = std::fs::remove_dir_all(&old_backup);
    }
    let installed_exe = dir.join("obscura.exe");
    let _ = std::fs::remove_dir_all(&tmp_root);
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
        let _ = std::fs::remove_file(SpaceState::path_for(&s.name));
    }
    let dir = obscura::engine_dir();
    let removed = dir.exists();
    if removed {
        std::fs::remove_dir_all(&dir)
            .map_err(|e| AbError::Other(format!("删除 {} 失败: {e}", dir.display())))?;
    }
    // 引擎目录之外（Programs reticle 或 PATH）的副本删不掉：如实报路径，不谎报「未安装」。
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
