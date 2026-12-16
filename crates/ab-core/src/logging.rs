//! 结构化日志：`tracing` → 控制台（stderr）+ 文件（`%LOCALAPPDATA%\agent-browser\logs\`）。

use tracing_subscriber::fmt::writer::BoxMakeWriter;
use tracing_subscriber::prelude::*;
use tracing_subscriber::EnvFilter;

/// 日志初始化后必须被调用方持有到进程退出，否则文件 appender 的后台线程会被提前关闭。
pub struct LogGuard {
    _file_guard: tracing_appender::non_blocking::WorkerGuard,
}

/// 初始化日志。
///
/// - 控制台：默认 `info`，`RUST_LOG` 或 `-v`（debug）可覆盖；
/// - 文件：始终 `debug` 起步，便于事后排查。
pub fn init(level: Option<&str>) -> LogGuard {
    init_with(level, false)
}

/// 同 [`init`]，`json = true` 时文件日志写成 JSON Lines（每行一个对象，便于机器消费）。
pub fn init_with(level: Option<&str>, json: bool) -> LogGuard {
    let env_filter = std::env::var("RUST_LOG")
        .ok()
        .filter(|v| !v.trim().is_empty());
    let console_filter = EnvFilter::new(
        env_filter
            .clone()
            .unwrap_or_else(|| level.unwrap_or("info").to_string()),
    );
    let file_filter = EnvFilter::new(env_filter.unwrap_or_else(|| "debug".to_string()));

    let console_layer = tracing_subscriber::fmt::layer()
        .with_writer(BoxMakeWriter::new(
            std::io::stderr as fn() -> std::io::Stderr,
        ))
        .with_target(false)
        .with_filter(console_filter);

    let logs_dir = crate::paths::logs_dir();
    let _ = crate::paths::ensure_dir(&logs_dir);
    let appender = tracing_appender::rolling::daily(&logs_dir, "agent-browser.log");
    let (file_writer, file_guard) = tracing_appender::non_blocking(appender);
    let file_layer = if json {
        tracing_subscriber::fmt::layer()
            .json()
            .with_writer(file_writer)
            .with_ansi(false)
            .with_target(true)
            .with_filter(file_filter)
            .boxed()
    } else {
        tracing_subscriber::fmt::layer()
            .with_writer(file_writer)
            .with_ansi(false)
            .with_target(true)
            .with_filter(file_filter)
            .boxed()
    };

    let _ = tracing_subscriber::registry()
        .with(console_layer)
        .with(file_layer)
        .try_init();

    tracing::debug!(
        version = crate::VERSION,
        logs_dir = %logs_dir.display(),
        "日志已初始化"
    );

    LogGuard {
        _file_guard: file_guard,
    }
}
