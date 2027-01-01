//! GUI 壳（tauri 2）：左 Space 列表、中实时画面、右事件日志，外加危险动作审批通道。
//!
//! 设计取舍：
//! * 后端**不再另开一个 CDP 连接**：agent 操作（CLI/MCP）每次都是短命进程，
//!   GUI 通过 [`control::Hub`] 让它们把「危险动作待审批」登记进来、阻塞等待人工决定；
//! * 画面走 `Page.startScreencast`（JPEG，质量 60，只推变化帧），前端用
//!   `data:image/jpeg;base64,…` 直接贴图；鼠标/键盘转发走 `Input.dispatch*`；
//! * 审批：`--approve` = 直接放行；`--approve gui` = 等 GUI 里的人点（GUI 不在线即拒绝）。

mod app;
mod hub;
mod input;
mod routes;
mod routes_probe;
mod server;
mod ws;

use std::path::PathBuf;

use reticle_core::control;
use reticle_core::error::{AbError, Result};
use reticle_core::kernel::LaunchOptions;

#[derive(Debug, Clone)]
pub struct GuiConfig {
    pub space: String,
    pub launch: LaunchOptions,
    pub control_dir: PathBuf,
    /// 本地服务端口；`None` 时从 18100 起找一个空闲的
    pub port: Option<u16>,
    /// 验收模式：不创建窗口，只跑本地服务 + 推流（脚本用它测端点）
    pub no_window: bool,
}

impl GuiConfig {
    fn from_args() -> Self {
        let mut space = "default".to_string();
        let mut kernel: Option<PathBuf> = None;
        let mut headless = false;
        let mut port: Option<u16> = None;
        let mut no_window = false;
        let mut args = std::env::args().skip(1);
        while let Some(arg) = args.next() {
            // 同时支持 `--chrome PATH` 与 `--chrome=PATH`：后者在命令行里
            // 带空格的路径更不容易被启动器拆开（Windows 上踩过）。
            if let Some((key, value)) = arg.split_once('=') {
                match key {
                    "--space" => space = value.to_string(),
                    "--chrome" => kernel = Some(PathBuf::from(value)),
                    "--port" => port = value.parse().ok(),
                    _ => eprintln!("忽略未知参数: {arg}"),
                }
                continue;
            }
            match arg.as_str() {
                "--space" => {
                    if let Some(v) = args.next() {
                        space = v;
                    }
                }
                "--chrome" => kernel = args.next().map(PathBuf::from),
                "--headless" => headless = true,
                "--no-window" => no_window = true,
                "--headful" | "--headed" => headless = false,
                "--port" => port = args.next().and_then(|v| v.parse().ok()),
                other => {
                    eprintln!("忽略未知参数: {other}");
                }
            }
        }
        Self {
            space,
            launch: LaunchOptions {
                kernel_path: kernel,
                headless,
                ..LaunchOptions::default()
            },
            control_dir: control::control_dir(),
            port,
            no_window,
        }
    }
}

fn main() -> Result<()> {
    let config = GuiConfig::from_args();
    let _log_guard = reticle_core::logging::init(Some("info"));

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|e| AbError::other(format!("初始化 tokio 运行时失败: {e}")))?;

    tracing::info!(space = %config.space, control = %config.control_dir.display(), "GUI 启动");
    app::run(runtime, config)
}
