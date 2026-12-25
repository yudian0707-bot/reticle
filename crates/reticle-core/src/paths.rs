//! 本地数据目录规划。所有落盘位置都锚定在 `%LOCALAPPDATA%\reticle\`，
//! 绝不写入用户真实的 Chrome profile 目录。

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// 数据根目录：`%LOCALAPPDATA%\reticle`。
///
/// 可被 `RETICLE_HOME` 覆盖成任意目录。存在的理由是**多实例隔离**：
/// 同一台机器上跑验收 / 跑开发调试 / 跑别人的会话时，如果共用 profile、Space 锁和
/// 状态文件，两边会互相抢端口、互杀内核、抢 launch 锁（实测踩过）。给每边一个
/// 独立的 HOME，就能各跑各的互不干扰。
pub fn root_dir() -> PathBuf {
    if let Some(home) = std::env::var_os("RETICLE_HOME") {
        return PathBuf::from(home);
    }
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    base.join("reticle")
}

/// Space 进程信息落盘目录。
pub fn spaces_dir() -> PathBuf {
    root_dir().join("spaces")
}

/// 每个 Space 独立 user-data-dir 的父目录。
pub fn profiles_dir() -> PathBuf {
    root_dir().join("profiles")
}

/// 日志目录。
pub fn logs_dir() -> PathBuf {
    root_dir().join("logs")
}

/// 截图目录。
pub fn screenshots_dir() -> PathBuf {
    root_dir().join("screenshots")
}

/// 单个 Space 的 profile 目录。
pub fn profile_dir_for(space: &str) -> PathBuf {
    profiles_dir().join(sanitize(space))
}

/// 单个 Space 的进程信息文件：`spaces\<name>.json`。
pub fn space_state_path(space: &str) -> PathBuf {
    spaces_dir().join(format!("{}.json", sanitize(space)))
}

/// 创建目录（幂等）。
pub fn ensure_dir(path: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(path)
}

/// 一次性确保所有运行期目录存在。
/// 清理 7 天前的自动截图（0.6.0）：长期跑 CLI 不会把数据目录堆满。
///
/// 只删 `screenshots/` 下**本工具生成**的文件（`.png`），其它文件不动；
/// 失败一律忽略（权限 / 文件被占用都不该让命令失败）。
pub fn cleanup_old_screenshots(days: u64) {
    let dir = screenshots_dir();
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return;
    };
    let cutoff = std::time::SystemTime::now()
        .checked_sub(std::time::Duration::from_secs(days * 86_400))
        .unwrap_or(std::time::UNIX_EPOCH);
    for entry in entries.flatten() {
        let path = entry.path();
        if !path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("png"))
        {
            continue;
        }
        let Ok(meta) = entry.metadata() else { continue };
        let Ok(modified) = meta.modified() else {
            continue;
        };
        if modified < cutoff {
            let _ = std::fs::remove_file(&path);
        }
    }
}

pub fn ensure_runtime_dirs() -> std::io::Result<()> {
    ensure_dir(&spaces_dir())?;
    ensure_dir(&profiles_dir())?;
    ensure_dir(&logs_dir())?;
    ensure_dir(&screenshots_dir())?;
    Ok(())
}

/// 把 Space 名清洗成安全的文件/目录名。
pub fn sanitize(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if cleaned.is_empty() {
        "default".to_string()
    } else {
        cleaned
    }
}

/// 当前 Unix 毫秒时间戳。
pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}
