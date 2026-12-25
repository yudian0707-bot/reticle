//! tauri 2 应用（GUI 2.0）：窗口 + 截图推流 + 本地服务。
//!
//! 0.6.0 的两个关键改动：
//! * 帧传递改 `tokio::sync::watch`（只保最新一帧，慢消费者不积压内存）；
//! * 删掉「2 秒没帧就 stop/start」的盲目重启：只在断连、切 Space 或手动 resize 时重启。

use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

use reticle_core::cdp::CdpClient;
use reticle_core::error::{AbError, Result};
use reticle_core::space::Session;
use serde_json::{json, Value};
use tauri::{WebviewUrl, WebviewWindowBuilder};

use crate::server::{self, Hub};
use crate::GuiConfig;

/// 默认端口；被占用时向上找 10 个。
const GUI_PORT_BASE: u16 = 18100;

pub fn run(runtime: tokio::runtime::Runtime, config: GuiConfig) -> Result<()> {
    let space = config.space.clone();
    let launch = config.launch.clone();

    // 先拿到会话（会按需拉起内核），失败就直接报错，不弹一个空窗口。
    let (session, client) = runtime.block_on(open_monitor(&space, &launch))?;

    let (frame_tx, _frame_rx) = tokio::sync::watch::channel(None);
    let (events, _) = tokio::sync::broadcast::channel(128);
    let hub = Hub::new(space.clone(), client, launch.clone(), frame_tx, events);
    hub.log(format!(
        "已连接 Space `{space}`（内核 pid={} port={}）",
        session.state.pid, session.state.port
    ));

    let port = match config.port {
        Some(port) => port,
        None => pick_port()?,
    };
    let hub_for_server = hub.clone();
    let control_for_server = config.control_dir.clone();
    std::thread::Builder::new()
        .name("reticle-gui-http".to_string())
        .spawn(move || {
            if let Err(e) = server::serve(hub_for_server, port, control_for_server) {
                tracing::error!("GUI 服务退出: {e}");
            }
        })
        .map_err(|e| AbError::other(format!("启动 GUI 服务线程失败: {e}")))?;

    // 推流线程（独立运行时，避免和 HTTP 服务抢一个 executor）
    let hub_for_stream = hub.clone();
    let stream_runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| AbError::other(format!("推流运行时失败: {e}")))?;
    std::thread::Builder::new()
        .name("reticle-gui-stream".to_string())
        .spawn(move || {
            stream_runtime.block_on(screencast(hub_for_stream));
        })
        .map_err(|e| AbError::other(format!("启动推流线程失败: {e}")))?;

    let url = format!("http://127.0.0.1:{port}/");
    tracing::info!(url = %url, "打开 GUI 窗口");

    if config.no_window {
        // 验收模式：不创建窗口，服务与推流照跑，等进程被杀。
        tracing::info!("--no-window：只跑本地服务（验收模式）");
        loop {
            std::thread::sleep(Duration::from_secs(3600));
        }
    }

    let app = tauri::Builder::default()
        .setup(move |app| {
            let window = WebviewWindowBuilder::new(app, "main", WebviewUrl::External(url.parse()?))
                .title("reticle")
                .inner_size(1280.0, 820.0)
                .build()?;
            let _ = window.set_focus();
            Ok(())
        })
        .build(tauri::generate_context!())
        .map_err(|e| AbError::other(format!("tauri 初始化失败: {e}")))?;

    app.run(|_app, event| {
        if let tauri::RunEvent::ExitRequested { .. } = event {
            // 关闭窗口只停 GUI；Space 进程与 profile 保留。
            tracing::info!("GUI 退出（Space 进程保留）");
        }
    });
    Ok(())
}

/// 打开（或复用）Space 会话，并为推流单独 attach 一条 page 连接。
async fn open_monitor(
    space: &str,
    launch: &reticle_core::kernel::LaunchOptions,
) -> Result<(Session, CdpClient)> {
    let session = Session::open(space, launch).await?;
    let client = CdpClient::connect_page(session.client.ws_url(), Some(session.client.target_id()))
        .await
        .map_err(|e| AbError::cdp(format!("GUI 二次 attach 失败: {e}")))?;
    Ok((session, client))
}

fn pick_port() -> Result<u16> {
    for offset in 0..10u16 {
        let port = GUI_PORT_BASE + offset;
        if std::net::TcpListener::bind(("127.0.0.1", port)).is_ok() {
            return Ok(port);
        }
    }
    Err(AbError::other(format!(
        "{GUI_PORT_BASE}-{} 都被占用，GUI 服务起不来",
        GUI_PORT_BASE + 9
    )))
}

/// `Page.startScreencast` 主循环。
///
/// 0.6.0：**不再**每 2 秒无脑 stop/start。只在三种情况下重启：
/// * 切 Space / 手动 resize（`hub.screencast_gen` 变了）；
/// * CDP 事件流断开（`rx.recv()` 返回 Closed）；
/// * 启动失败（2 秒退避后重试）。
async fn screencast(hub: Arc<Hub>) {
    loop {
        let generation = hub.screencast_gen.load(Ordering::Relaxed);
        let client = hub.client();
        let mut rx = client.subscribe();
        match client
            .page_call(
                "Page.startScreencast",
                json!({
                    "format": "jpeg",
                    "quality": 60,
                    "maxWidth": 1600,
                    "maxHeight": 1000,
                    "everyNthFrame": 1,
                }),
            )
            .await
        {
            Ok(_) => {
                hub.screencast_starts.fetch_add(1, Ordering::Relaxed);
                hub.log("截图推流已启动（JPEG q=60）");
            }
            Err(e) => {
                hub.log(format!("startScreencast 失败: {e}"));
                tokio::time::sleep(Duration::from_secs(2)).await;
                continue;
            }
        }

        let mut last_log = std::time::Instant::now();
        let mut count: u64 = 0;
        let mut reason = "断连";
        loop {
            tokio::select! {
                event = rx.recv() => match event {
                    Ok(event) => {
                        let method = event.get("method").and_then(Value::as_str).unwrap_or("");
                        if method != "Page.screencastFrame" {
                            continue;
                        }
                        let params = event.get("params").cloned().unwrap_or(Value::Null);
                        let sid = params.get("sessionId").and_then(Value::as_u64).unwrap_or_default();
                        let data = params.get("data").and_then(Value::as_str).unwrap_or("");
                        if let Ok(jpeg) = base64::Engine::decode(
                            &base64::engine::general_purpose::STANDARD,
                            data.as_bytes(),
                        ) {
                            hub.push_frame(jpeg);
                            count += 1;
                        }
                        // 不 ack 就不会有下一帧。
                        let _ = client
                            .page_call("Page.screencastFrameAck", json!({"sessionId": sid}))
                            .await;
                        if last_log.elapsed() > Duration::from_secs(10) {
                            let fps = count as f64 / last_log.elapsed().as_secs_f64();
                            hub.log(format!("推流 {fps:.1} fps（累计 {count} 帧）"));
                            last_log = std::time::Instant::now();
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(_) => break,
                },
                _ = tokio::time::sleep(Duration::from_millis(500)) => {
                    if hub.screencast_gen.load(Ordering::Relaxed) != generation {
                        reason = "切换 Space / resize";
                        break;
                    }
                }
            }
        }

        let _ = client.page_call("Page.stopScreencast", Value::Null).await;
        hub.log(format!("推流重启（{reason}）"));
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
}
