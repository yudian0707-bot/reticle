use super::space::*;
use super::*;
use reticle_core::cdp::CdpClient;
use reticle_core::error::{AbError, Result};
use reticle_core::paths;
use serde_json::Value;
use std::path::Path;
use std::time::Duration;

/// `reticle connect ...`：接管已有浏览器，并把该 Space 标记为 `mode=attached`。
///
/// 失败时的 `--on-timeout fallback`：授权超时 / 被拒（Chrome 144+ 弹框）时**降级**为
/// reticle 自己托管的隔离内核（独立 profile），并在输出里标 `degraded: true`。
pub(crate) async fn space_cmd(ctx: &Ctx, action: SpaceAction) -> Result<u8> {
    match action {
        SpaceAction::New { name, copy_from } => space_new(ctx, &name, copy_from.as_deref()).await,
        SpaceAction::List => space_list(ctx).await,
        SpaceAction::Reap { once } => space_reap(once, ctx.json),
        SpaceAction::Close { name, purge } => space_close(&name, purge, ctx.json).await,
    }
}

/// 请浏览器自己退出（`Browser.close`），用于 `space close` 前把 cookie 刷进磁盘。
///
/// 返回 `true` 只表示「关闭请求已经发出去」，进程是否真退出由调用方轮询 pid 判断。
pub(crate) async fn request_browser_close(ws_url: &str) -> bool {
    if ws_url.is_empty() {
        return false;
    }
    let attempt = async {
        let client = CdpClient::connect(ws_url).await.ok()?;
        // Browser.close 会立刻断连接，响应常常收不到；请求发出去就算成功。
        let _ = client.browser_call("Browser.close", Value::Null).await;
        Some(())
    };
    tokio::time::timeout(Duration::from_secs(5), attempt)
        .await
        .ok()
        .flatten()
        .is_some()
}

/// 递归复制目录（Space profile 复制用）。
pub(crate) fn copy_dir_recursive(src: &Path, dst: &Path) -> Result<()> {
    if !src.is_dir() {
        return Err(AbError::BadArg(format!("源目录不存在: {}", src.display())));
    }
    paths::ensure_dir(dst)?;
    let entries = std::fs::read_dir(src)
        .map_err(|e| AbError::other(format!("读 {} 失败: {e}", src.display())))?;
    for entry in entries.flatten() {
        let from = entry.path();
        let to = dst.join(entry.file_name());
        if from.is_dir() {
            copy_dir_recursive(&from, &to)?;
        } else {
            std::fs::copy(&from, &to)
                .map_err(|e| AbError::other(format!("复制 {} 失败: {e}", from.display())))?;
        }
    }
    Ok(())
}

pub(crate) fn human_uptime(ms: u64) -> String {
    let secs = ms / 1000;
    let (d, h, m, s) = (
        secs / 86_400,
        (secs % 86_400) / 3600,
        (secs % 3600) / 60,
        secs % 60,
    );
    if d > 0 {
        format!("{d}d{h}h{m}m")
    } else if h > 0 {
        format!("{h}h{m}m")
    } else if m > 0 {
        format!("{m}m{s}s")
    } else {
        format!("{s}s")
    }
}

// ---------------------------------------------------------------------------
// S3：Cookie 读取 / 导入 / 导出
// ---------------------------------------------------------------------------
