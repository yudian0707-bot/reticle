//! 低频全局参数（从 args.rs 拆出，保持单文件 ≤600 行）。

use clap::Args;

/// 低频全局参数（日志 / 兼容 no-op）。
#[derive(Debug, Clone, Default, Args)]
pub struct MiscOpts {
    /// 已废弃的兼容参数：现默认已 headless，传入为 no-op
    #[arg(long, global = true, help_heading = "全局参数")]
    pub headless: bool,

    /// 输出调试日志
    #[arg(long, global = true, short = 'v', help_heading = "全局参数")]
    pub verbose: bool,

    /// 文件日志写成 JSON Lines（结构化日志，S6）
    #[arg(long = "log-json", global = true, help_heading = "全局参数")]
    pub log_json: bool,
}
