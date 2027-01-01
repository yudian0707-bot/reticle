//! tauri 2 应用（GUI 3.0）：窗口 + 截图推流 + 本地服务。
//!
//! * 帧传递用 `tokio::sync::watch`（只保最新一帧）；
//! * 推流代际改成 `watch` 频道：`select!` 里 `gen_rx.changed()` 立刻响应
//!   切 Space / resize，不再被活跃 >2fps 的帧流饿死；
//! * 每帧的 `metadata.deviceWidth/Height` 记录成视口元数据，随帧和 `/api/state` 下发。

use std::sync::Arc;
use std::time::{Duration, Instant};

use reticle_core::cdp::CdpClient;
use reticle_core::error::{AbError, Result};
use reticle_core::space::Session;
use serde_json::{json, Value};
use tauri::{WebviewUrl, WebviewWindowBuilder};

use crate::hub::Hub;
use crate::server;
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
    let token = server::fresh_token();
    let hub = Hub::new(
        space.clone(),
        client,
        launch.clone(),
        frame_tx,
        events,
        token,
    );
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

/// 从 `Page.screencastFrame` 的 params 里抽 `metadata.deviceWidth/Height`。
fn viewport_of(params: &Value) -> (u32, u32) {
    let meta = match params.get("metadata") {
        Some(m) => m,
        None => return (0, 0),
    };
    let w = meta.get("deviceWidth").and_then(Value::as_u64).unwrap_or(0) as u32;
    let h = meta
        .get("deviceHeight")
        .and_then(Value::as_u64)
        .unwrap_or(0) as u32;
    (w, h)
}

fn decode_frame(params: &Value) -> Option<Vec<u8>> {
    let data = params.get("data").and_then(Value::as_str)?;
    base64::Engine::decode(&base64::engine::general_purpose::STANDARD, data.as_bytes()).ok()
}

/// `Page.startScreencast` 主循环（GUI 3.0：watch 代际防饥饿 + metadata 视口 + FPS 清零）。
async fn screencast(hub: Arc<Hub>) {
    use std::sync::atomic::Ordering;
    loop {
        let (generation, mut gen_rx) = hub.gen_watch();
        // Obscura 无头引擎不支持 screencast：静默待机（不刷错误日志），等切 Space/resize。
        let is_obscura = reticle_core::space::SpaceState::load(&hub.space())
            .map(|s| s.kernel_kind == "obscura")
            .unwrap_or(false);
        if is_obscura {
            tokio::select! {
                _ = gen_rx.changed() => continue,
                _ = tokio::time::sleep(Duration::from_secs(5)) => continue,
            }
        }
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
        if hub.gen_now() != generation {
            // 启动期间已经切了 Space / resize：直接重来，别漏掉这次代际变化。
            let _ = client.page_call("Page.stopScreencast", Value::Null).await;
            continue;
        }

        let mut last_log = Instant::now();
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
                        let (vw, vh) = viewport_of(&params);
                        hub.set_viewport(vw, vh);
                        if let Some(jpeg) = decode_frame(&params) {
                            hub.push_frame(jpeg);
                            count += 1;
                        }
                        // 不 ack 就不会有下一帧。
                        let _ = client
                            .page_call("Page.screencastFrameAck", json!({"sessionId": sid}))
                            .await;
                        if last_log.elapsed() > Duration::from_secs(10) {
                            let fps = count as f64 / last_log.elapsed().as_secs_f64();
                            hub.log(format!("推流 {fps:.1} fps（10s 均值）"));
                            last_log = Instant::now();
                            count = 0;
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(_) => break,
                },
                changed = gen_rx.changed() => {
                    if changed.is_err() || *gen_rx.borrow() != generation {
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
