//! Space 会话池：按 Space 缓存一条已 attach 的 CDP 长连接。
//!
//! 三个入口共用同一份实现：
//! - `reticle serve`（`/cmd/<op>` 快通道）；
//! - `reticle mcp`（stdio）；
//! - `reticle mcp --http`。
//!
//! 设计要点：
//! - **每条连接一个 `Session` + 一个共享的 `CdpClient`**：`CdpClient::clone()` 共享同一条
//!   WebSocket（transport 是 Arc），所以 `dialog` 可以绕过 `sess` 互斥锁直接发
//!   `Page.handleJavaScriptDialog`，不被正在跑的长命令卡住；
//! - **空闲 TTL**（`RETICLE_SERVE_TTL_SECS`，默认 300s）：只释放连接，内核交给 reaper；
//! - **stale 自愈**：无副作用的命令遇到 CDP/内核错误时丢缓存、重开一次。
//!
//! CDP 连接本身是「页面的调试会话」而不是内核进程，丢缓存不会杀内核。
//! 内核进程的生死由 `reaper` 按 `last_used_at_ms` 决定，两者互不替代。

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::action::Approval;
use crate::agent::cmd::{self, Op, Reply};
use crate::agent::Policy;
use crate::cdp::CdpClient;
use crate::error::{AbError, Result};
use crate::kernel::LaunchOptions;
use crate::paths;
use crate::space::Session;

/// 空闲多久释放某个 Space 的缓存连接（秒）。
pub const DEFAULT_TTL_SECS: u64 = 300;

/// 读 `RETICLE_SERVE_TTL_SECS`（0/非法按默认）。
pub fn ttl_from_env() -> Duration {
    let secs = std::env::var("RETICLE_SERVE_TTL_SECS")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .filter(|v| *v > 0)
        .unwrap_or(DEFAULT_TTL_SECS);
    Duration::from_secs(secs)
}

/// 一个缓存会话。`Clone` 只是再拿一份句柄。
#[derive(Clone)]
pub struct CachedSession {
    pub sess: Arc<tokio::sync::Mutex<Session>>,
    /// 与 `sess` 里的 client 共享同一条 transport；dialog 快通道用它。
    /// 放 Mutex 里以便每次 exec 后把 sess 里最新的 session_id（tab 切换）同步过来。
    client: Arc<std::sync::Mutex<CdpClient>>,
    last_used_ms: Arc<AtomicU64>,
}

impl CachedSession {
    /// 取最新一份 client（tab 切换后的 session_id 已同步）。
    pub fn client(&self) -> CdpClient {
        self.client
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// 把 `sess` 里最新的 client（可能切过 tab）同步回缓存。
    fn sync_client(&self, fresh: &CdpClient) {
        *self.client.lock().unwrap_or_else(|e| e.into_inner()) = fresh.clone();
    }

    fn transport_closed(&self) -> bool {
        self.client().transport_closed()
    }

    fn touch(&self) {
        self.last_used_ms.store(paths::now_ms(), Ordering::Relaxed);
    }

    fn idle_ms(&self, now: u64) -> u64 {
        now.saturating_sub(self.last_used_ms.load(Ordering::Relaxed))
    }
}

/// 进程内会话池。本身用 `Arc<SessionPool>` 共享。
pub struct SessionPool {
    launch: LaunchOptions,
    ttl: Duration,
    entries: Mutex<HashMap<String, CachedSession>>,
}

impl SessionPool {
    /// 默认 TTL（`RETICLE_SERVE_TTL_SECS`）。
    pub fn new(launch: LaunchOptions) -> Arc<Self> {
        Self::with_ttl(launch, ttl_from_env())
    }

    pub fn with_ttl(launch: LaunchOptions, ttl: Duration) -> Arc<Self> {
        Arc::new(Self {
            launch,
            ttl,
            entries: Mutex::new(HashMap::new()),
        })
    }

    pub fn launch(&self) -> &LaunchOptions {
        &self.launch
    }

    pub fn ttl(&self) -> Duration {
        self.ttl
    }

    /// 现在有没有缓存会话（只看，不新建；dialog 用它决定走哪条路）。
    pub fn has(&self, space: &str) -> bool {
        self.lock()
            .map(|m| m.contains_key(space))
            .unwrap_or_else(|e| e.into_inner().contains_key(space))
    }

    pub fn invalidate(&self, space: &str) {
        let mut map = match self.entries.lock() {
            Ok(m) => m,
            Err(e) => e.into_inner(),
        };
        map.remove(space);
    }

    pub fn count(&self) -> usize {
        self.lock().map(|m| m.len()).unwrap_or_default()
    }

    fn lock(
        &self,
    ) -> std::sync::LockResult<std::sync::MutexGuard<'_, HashMap<String, CachedSession>>> {
        self.entries.lock()
    }

    /// 取（必要时新建）缓存会话；并发首开只会留一条连接。
    pub async fn get(&self, space: &str) -> Result<CachedSession> {
        self.get_with(space, None).await
    }

    /// 同 [`Self::get`]，但**新建**会话时用 `launch` 覆盖池的默认启动选项（per-request 引擎意图）。
    pub async fn get_with(
        &self,
        space: &str,
        launch: Option<&LaunchOptions>,
    ) -> Result<CachedSession> {
        {
            let mut map = match self.entries.lock() {
                Ok(m) => m,
                Err(e) => e.into_inner(),
            };
            if let Some(entry) = map.get(space) {
                if entry.transport_closed() {
                    map.remove(space);
                } else {
                    entry.touch();
                    return Ok(entry.clone());
                }
            }
        }
        let session = Session::open(space, launch.unwrap_or(&self.launch)).await?;
        let fresh = CachedSession {
            client: Arc::new(std::sync::Mutex::new(session.client.clone())),
            sess: Arc::new(tokio::sync::Mutex::new(session)),
            last_used_ms: Arc::new(AtomicU64::new(paths::now_ms())),
        };
        let mut map = match self.entries.lock() {
            Ok(m) => m,
            Err(e) => e.into_inner(),
        };
        if let Some(entry) = map.get(space) {
            entry.touch();
            return Ok(entry.clone());
        }
        map.insert(space.to_string(), fresh.clone());
        Ok(fresh)
    }

    /// 后台清扫：空闲超过 TTL 的 Space 释放 CDP 连接（内核交给 reaper）。
    pub fn spawn_sweeper(self: &Arc<Self>) {
        let pool = self.clone();
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(Duration::from_secs(5));
            loop {
                tick.tick().await;
                let now = paths::now_ms();
                let ttl_ms = pool.ttl.as_millis() as u64;
                let mut map = match pool.entries.lock() {
                    Ok(m) => m,
                    Err(e) => e.into_inner(),
                };
                let stale: Vec<String> = map
                    .iter()
                    .filter(|(_, c)| c.idle_ms(now) >= ttl_ms)
                    .map(|(k, _)| k.clone())
                    .collect();
                for name in &stale {
                    map.remove(name);
                    tracing::info!(
                        space = %name,
                        ttl_s = pool.ttl.as_secs(),
                        "缓存会话空闲超时，已释放 CDP 连接"
                    );
                }
            }
        });
    }

    /// 在缓存会话上执行一条命令（serve / MCP 的共同执行路径）。
    ///
    /// - `dialog`：有缓存会话就**不抢锁**，直接用共享 client 发
    ///   `Page.handleJavaScriptDialog`（弹框会把渲染进程卡住，锁在长命令手上时也能解锁）；
    ///   没有缓存会话才走轻量连接（避免为 dialog 新建会话卡 20s）。
    /// - 其它命令：锁住 `sess` 执行；无副作用的命令遇到 stale 错误时丢缓存重开一次。
    pub async fn exec(
        &self,
        space: &str,
        policy: &Policy,
        approval: Approval,
        op: Op,
    ) -> Result<Reply> {
        self.exec_inner(space, policy, approval, None, op).await
    }

    /// 同 [`Self::exec`]，但新建缓存会话时按 `launch` 覆盖启动选项（serve 转发带引擎意图）。
    pub async fn exec_with_launch(
        &self,
        space: &str,
        policy: &Policy,
        approval: Approval,
        launch: &LaunchOptions,
        op: Op,
    ) -> Result<Reply> {
        self.exec_inner(space, policy, approval, Some(launch), op)
            .await
    }

    async fn exec_inner(
        &self,
        space: &str,
        policy: &Policy,
        approval: Approval,
        launch: Option<&LaunchOptions>,
        op: Op,
    ) -> Result<Reply> {
        if let Op::Dialog { action } = &op {
            if self.has(space) {
                let entry = self.get_with(space, launch).await?;
                return cmd::dialog_with_client(&entry.client(), space, action).await;
            }
            return cmd::exec_dialog_light(space, &op).await;
        }

        let sideless = !op.has_side_effect();
        let name = op.name();
        let entry = self.get_with(space, launch).await?;
        let closed_before = entry.transport_closed();
        let mut guard = entry.sess.lock().await;
        match cmd::exec(&mut guard, space, policy, approval, op.clone()).await {
            Ok(reply) => {
                // tab 切换会改 `guard.client.session_id`：同步回缓存，dialog 快通道
                // 才能发往当前活动 tab。
                entry.sync_client(&guard.client);
                Ok(reply)
            }
            Err(e) if is_stale(&e) => {
                // 任何 stale 错误都无条件淘汰这条连接：否则崩溃的 Chrome 会让
                // 这个 Space 永久卡在死连接上（写操作没有 sideless 重试兜底）。
                let closed_now = entry.transport_closed();
                drop(guard);
                self.invalidate(space);
                if sideless || closed_before || closed_now {
                    tracing::warn!(space = %space, cmd = %name, error = %e, "缓存连接失效，重开一次");
                    let entry = self.get_with(space, launch).await?;
                    let mut guard = entry.sess.lock().await;
                    let out = cmd::exec(&mut guard, space, policy, approval, op).await;
                    if out.is_ok() {
                        entry.sync_client(&guard.client);
                    }
                    out
                } else {
                    Err(e)
                }
            }
            Err(e) => Err(e),
        }
    }
}

/// CDP / 内核 / IO 层错误视为「连接可能死了」；参数/元素找不到不算。
fn is_stale(err: &AbError) -> bool {
    matches!(err, AbError::Cdp(_) | AbError::Kernel(_) | AbError::Io(_))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_pool_semantics() {
        let pool = SessionPool::with_ttl(LaunchOptions::default(), Duration::from_secs(5));
        assert_eq!(pool.count(), 0);
        assert!(!pool.has("work"));
        // invalidate 不存在的条目是幂等的（serve 的 /space/close 会无脑调）。
        pool.invalidate("work");
        assert_eq!(pool.count(), 0);
        assert_eq!(pool.ttl(), Duration::from_secs(5));
    }

    #[test]
    fn stale_predicate_only_matches_transport_errors() {
        assert!(is_stale(&AbError::cdp("ws closed")));
        assert!(is_stale(&AbError::kernel("gone")));
        assert!(!is_stale(&AbError::ElementNotFound("x".to_string())));
        assert!(!is_stale(&AbError::Policy("x".to_string())));
        assert!(!is_stale(&AbError::BadArg("x".to_string())));
    }
}
