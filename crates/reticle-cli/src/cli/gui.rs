//! `reticle gui`（0.8.0）：一键拉起同目录的 `reticle-gui.exe` 图形控制台。
//!
//! 查找顺序：`RETICLE_GUI_BIN` → 当前 exe 同目录的 `reticle-gui.exe` → PATH。
//! 把 `--space`、`--headless/--headful`、`--chrome`、`--port`、`--no-window` 原样透传。

use std::path::PathBuf;
use std::process::Command as Proc;

use reticle_core::error::{AbError, Result};

use super::Ctx;

fn find_gui_bin() -> Result<PathBuf> {
    if let Ok(raw) = std::env::var("RETICLE_GUI_BIN") {
        let p = PathBuf::from(raw.trim());
        if p.is_file() {
            return Ok(p);
        }
        return Err(AbError::BadArg(format!(
            "RETICLE_GUI_BIN 指向的文件不存在: {}",
            p.display()
        )));
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            for name in ["reticle-gui.exe", "reticle-gui"] {
                let cand = dir.join(name);
                if cand.is_file() {
                    return Ok(cand);
                }
            }
        }
    }
    // 跨平台兜底：非 Windows 的二进制名没有 .exe。
    Ok(PathBuf::from(if cfg!(windows) {
        "reticle-gui.exe"
    } else {
        "reticle-gui"
    }))
}

pub(crate) async fn gui_cmd(ctx: &Ctx, port: Option<u16>, no_window: bool) -> Result<u8> {
    let bin = find_gui_bin()?;
    let mut cmd = Proc::new(&bin);
    cmd.arg("--space").arg(&ctx.space);
    if let Some(p) = port {
        cmd.arg("--port").arg(p.to_string());
    }
    if ctx.launch.headless {
        cmd.arg("--headless");
    }
    if let Some(kernel) = &ctx.launch.kernel_path {
        cmd.arg("--chrome").arg(kernel);
    }
    if no_window {
        cmd.arg("--no-window");
    }
    let status = cmd.status().map_err(|e| {
        AbError::Other(format!(
            "拉不起 reticle-gui（{}）: {e}。请确认它与 reticle.exe 装在同一目录，或设置 RETICLE_GUI_BIN",
            bin.display()
        ))
    })?;
    Ok(status.code().unwrap_or(1) as u8)
}
