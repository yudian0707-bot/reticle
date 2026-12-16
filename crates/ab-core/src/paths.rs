//! 本地数据目录规划。所有落盘位置都锚定在 `%LOCALAPPDATA%\agent-browser\`，
//! 绝不写入用户真实的 Chrome profile 目录。

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// 数据根目录：`%LOCALAPPDATA%\agent-browser`。
///
/// 可被 `AGENT_BROWSER_HOME` 覆盖成任意目录。存在的理由是**多实例隔离**：
/// 同一台机器上跑验收 / 跑开发调试 / 跑别人的会话时，如果共用 profile、Space 锁和
/// 状态文件，两边会互相抢端口、互杀内核、抢 launch 锁（实测踩过）。给每边一个
/// 独立的 HOME，就能各跑各的互不干扰。
pub fn root_dir() -> PathBuf {
    if let Some(home) = std::env::var_os("AGENT_BROWSER_HOME") {
        return PathBuf::from(home);
    }
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    base.join("agent-browser")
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
