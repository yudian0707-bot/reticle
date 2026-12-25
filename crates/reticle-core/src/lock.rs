//! Space 互斥锁：同一 Space 同时只允许一个 CLI 进程操作。
//!
//! 为什么需要它：一个 Space = 一个内核进程 + 一个 `spaces/<name>.json` 状态文件。
//! 两个 CLI 同时冷启动同一个 Space 会各起一个内核、互相覆盖状态文件，
//! 剩下的那个内核就变成没人管的孤儿进程（端口泄漏）。
//!
//! 关键点：**锁必须有主人与超时**。
//! 上一轮实测里 `taskkill /F` 强杀过 CLI，如果锁只是一个「存在即占用」的标记文件，
//! 后来者会一直等一个已经死掉的持有者，表现成命令无限挂死。
//! 因此锁里写入 `{pid, token, at_ms}`，并且：
//!
//! 1. 持有者 pid 已经不存在（[`crate::proc::pid_alive`]）→ 立刻抢占；
//! 2. 锁龄超过 [`LOCK_STALE_MS`] → 视为过期持有者，抢占（防 pid 复用误判）；
//! 3. 等锁本身有总上限 [`LOCK_WAIT_MS`]，等不到就报错退出，不吊着。

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::error::{AbError, Result};
use crate::paths;
use crate::proc::pid_alive;

/// 等锁总上限。超过就直接失败，绝不无限等待。
const LOCK_WAIT_MS: u64 = 10_000;
/// 锁龄超过这个值即视为过期（覆盖「pid 被系统复用」的极端情况）。
const LOCK_STALE_MS: u64 = 30_000;
/// 等锁时的轮询间隔。
const LOCK_POLL: Duration = Duration::from_millis(100);

/// 锁文件内容。
#[derive(Debug, Clone, Serialize, Deserialize)]
struct LockRecord {
    /// 持有者 pid
    pid: u32,
    /// 持有者唯一 token（进程内递增，用于「只删自己的锁」）
    token: String,
    /// 加锁时间（Unix 毫秒）
    at_ms: u64,
}

/// 一个已持有的 Space 锁；`drop` 时自动释放。
#[derive(Debug)]
pub struct SpaceLock {
    path: PathBuf,
    token: String,
}

impl SpaceLock {
    /// 锁文件路径：`spaces\<name>.lock`。
    pub fn path_for(space: &str) -> PathBuf {
        paths::spaces_dir().join(format!("{}.lock", paths::sanitize(space)))
    }

    /// 获取锁（必要时抢占过期持有者）。
    pub fn acquire(space: &str) -> Result<Self> {
        Self::acquire_at(Self::path_for(space), space)
    }

    /// 非阻塞获取：拿不到（别人持着且未过期）立刻返回 `Ok(None)`。
    /// TTL 回收器用这把锁 —— 它是周期性扫描，不该为任何 Space 阻塞等待。
    pub fn try_acquire(space: &str) -> Result<Option<Self>> {
        Self::try_acquire_at(Self::path_for(space), space)
    }

    /// `try_acquire` 的任意路径版本。
    pub fn try_acquire_at(path: PathBuf, label: &str) -> Result<Option<Self>> {
        if let Some(dir) = path.parent() {
            paths::ensure_dir(dir)?;
        }
        let token = new_token();
        let record = LockRecord {
            pid: std::process::id(),
            token: token.clone(),
            at_ms: paths::now_ms(),
        };
        let body = serde_json::to_string(&record)?;
        match create_new(&path, &body) {
            Ok(()) => {
                tracing::debug!(label, path = %path.display(), "已获取锁（非阻塞）");
                Ok(Some(Self { path, token }))
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                // 持有者已死或锁已过期 → 抢占一次；否则礼貌放弃。
                if let Some(holder) = read_record(&path) {
                    let age = paths::now_ms().saturating_sub(holder.at_ms);
                    if !pid_alive(holder.pid) || age > LOCK_STALE_MS {
                        let _ = std::fs::remove_file(&path);
                        match create_new(&path, &body) {
                            Ok(()) => {
                                tracing::warn!(
                                    label,
                                    holder_pid = holder.pid,
                                    "锁的持有者已失效，抢占"
                                );
                                return Ok(Some(Self { path, token }));
                            }
                            Err(_) => return Ok(None),
                        }
                    }
                }
                Ok(None)
            }
            Err(e) => Err(AbError::Other(format!(
                "创建锁失败 {}: {e}",
                path.display()
            ))),
        }
    }

    /// 异步获取锁（必要时抢占过期持有者）。
    ///
    /// 与 [`Self::acquire`] 语义一致，只是等待用 `tokio::time::sleep`：
    /// 同步版 `std::thread::sleep` 在 tokio worker 上最长会堵 10s，
    /// 与被 `OPEN_TIMEOUT` 包住的 open 流程叠在一起最坏能拖到 40s。
    pub async fn acquire_async(space: &str) -> Result<Self> {
        Self::acquire_at_async(Self::path_for(space), space).await
    }

    /// `acquire_async` 的任意路径版本。
    pub async fn acquire_at_async(path: PathBuf, label: &str) -> Result<Self> {
        if let Some(dir) = path.parent() {
            paths::ensure_dir(dir)?;
        }
        let token = new_token();
        let record = LockRecord {
            pid: std::process::id(),
            token: token.clone(),
            at_ms: paths::now_ms(),
        };
        let body = serde_json::to_string(&record)?;
        let deadline = paths::now_ms() + LOCK_WAIT_MS;
        let mut stolen = 0u32;

        loop {
            if let Some(lock) = lock_once(&path, &body, &token, label, &mut stolen)? {
                return Ok(lock);
            }
            if paths::now_ms() >= deadline {
                let holder = read_record(&path)
                    .map(|r| format!("pid={} 已持有 {}ms", r.pid, paths::now_ms() - r.at_ms))
                    .unwrap_or_else(|| "持有者未知".to_string());
                return Err(AbError::Other(format!(
                    "等待 `{label}` 的锁超时（{LOCK_WAIT_MS}ms，{holder}）"
                )));
            }
            tokio::time::sleep(LOCK_POLL).await;
        }
    }

    /// 锁任意路径；`label` 只用于日志/报错（机器级串行锁用它）。
    pub fn acquire_at(path: PathBuf, label: &str) -> Result<Self> {
        if let Some(dir) = path.parent() {
            paths::ensure_dir(dir)?;
        }
        let token = new_token();
        let record = LockRecord {
            pid: std::process::id(),
            token: token.clone(),
            at_ms: paths::now_ms(),
        };
        let body = serde_json::to_string(&record)?;
        let deadline = paths::now_ms() + LOCK_WAIT_MS;
        let mut stolen = 0u32;

        loop {
            if let Some(lock) = lock_once(&path, &body, &token, label, &mut stolen)? {
                return Ok(lock);
            }
            if paths::now_ms() >= deadline {
                let holder = read_record(&path)
                    .map(|r| format!("pid={} 已持有 {}ms", r.pid, paths::now_ms() - r.at_ms))
                    .unwrap_or_else(|| "持有者未知".to_string());
                return Err(AbError::Other(format!(
                    "等待 `{label}` 的锁超时（{LOCK_WAIT_MS}ms，{holder}）"
                )));
            }
            std::thread::sleep(LOCK_POLL);
        }
    }
}

/// 试一次拿锁：拿到了返回 `Some`；该重试（被活着的持有者占着 / 刚抢占）返回 `None`。
fn lock_once(
    path: &std::path::Path,
    body: &str,
    token: &str,
    label: &str,
    stolen: &mut u32,
) -> Result<Option<SpaceLock>> {
    match create_new(path, body) {
        Ok(()) => {
            tracing::debug!(label, path = %path.display(), "已获取锁");
            Ok(Some(SpaceLock {
                path: path.to_path_buf(),
                token: token.to_string(),
            }))
        }
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            if let Some(holder) = read_record(path) {
                let age = paths::now_ms().saturating_sub(holder.at_ms);
                let alive = pid_alive(holder.pid);
                let expired = age > LOCK_STALE_MS;
                if !alive || expired {
                    // 只在真正抢到的那一次打日志，避免等锁循环刷屏。
                    if *stolen == 0 {
                        tracing::warn!(
                            label,
                            holder_pid = holder.pid,
                            age_ms = age,
                            alive,
                            "锁的持有者已失效（进程不存在或锁过期），抢占"
                        );
                    }
                    *stolen += 1;
                    let _ = std::fs::remove_file(path);
                }
            } else {
                // 锁文件内容读不出来（半截文件 / 损坏）：按过期处理。
                tracing::warn!(label, path = %path.display(), "锁文件损坏，抢占");
                let _ = std::fs::remove_file(path);
            }
            Ok(None)
        }
        Err(e) => Err(AbError::Other(format!(
            "创建锁失败 {}: {e}",
            path.display()
        ))),
    }
}

impl Drop for SpaceLock {
    fn drop(&mut self) {
        // 只删自己的锁：抢锁失败换来的文件可能已经属于别人。
        if let Some(holder) = read_record(&self.path) {
            if holder.token == self.token {
                let _ = std::fs::remove_file(&self.path);
                tracing::debug!(path = %self.path.display(), "Space 锁已释放");
            }
        }
    }
}

/// `create_new` 语义地写文件：成功时文件里已是完整内容。
fn create_new(path: &std::path::Path, body: &str) -> std::io::Result<()> {
    use std::io::Write;
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)?;
    file.write_all(body.as_bytes())?;
    file.flush()?;
    Ok(())
}

/// 读锁文件；不存在或损坏返回 `None`。
fn read_record(path: &std::path::Path) -> Option<LockRecord> {
    let text = std::fs::read_to_string(path).ok()?;
    serde_json::from_str::<LockRecord>(&text).ok()
}

/// 生成进程内唯一的锁 token。
fn new_token() -> String {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    format!("{}-{}-{}", std::process::id(), paths::now_ms(), seq)
}

#[cfg(test)]
mod tests {
    //! 这些用例只碰文件系统，不起浏览器、不联网，可以在任何机器上跑。
    //! 注意：`paths::root_dir()` 每次调用都会读 `LOCALAPPDATA`/`RETICLE_HOME`，
    //! 所有用到它的断言都放在**同一个**测试函数里；且动环境变量的测试要过
    //! `reaper::tests::ENV_GATE` 这把进程级闸（环境变量是全局的，并行 set/remove
    //! 会互相踩 —— 实测：单线程全绿，并发跑 `steals_expired…` 挂在「释放后删除」）。

    use super::*;
    use std::io::Write;

    fn write_lock(path: &std::path::Path, pid: u32, at_ms: u64) {
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let body = serde_json::to_string(&LockRecord {
            pid,
            token: "holder".to_string(),
            at_ms,
        })
        .unwrap();
        let mut f = std::fs::File::create(path).unwrap();
        f.write_all(body.as_bytes()).unwrap();
    }

    #[test]
    fn steals_expired_holder_and_releases_on_drop() {
        // 与 reaper 测试串行（都在改进程级环境变量）。
        let _gate = crate::reaper::tests::ENV_GATE
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let tmp = std::env::temp_dir().join(format!("ab-lock-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        // root_dir() 优先读 RETICLE_HOME（多实例隔离），不清掉的话
        // 并行跑的 reaper 测试会把这个变量指到它自己的临时目录。
        std::env::remove_var("RETICLE_HOME");
        std::env::set_var("LOCALAPPDATA", &tmp);

        let path = SpaceLock::path_for("unit");

        // 1) 持有者 pid 不存在（等价于上次被 taskkill /F 之后留下的锁）
        //    → 必须立刻抢占，而不是一直等。
        write_lock(&path, 999_999, paths::now_ms());
        let lock = SpaceLock::acquire("unit").expect("进程已死的锁必须能抢占");
        assert!(path.exists(), "抢占后应当持有锁文件");

        // 2) Drop 只删自己的锁。
        drop(lock);
        assert!(!path.exists(), "释放后锁文件应当被删除");

        // 3) 持有者 pid 还活着但锁龄已过期（pid 被复用的兜底）→ 也要抢占。
        write_lock(
            &path,
            std::process::id(),
            paths::now_ms() - LOCK_STALE_MS - 1_000,
        );
        let lock = SpaceLock::acquire("unit").expect("过期锁必须能抢占");
        drop(lock);
        assert!(!path.exists());

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
