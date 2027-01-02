use clap::Subcommand;
use std::path::PathBuf;

#[derive(Debug, Subcommand)]
pub enum WebmcpAction {
    /// 列出页面注册的工具
    List,
    /// 调用一个工具
    Invoke {
        /// 工具名
        name: String,
        /// 参数 JSON（默认 {}）
        #[arg(long)]
        args: Option<String>,
        /// 放行跨源工具（默认拒绝，退出码 5）
        #[arg(long)]
        allow_cross_origin: bool,
    },
}

/// `space` 子命令。
#[derive(Debug, Subcommand)]
pub enum SpaceAction {
    /// 新建（或复用）Space 并拉起内核
    New {
        /// Space 名
        name: String,
        /// 复制另一个 Space 的 profile 作为初始状态（要求源 Space 已关闭）
        #[arg(long, value_name = "SPACE")]
        copy_from: Option<String>,
    },
    /// 列出所有 Space：pid / 端口 / 标签数 / 运行时长 / 空闲时长
    List,
    /// TTL 回收器（常驻）：空闲超过 TTL 的 Space 内核被关掉，profile 保留。
    /// 隐藏命令：部署侧用 `RETICLE_TTL_SECS=<秒> reticle space reap` 常驻启动，不进 agent 契约。
    #[command(hide = true)]
    Reap {
        /// 只跑一轮就退出（验收/排查用）；缺省为常驻循环
        #[arg(long)]
        once: bool,
    },
    /// 关闭 Space（杀掉内核进程树；默认保留 profile 里的登录态）
    Close {
        /// Space 名
        name: String,
        /// 同时删除 profile 目录（cookie / 登录态一起没）
        #[arg(long)]
        purge: bool,
    },
}

/// `flow` 子命令（0.7.0）。
#[derive(Debug, Subcommand)]
pub enum FlowAction {
    /// 校验流程文件（结构 + 每步可构造 + 列出模板变量）
    Validate { file: PathBuf },
    /// 打印流程总览：步数 / 变量 / 每步 op 与目标（不做任何页面动作）
    Inspect { file: PathBuf },
    /// 回放流程文件（targets 依次降级；全不命中即停）
    Run {
        file: PathBuf,
        /// 模板变量 `k=v`（可重复；值支持 `@file`）
        #[arg(long = "var", value_name = "K=V")]
        vars: Vec<String>,
        /// 严格观测：步骤触发网络失败 / console 错误 / 页面异常即失败停机
        #[arg(long)]
        strict_observe: bool,
        /// 1-indexed 断点续跑：跳过前 N-1 步
        #[arg(long, value_name = "N")]
        from_step: Option<usize>,
        /// 写出一份自包含 HTML 回放报告（失败步内嵌截图）
        #[arg(long, value_name = "OUT")]
        report: Option<PathBuf>,
    },
}

/// `profile` 子命令（0.6.0）。
#[derive(Debug, Subcommand)]
pub enum ProfileAction {
    /// 启动（或复用）一个持久化真浏览器，并把当前 Space 接管过去（mode=attached）
    Launch {
        /// profile 名（字母/数字/-/_），目录在 <RETICLE_HOME>/user-profiles/<name>
        name: String,
        /// 固定调试端口（默认 9222）
        #[arg(long)]
        port: Option<u16>,
        /// 启动后打开的地址（默认 about:blank）
        #[arg(long)]
        url: Option<String>,
    },
}

/// `observe` 分组子命令（0.11.0：收敛 network / console / errors / har）。
#[derive(Debug, Subcommand)]
pub enum ObserveAction {
    /// 看这个 Space 最近抓到的网络请求
    Network {
        /// 只看失败（4xx/5xx / 连接失败）
        #[arg(long)]
        failed: bool,
        /// 只打印条数
        #[arg(long)]
        count: bool,
        /// 清空事件文件
        #[arg(long)]
        clear: bool,
        /// 最多显示多少条
        #[arg(long, default_value_t = 50)]
        limit: usize,
        /// 看单条详情（seq）
        #[arg(long)]
        id: Option<u64>,
    },
    /// 看这个 Space 最近的控制台输出
    Console {
        /// 只打印条数
        #[arg(long)]
        count: bool,
        /// 清空事件文件
        #[arg(long)]
        clear: bool,
        /// 最多显示多少条
        #[arg(long, default_value_t = 50)]
        limit: usize,
        /// 只看某个级别（log/info/warn/error/debug）
        #[arg(long)]
        level: Option<String>,
    },
    /// 看这个 Space 最近的页面异常
    Errors {
        /// 只打印条数
        #[arg(long)]
        count: bool,
        /// 清空事件文件
        #[arg(long)]
        clear: bool,
        /// 最多显示多少条
        #[arg(long, default_value_t = 50)]
        limit: usize,
    },
    /// 把 network 事件导成 HAR（可被 Chrome DevTools 导入）
    Har {
        /// 输出 HAR 文件路径
        #[arg(short = 'o', long)]
        out: PathBuf,
        /// 只导出最近 N 条（0 = 全部）
        #[arg(long, default_value_t = 0)]
        limit: usize,
    },
}

/// `assert` 分组子命令（0.11.0：收敛 assert-text / assert-url / assert-selector）。
#[derive(Debug, Subcommand)]
pub enum AssertAction {
    /// 断言：文本包含/等于
    Text {
        /// 目标元素（ref 或定位符；省略=整页 body 文本）
        #[arg(long)]
        target: Option<String>,
        /// 期望文本（支持 @file）
        #[arg(long)]
        text: String,
        /// 匹配方式：contains（默认）或 exact
        #[arg(long, default_value = "contains")]
        mode: String,
        /// 取反
        #[arg(long)]
        negate: bool,
    },
    /// 断言：当前 URL 包含子串或匹配正则
    Url {
        /// 期望包含的子串
        #[arg(long)]
        contains: Option<String>,
        /// 期望匹配的正则
        #[arg(long)]
        regex: Option<String>,
        /// 取反
        #[arg(long)]
        negate: bool,
    },
    /// 断言：选择器 exists / visible / count
    Selector {
        /// 目标（ref 或定位符）
        target: String,
        /// exists（默认） / visible / count
        #[arg(long, default_value = "exists")]
        state: String,
        /// count 时的期望数量
        #[arg(long)]
        count: Option<u64>,
        /// 取反
        #[arg(long)]
        negate: bool,
    },
}

/// `cookies` 子命令。
#[derive(Debug, Subcommand)]
pub enum CookiesAction {
    /// 只测解密能力：报告加密方案统计，不输出任何 cookie 值
    Probe {
        /// edge / chrome / chromium（默认全部扫）
        #[arg(long, value_name = "KIND")]
        from: Option<String>,
        /// profile 名（默认 Default）
        #[arg(long, value_name = "NAME")]
        profile: Option<String>,
    },
    /// 导入 cookie 到当前（或 --space 指定的）Space
    Import {
        /// edge / chrome / chromium / file:<path>
        #[arg(long, value_name = "SOURCE")]
        from: String,
        /// 浏览器 profile 名（默认 Default）
        #[arg(long, value_name = "NAME")]
        profile: Option<String>,
        /// 只导入这些域（可重复；按后缀匹配）
        #[arg(long, value_name = "SUFFIX")]
        domain: Vec<String>,
        /// 最多导入多少条（0 = 不限）
        #[arg(long, default_value_t = 0)]
        limit: usize,
        /// 只报告会导入什么，不真正写进浏览器
        #[arg(long)]
        dry_run: bool,
        /// 同时打印每条 cookie 的名字（值始终打码）
        #[arg(long)]
        verbose: bool,
    },
    /// 把当前 Space 的 cookie 导出成 JSON 文件
    Export {
        /// 输出路径
        #[arg(short = 'o', long, value_name = "PATH")]
        out: PathBuf,
        /// 只导出这些域（可重复；按后缀匹配）
        #[arg(long, value_name = "SUFFIX")]
        domain: Vec<String>,
    },
    /// 列出当前 Space 的 cookie（值默认打码）
    List {
        /// 只看这些域（可重复；按后缀匹配）
        #[arg(long, value_name = "SUFFIX")]
        domain: Vec<String>,
        /// 打印明文值（默认 `***`）
        #[arg(long)]
        show_values: bool,
    },
}
