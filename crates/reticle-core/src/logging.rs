//! 结构化日志：`tracing` → 控制台（stderr）+ 文件（`%LOCALAPPDATA%\reticle\logs\`）。

use tracing_subscriber::fmt::writer::BoxMakeWriter;
use tracing_subscriber::prelude::*;
use tracing_subscriber::EnvFilter;

/// 日志初始化后必须被调用方持有到进程退出，否则文件 appender 的后台线程会被提前关闭。
pub struct LogGuard {
    /// 只有开了文件日志才有；纯控制台模式是 `None`（不起后台写盘线程）。
    _file_guard: Option<tracing_appender::non_blocking::WorkerGuard>,
}

/// 初始化日志。
///
/// - 控制台：默认 `info`，`RUST_LOG` 或 `-v`（debug）可覆盖；
/// - 文件：始终 `debug` 起步，便于事后排查。
pub fn init(level: Option<&str>) -> LogGuard {
    init_with(level, false)
}

/// 是否需要落文件日志（0.6.0）：短命令默认不写盘，只有显式要求 / 常驻服务才写。
pub fn file_logging_wanted(verbose: bool, json: bool, resident: bool) -> bool {
    verbose || json || resident || std::env::var_os("RETICLE_LOG_FILE").is_some()
}

/// 同 [`init`]，`json = true` 时文件日志写成 JSON Lines（每行一个对象，便于机器消费）。
pub fn init_with(level: Option<&str>, json: bool) -> LogGuard {
    init_with_file(level, json, true)
}

/// 同 [`init_with`]，但可以显式关掉文件日志（短 CLI 命令用）。
pub fn init_with_file(level: Option<&str>, json: bool, file_logging: bool) -> LogGuard {
    let env_filter = std::env::var("RUST_LOG")
        .ok()
        .filter(|v| !v.trim().is_empty());
    // 默认只打 warn（0.6.0）：短命令的 stderr 应该是安静的，`-v` 才看 info/debug。
    let console_filter = EnvFilter::new(
        env_filter
            .clone()
            .unwrap_or_else(|| level.unwrap_or("warn").to_string()),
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
    let mut file_guard = None;

    let registry = tracing_subscriber::registry().with(console_layer);
    if file_logging {
        // 保留最近 7 个日志文件（0.6.0）：长期跑 CLI / 常驻服务不会把 C 盘写满。
        let appender = tracing_appender::rolling::Builder::new()
            .rotation(tracing_appender::rolling::Rotation::DAILY)
            .filename_prefix("reticle.log")
            .max_log_files(7)
            .build(&logs_dir)
            .unwrap_or_else(|_| {
                tracing_appender::rolling::RollingFileAppender::new(
                    tracing_appender::rolling::Rotation::DAILY,
                    &logs_dir,
                    "reticle.log",
                )
            });
        let (file_writer, guard) = tracing_appender::non_blocking(appender);
        file_guard = Some(guard);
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
        let _ = registry.with(file_layer).try_init();
        tracing::debug!(
            version = crate::VERSION,
            logs_dir = %logs_dir.display(),
            "日志已初始化（文件 + 控制台）"
        );
    } else {
        let _ = registry.try_init();
        tracing::debug!(version = crate::VERSION, "日志已初始化（仅控制台）");
    }

    LogGuard {
        _file_guard: file_guard,
    }
}
