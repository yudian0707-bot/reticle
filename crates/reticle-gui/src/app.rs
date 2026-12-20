//! tauri 2 应用：窗口 + 截图推流 + 本地服务。
//!
//! 进程结构：
//! * tauri 主线程跑窗口（WebView2 加载 `ui/index.html`，页面自己连 `127.0.0.1:<port>/ws`）；
//! * 一个 tokio 线程跑本地 HTTP/WS 服务（[`crate::server`]）与 CDP 推流；
//! * 关闭窗口时**不杀 Space**：只停推流、退出进程；Space 进程与 profile 都在，
//!   重开 GUI 会重新 attach 同一个 tab（判据 4）。

use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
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
    let _ = launch.headless;
    let control_dir = config.control_dir.clone();

    // 先拿到会话（会按需拉起内核），失败就直接报错，不弹一个空窗口。
    let (session, client) = runtime.block_on(async {
        let session = Session::open(&space, &launch).await?;
        let client =
            CdpClient::connect_page(session.client.ws_url(), Some(session.client.target_id()))
                .await
                .map_err(|e| AbError::cdp(format!("GUI 二次 attach 失败: {e}")))?;
        Ok::<_, AbError>((session, client))
    })?;

    let (events, _) = tokio::sync::broadcast::channel(256);
    let hub = Arc::new(Hub {
        space: space.clone(),
        client: Arc::new(client),
        frame: Mutex::new(None),
        frame_at_ms: std::sync::atomic::AtomicU64::new(0),
        events,
        frames_seen: std::sync::atomic::AtomicU64::new(0),
        running: AtomicBool::new(false),
        approval_shown: Mutex::new(None),
    });
    hub.log(format!(
        "已连接 Space `{space}`（内核 pid={} port={}）",
        session.state.pid, session.state.port
    ));

    let port = match config.port {
        Some(port) => port,
        None => pick_port()?,
    };
    let hub_for_server = hub.clone();
    let control_for_server = control_dir.clone();
    let server_thread = std::thread::Builder::new()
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

    drop(server_thread);
    Ok(())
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

/// `Page.startScreencast` 主循环：帧事件 → 推给 Hub；同时应付 `Page.frameScreencastFrameAck`。
async fn screencast(hub: Arc<Hub>) {
    let mut rx = hub.client.subscribe();
    if let Err(e) = hub
        .client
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
        hub.log(format!("startScreencast 失败: {e}"));
        return;
    }
    hub.log("截图推流已启动（JPEG q=60）");

    let mut last_log = std::time::Instant::now();
    let mut count: u64 = 0;
    loop {
        match tokio::time::timeout(Duration::from_secs(2), rx.recv()).await {
            Ok(Ok(event)) => {
                let method = event.get("method").and_then(Value::as_str).unwrap_or("");
                if method != "Page.screencastFrame" {
                    continue;
                }
                let params = event.get("params").cloned().unwrap_or(Value::Null);
                let sid = params
                    .get("sessionId")
                    .and_then(Value::as_u64)
                    .unwrap_or_default();
                let data = params.get("data").and_then(Value::as_str).unwrap_or("");
                if let Ok(jpeg) = base64::Engine::decode(
                    &base64::engine::general_purpose::STANDARD,
                    data.as_bytes(),
                ) {
                    hub.push_frame(jpeg);
                    count += 1;
                }
                // 不 ack 就不会有下一帧。
                let _ = hub
                    .client
                    .page_call("Page.screencastFrameAck", json!({"sessionId": sid}))
                    .await;

                if last_log.elapsed() > Duration::from_secs(10) {
                    let fps = count as f64 / last_log.elapsed().as_secs_f64();
                    hub.log(format!("推流 {fps:.1} fps（累计 {count} 帧）"));
                    last_log = std::time::Instant::now();
                }
            }
            _ => {
                // 2 秒没帧：页面可能停了；补一次非空 ack 路径的恢复请求。
                let _ = hub
                    .client
                    .page_call("Page.stopScreencast", Value::Null)
                    .await;
                let _ = hub
                    .client
                    .page_call(
                        "Page.startScreencast",
                        json!({"format": "jpeg", "quality": 60, "everyNthFrame": 1}),
                    )
                    .await;
            }
        }
    }
}
