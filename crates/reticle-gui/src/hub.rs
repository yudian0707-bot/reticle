//! GUI 共享状态（Hub）：Space/连接、帧 watch、事件广播、推流代际、视口元数据、会话 token。

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};

use reticle_core::cdp::CdpClient;
use reticle_core::kernel::LaunchOptions;
use serde_json::{json, Value};
use tokio::sync::{broadcast, watch};

/// 共享状态：当前 Space + 会话句柄 + 最新一帧（watch）+ 事件广播。
pub struct Hub {
    space: RwLock<String>,
    client: RwLock<Arc<CdpClient>>,
    pub launch: LaunchOptions,
    /// 只保最新一帧；`watch` 天然合并积压，慢消费者不会把帧堆在内存里。
    pub frame_tx: watch::Sender<Option<Arc<Vec<u8>>>>,
    /// 日志 / 审批 / 涟漪 / 观测事件（小消息）。
    pub events: broadcast::Sender<Value>,
    pub frame_at_ms: AtomicU64,
    pub frames_seen: AtomicU64,
    pub approval_shown: Mutex<Option<String>>,
    pub screencast_starts: AtomicU64,
    /// 推流代际：watch 频道一变，推流线程的 select! 立刻醒（不会被帧淹死）。
    pub screencast_gen: watch::Sender<u64>,
    /// 最近一帧的 `deviceWidth/deviceHeight`（CSS px）。
    pub viewport: RwLock<Option<(u32, u32)>>,
    /// browser PID 缓存：(ws_url, pid)，attach 时算一次，不每秒查 SystemInfo。
    pub browser_pid: Mutex<Option<(String, u32)>>,
    /// 每会话随机 token（64 位 hex）。
    pub token: String,
}

/// 共享句柄别名。
pub type Shared = Arc<Hub>;

/// HTTP 处理共享态。
#[derive(Clone)]
pub struct AppState {
    pub hub: Shared,
    pub control_dir: PathBuf,
    pub port: u16,
}

impl Hub {
    pub fn new(
        space: String,
        client: CdpClient,
        launch: LaunchOptions,
        frame_tx: watch::Sender<Option<Arc<Vec<u8>>>>,
        events: broadcast::Sender<Value>,
        token: String,
    ) -> Shared {
        let (screencast_gen, _) = watch::channel(0u64);
        Arc::new(Self {
            space: RwLock::new(space),
            client: RwLock::new(Arc::new(client)),
            launch,
            frame_tx,
            events,
            frame_at_ms: AtomicU64::new(0),
            frames_seen: AtomicU64::new(0),
            approval_shown: Mutex::new(None),
            screencast_starts: AtomicU64::new(0),
            screencast_gen,
            viewport: RwLock::new(None),
            browser_pid: Mutex::new(None),
            token,
        })
    }

    pub fn space(&self) -> String {
        self.space
            .read()
            .map(|s| s.clone())
            .unwrap_or_else(|e| e.into_inner().clone())
    }

    pub fn client(&self) -> Arc<CdpClient> {
        self.client
            .read()
            .map(|c| c.clone())
            .unwrap_or_else(|e| e.into_inner().clone())
    }

    /// 换 Space/换连接：同时清掉按 ws_url 记的 PID 缓存。
    pub fn set_space(&self, space: String) {
        if let Ok(mut slot) = self.space.write() {
            *slot = space;
        }
    }

    pub fn set_client(&self, client: CdpClient) {
        if let Ok(mut slot) = self.client.write() {
            *slot = Arc::new(client);
        }
        if let Ok(mut pid) = self.browser_pid.lock() {
            *pid = None;
        }
    }

    pub fn log(&self, text: impl Into<String>) {
        let text = text.into();
        tracing::info!("{text}");
        let _ = self.events.send(json!({"type": "log", "text": text}));
    }

    pub fn push_frame(&self, jpeg: Vec<u8>) {
        let _ = self.frame_tx.send(Some(Arc::new(jpeg)));
        self.frame_at_ms
            .store(reticle_core::paths::now_ms(), Ordering::Relaxed);
        self.frames_seen.fetch_add(1, Ordering::Relaxed);
    }

    pub fn ripple(&self, x: f64, y: f64, kind: &str) {
        let _ = self.events.send(json!({
            "type": "ripple",
            "x": x,
            "y": y,
            "kind": kind,
        }));
    }

    pub fn restart_screencast(&self, reason: &str) {
        let next = *self.screencast_gen.borrow() + 1;
        let _ = self.screencast_gen.send(next);
        self.log(format!("重启推流（{reason}）"));
    }

    /// 当前推流代际 + 一个跟随它的 receiver（推流循环用 select! 监听）。
    pub fn gen_watch(&self) -> (u64, watch::Receiver<u64>) {
        let now = *self.screencast_gen.borrow();
        (now, self.screencast_gen.subscribe())
    }

    pub fn gen_now(&self) -> u64 {
        *self.screencast_gen.borrow()
    }

    /// `Page.screencastFrame` 的 metadata.deviceWidth/Height。
    pub fn set_viewport(&self, w: u32, h: u32) {
        if w == 0 || h == 0 {
            return;
        }
        if let Ok(mut slot) = self.viewport.write() {
            *slot = Some((w, h));
        }
    }

    pub fn viewport_pair(&self) -> Option<(u32, u32)> {
        self.viewport.read().ok().and_then(|v| *v)
    }

    pub fn viewport_json(&self) -> Value {
        match self.viewport_pair() {
            Some((w, h)) => json!({"vw": w, "vh": h}),
            None => Value::Null,
        }
    }

    pub fn cached_pid(&self, client: &CdpClient) -> Option<u32> {
        self.browser_pid.lock().ok().and_then(|slot| {
            slot.as_ref()
                .filter(|(u, _)| u == client.ws_url())
                .map(|(_, p)| *p)
        })
    }

    pub fn cache_pid(&self, client: &CdpClient, pid: u32) {
        if let Ok(mut slot) = self.browser_pid.lock() {
            *slot = Some((client.ws_url().to_string(), pid));
        }
    }
}

pub fn arg_i64(value: &Value, key: &str) -> Option<i64> {
    value.get(key).and_then(Value::as_i64)
}

pub fn arg_f64(value: &Value, key: &str) -> Option<f64> {
    value.get(key).and_then(Value::as_f64)
}

pub fn arg_str<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str)
}
