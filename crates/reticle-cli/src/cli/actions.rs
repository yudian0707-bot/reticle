use clap::{Args, Subcommand};
use std::path::PathBuf;

/// `skills` 子命令（0.11.0 Wave 3）：版本锁定内置 Skill 读取与多端 Harness 安装。
#[derive(Debug, Subcommand)]
pub enum SkillsAction {
    /// 打印内置版本锁定 Skill（core | mcp | flow）
    Get {
        /// core（默认完整 SKILL.md）| mcp | flow
        topic: Option<String>,
    },
    /// 一键安装 Skill 到 Claude / Codex / Cursor / Agents 目录
    Install {
        /// 目标 harness：claude | codex | cursor | agents | all
        #[arg(long, default_value = "agents")]
        harness: String,
        /// 安装到用户主目录（默认当前项目目录）
        #[arg(long)]
        global: bool,
        /// 覆盖安装根目录（隔离测试 / 自定义路径）
        #[arg(long, value_name = "DIR")]
        dir: Option<PathBuf>,
    },
}

/// `memory` 子命令（0.11.0 Wave 3）：本地零云端站点记忆。
#[derive(Debug, Subcommand)]
pub enum MemoryAction {
    /// 查看指定域名的本地站点记忆
    Show {
        /// 域名或 URL（例：example.com）
        domain: String,
    },
    /// 保存或追加站点记忆（支持文本、@file 或 --file - 读 stdin）
    Save {
        /// 域名或 URL
        domain: String,
        /// 记忆内容（支持 @file；或用 --file 传路径/-）
        content: Option<String>,
        /// 从文件或 `-`（stdin）读取记忆内容
        #[arg(long, value_name = "PATH|-")]
        file: Option<PathBuf>,
        /// 追加到既有记忆末尾（默认覆盖）
        #[arg(long)]
        append: bool,
    },
    /// 列出全部已保存的站点记忆
    List,
    /// 删除指定域名或全部站点记忆
    Clear {
        /// 要清除的域名
        domain: Option<String>,
        /// 清空全部站点记忆
        #[arg(long)]
        all: bool,
    },
}

/// `reticle diff` 参数集合（保持 args_cmd.rs ≤ 600 行）。
#[derive(Debug, Clone, Args)]
pub struct DiffArgs {
    /// 左侧目标（URL 或本地快照文本 / PNG 文件）
    pub left: String,
    /// 右侧目标（URL 或本地快照文本 / PNG 文件）
    pub right: String,
    /// 比对模式：snapshot（结构快照，默认）| visual（纯 Rust PNG 像素比对）
    #[arg(long, default_value = "snapshot")]
    pub mode: String,
    /// 允许的最大差异百分比（0..=100；默认 snapshot=0.0 / visual=0.1）
    #[arg(long)]
    pub threshold: Option<f64>,
    /// 差异超过 threshold 时返回非零退出码 1（CI 门禁）
    #[arg(long = "fail-on-diff")]
    pub fail_on_diff: bool,
    /// visual 模式下输出朱红差异高亮 PNG 路径
    #[arg(short = 'o', long, value_name = "PNG")]
    pub out: Option<PathBuf>,
    /// visual 模式下单通道像素容差（0..=255，默认 8，抗抗锯齿抖动）
    #[arg(long, default_value_t = 8)]
    pub tolerance: u8,
}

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
