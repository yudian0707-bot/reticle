//! 人工接管（Pause Agent，0.6.0）。
//!
//! GUI 顶栏点「接管中」会在 `spaces/<space>.paused` 写一个标记；`cmd::exec` 在执行
//! **有副作用**的动作前检查它：暂停期间动作挂起等待，用户从容扫码/过验证码后点
//! 「交还 Agent」，动作立刻继续。超时返回 [`AbError::Paused`]（kind=`paused_by_human`），
//! 不会静默失败。

use std::path::PathBuf;
use std::time::{Duration, Instant};

use crate::error::{AbError, Result};
use crate::paths;

/// 暂停标记文件：`spaces/<space>.paused`。
///
/// 目录是 `spaces/`（与状态文件同一层），不放在 Space 自己的 profile 里 ——
/// 这样 `space close --purge` 之外的人也能一眼看到、手工删掉恢复。
pub fn paused_path(space: &str) -> PathBuf {
    paths::spaces_dir().join(format!("{}.paused", paths::sanitize(space)))
}

pub fn is_paused(space: &str) -> bool {
    paused_path(space).is_file()
}

/// 写/删暂停标记（GUI 用它）。
pub fn set_paused(space: &str, paused: bool) -> std::io::Result<()> {
    let path = paused_path(space);
    if paused {
        if let Some(dir) = path.parent() {
            paths::ensure_dir(dir)?;
        }
        std::fs::write(&path, b"paused by human\n")
    } else if path.exists() {
        std::fs::remove_file(&path)
    } else {
        Ok(())
    }
}

/// 等待上限：`RETICLE_PAUSE_TIMEOUT_SECS`（默认 60s）。
pub fn timeout() -> Duration {
    let secs = std::env::var("RETICLE_PAUSE_TIMEOUT_SECS")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .filter(|v| *v > 0)
        .unwrap_or(60);
    Duration::from_secs(secs)
}

/// 暂停中 → 挂起等待交还；否则立刻返回。
pub async fn wait_if_paused(space: &str) -> Result<()> {
    if !is_paused(space) {
        return Ok(());
    }
    let started = Instant::now();
    let limit = timeout();
    loop {
        if !is_paused(space) {
            return Ok(());
        }
        if started.elapsed() >= limit {
            return Err(AbError::Paused(format!(
                "等待 {}s 仍未交还 Agent（Space `{space}`；删掉 {} 也能恢复）",
                limit.as_secs(),
                paused_path(space).display()
            )));
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}
