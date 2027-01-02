use super::engine::EngineOpts;
use super::misc_opts::MiscOpts;
use super::net_opts::NetOpts;
use clap::Parser;
use std::path::PathBuf;

/// 专供 AI agent 使用的浏览器外壳。
#[derive(Debug, Parser)]
#[command(
    name = "reticle",
    bin_name = "reticle",
    version,
    about = "专供 AI agent 使用的浏览器外壳 · The browser an agent can aim",
    long_about = None,
    subcommand_precedence_over_arg = true
)]
pub struct Cli {
    /// Space 名（每个 Space = 独立内核进程 + 独立 user-data-dir + 独立端口）
    #[arg(
        long,
        global = true,
        default_value = "default",
        value_name = "NAME",
        help_heading = "全局参数"
    )]
    pub space: String,

    /// 全局引擎参数（--engine / --obscura）
    #[command(flatten)]
    pub engine_opts: EngineOpts,

    /// 低频全局参数（verbose / log-json / 兼容 headless）
    #[command(flatten)]
    pub misc_opts: MiscOpts,

    /// 全局网络防护（--block-trackers / --block-private-network）
    #[command(flatten)]
    pub net_opts: NetOpts,

    /// 输出单行 JSON 到 stdout
    #[arg(long, global = true, help_heading = "全局参数")]
    pub json: bool,

    /// 输出机器可读 CLI 结构 JSON（可附在任意子命令后）
    #[arg(long = "help-json", global = true, help_heading = "全局参数")]
    pub help_json: bool,

    /// 从 UTF-8 文件读取定位符（去 BOM 与末尾单换行；MSYS/PowerShell 中文参数免疫）
    #[arg(
        long = "target-file",
        global = true,
        value_name = "PATH",
        help_heading = "高级/内核参数"
    )]
    pub target_file: Option<PathBuf>,

    /// 显式指定内核可执行文件（默认优先 Chrome，回退 Edge）
    #[arg(
        long,
        global = true,
        value_name = "PATH",
        help_heading = "高级/内核参数"
    )]
    pub chrome: Option<PathBuf>,

    /// 追加给内核的参数（可重复；例如 --chrome-arg=--enable-features=WebMCP）
    #[arg(
        long = "chrome-arg",
        global = true,
        value_name = "ARG",
        help_heading = "高级/内核参数"
    )]
    pub chrome_args: Vec<String>,

    /// 显示内核窗口（默认无头 headless；需要人工接管/看画面时显式传）
    #[arg(
        long = "headful",
        alias = "headed",
        global = true,
        help_heading = "全局参数"
    )]
    pub headful: bool,

    /// 允许导航的域名（可重复；自动包含子域）。不传 = 不限制
    #[arg(
        long = "allow-domain",
        global = true,
        value_name = "HOST",
        help_heading = "高级/内核参数"
    )]
    pub allow_domain: Vec<String>,

    /// allowlist 文件（每行一个域名，`#` 开头为注释）
    #[arg(
        long,
        global = true,
        value_name = "PATH",
        help_heading = "高级/内核参数"
    )]
    pub allowlist: Option<PathBuf>,

    /// 跳过常驻 serve，强制走直连（排查用）
    #[arg(long, global = true, help_heading = "高级/内核参数")]
    pub direct: bool,

    /// 让该 Space 接管已在运行的浏览器（等价于先执行 `connect <target>`；Space 已 attach 时直接复用）
    #[arg(
        long,
        global = true,
        value_name = "PORT|URL|WS",
        help_heading = "高级/内核参数"
    )]
    pub cdp: Option<String>,

    /// 自动发现本机 Chrome/Edge 并接管（等价 `connect --auto-connect`；仅当 Space 尚未 attach 时执行）
    #[arg(long = "auto-connect", global = true, help_heading = "高级/内核参数")]
    pub auto_connect: bool,

    /// 动作后附带页面观测：网络失败 / console / 页面异常（折进 --json 的 observe 字段）
    #[arg(long, global = true, help_heading = "全局参数")]
    pub observe: bool,

    /// 把这次命令录进 flow 文件（可重复追加；见 `reticle flow`）
    #[arg(long, global = true, value_name = "FILE", help_heading = "全局参数")]
    pub record: Option<PathBuf>,

    /// 危险动作审批：true=直接放行，gui=等 GUI 里人工确认；不传=拒绝
    /// （`--approve` 裸写等价于 true；写在子命令前/后都行）
    #[arg(
        long,
        global = true,
        value_name = "true|gui",
        num_args = 0..=1,
        default_missing_value = "true",
        help_heading = "全局参数"
    )]
    pub approve: Option<String>,

    #[command(subcommand)]
    pub cmd: Command,
}

pub use super::args_cmd::Command;
