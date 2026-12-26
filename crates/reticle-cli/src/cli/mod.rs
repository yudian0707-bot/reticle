//! CLI 契约实现（`docs/spec-s0-s1.md`）。
//!
//! ```text
//! reticle --version
//! reticle serve [--port 8787] [--token <t>]
//! reticle doctor
//! reticle open <url> [--space default] [--json]
//! reticle title [--space default]
//! reticle url   [--space default]
//! reticle snapshot [--space default] [--format text|json] [--scope page|viewport] [--diff]
//! reticle click <ref|@ref|ref=N|selector|text=…|xpath=…> [--space default] [--diff]
//! reticle type <ref|selector> <text> [--space default] [--diff]
//! reticle press <Key> [--space default] [--diff]
//! reticle scroll <up|down|top|bottom|N> [--space default] [--diff]
//! reticle screenshot [--space default] [-o path.png]
//! reticle evaluate <expression>     # S1 附加：供验收脚本断言页面状态
//! reticle hover <target> | dblclick <target>
//! reticle drag <from> <to>
//! reticle select <target> <value>
//! reticle upload <target> <file>...
//! reticle dialog accept|dismiss
//! reticle fetch <url> [--method GET|POST] [--body <str>] [--header "K: V"]...
//! reticle wait-for [--selector S | --text T | --fn EXPR | --url SUBSTR] [--timeout-ms N]
//! reticle script [--file ops.json]  # 从 stdin / 文件读 op 数组，按顺序执行
//! ```

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use clap::{Parser, Subcommand};
use reticle_core::action::{self, ScrollSpec, Target};
use reticle_core::agent::{self, Policy};
use reticle_core::cdp::CdpClient;
use reticle_core::cookie::{self, BrowserKind, Cookie, CookieFile};
use reticle_core::error::{AbError, Result};
use reticle_core::kernel::{detect, LaunchOptions};
use reticle_core::paths;
use reticle_core::snapshot::{self, Scope};
use reticle_core::space::{Session, SpaceState};
mod doctor;
mod flow;
mod gui;
use doctor::*;
use flow::*;
use gui::*;
mod connect;
mod cookies;
mod observe;
mod profile;
mod space;
mod webmcp;
use connect::*;
use cookies::*;
use observe::*;
use profile::*;
use serde_json::{json, Value};
use space::*;
use webmcp::*;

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

    /// 输出单行 JSON 到 stdout
    #[arg(long, global = true, help_heading = "全局参数")]
    pub json: bool,

    /// 显式指定内核可执行文件（默认优先 Chrome，回退 Edge）
    #[arg(long, global = true, value_name = "PATH", help_heading = "全局参数")]
    pub chrome: Option<PathBuf>,

    /// 追加给内核的参数（可重复；例如 --chrome-arg=--enable-features=WebMCP）
    #[arg(
        long = "chrome-arg",
        global = true,
        value_name = "ARG",
        help_heading = "全局参数"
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

    /// 已废弃的兼容参数：现默认已 headless，传入为 no-op
    #[arg(long, global = true, help_heading = "全局参数")]
    pub headless: bool,

    /// 输出调试日志
    #[arg(long, global = true, short = 'v', help_heading = "全局参数")]
    pub verbose: bool,

    /// 允许导航的域名（可重复；自动包含子域）。不传 = 不限制
    #[arg(
        long = "allow-domain",
        global = true,
        value_name = "HOST",
        help_heading = "全局参数"
    )]
    pub allow_domain: Vec<String>,

    /// allowlist 文件（每行一个域名，`#` 开头为注释）
    #[arg(long, global = true, value_name = "PATH", help_heading = "全局参数")]
    pub allowlist: Option<PathBuf>,

    /// 文件日志写成 JSON Lines（结构化日志，S6）
    #[arg(long = "log-json", global = true, help_heading = "全局参数")]
    pub log_json: bool,

    /// 跳过常驻 serve，强制走直连（排查用）
    #[arg(long, global = true, help_heading = "全局参数")]
    pub direct: bool,

    /// 让该 Space 接管已在运行的浏览器（等价于先执行 `connect <target>`；Space 已 attach 时直接复用）
    #[arg(
        long,
        global = true,
        value_name = "PORT|URL|WS",
        help_heading = "全局参数"
    )]
    pub cdp: Option<String>,

    /// 自动发现本机 Chrome/Edge 并接管（等价 `connect --auto-connect`；仅当 Space 尚未 attach 时执行）
    #[arg(long = "auto-connect", global = true, help_heading = "全局参数")]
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

/// 子命令集合。
#[derive(Debug, Subcommand)]
pub enum Command {
    /// 启动本地 HTTP 服务
    Serve {
        /// 监听端口（只绑 127.0.0.1）
        #[arg(long, default_value_t = 8787)]
        port: u16,
        /// 除 /health 外需要的 Bearer token
        #[arg(long)]
        token: Option<String>,
    },
    /// 环境自检
    Doctor,
    /// 打开 URL（支持裸域名与本地文件路径）
    Open {
        /// 目标 URL / 域名 / 本地文件路径
        url: String,
    },
    /// 打印当前页面标题
    Title,
    /// 打印当前页面 URL
    Url,
    /// 打印压缩后的页面结构
    Snapshot {
        /// 输出格式：text 或 json
        #[arg(long, default_value = "text")]
        format: String,
        /// 采集范围：page（整个文档，默认）或 viewport（仅视口）
        #[arg(long, default_value = "page")]
        scope: String,
        /// 关闭「无名 clickable 折叠」（金标回归 / 排查用）
        #[arg(long)]
        raw_clickable: bool,
        /// 局部快照：只采集这个 ref 或 CSS 选择器对应的子树
        #[arg(long)]
        root: Option<String>,
        /// 跳过 closed shadow root 的整树扫描
        #[arg(long)]
        no_closed_shadow: bool,
        /// 只回传相对上一次快照的变化（无变化输出 unchanged）
        #[arg(long)]
        diff: bool,
    },
    /// 点击元素
    Click {
        /// ref（21 / @21 / ref=21）或 CSS / role= / href= 定位符
        target: String,
        /// 动作后输出差分（无变化输出 unchanged）
        #[arg(long)]
        diff: bool,
    },
    /// 往元素里输入文本
    Type {
        /// ref（21 / @21 / ref=21）或 CSS / role= / href= 定位符
        target: String,
        /// 要输入的文本
        #[arg(allow_hyphen_values = true)]
        text: String,
        /// 动作后输出差分（无变化输出 unchanged）
        #[arg(long)]
        diff: bool,
    },
    /// 发送按键（Enter/Tab/Escape/Arrow*/F1-F12/单字符）
    Press {
        /// 键名
        key: String,
        /// 动作后输出差分（无变化输出 unchanged）
        #[arg(long)]
        diff: bool,
    },
    /// 滚动页面
    Scroll {
        /// up / down / top / bottom / 像素数
        direction: String,
        /// 动作后输出差分（无变化输出 unchanged）
        #[arg(long)]
        diff: bool,
    },
    /// 截图并落盘 PNG
    Screenshot {
        /// 输出路径（默认 %LOCALAPPDATA%\reticle\screenshots\）
        #[arg(short = 'o', long, value_name = "PATH")]
        out: Option<PathBuf>,
    },
    /// 在页面里执行 JS 表达式（S1 附加，供验收断言）
    Evaluate {
        /// JS 表达式
        expression: String,
    },
    /// 接管已在运行的浏览器（Chrome/Edge）：connect <port|url|ws> 或 connect --auto-connect
    ///
    /// 接管后该 Space 标记为 mode=attached：所有命令照常可用，但 reticle 永不 taskkill / 关闭它；
    /// `space reap` 输出 skip_attached，`space close` 只断开接管。
    Connect {
        /// 端口（9222）/ host:port / http://host:port / ws://…/devtools/browser/…（也可用全局 --cdp 传）
        target: Option<String>,
        /// 指定 --auto-connect 要读 DevToolsActivePort 的 user-data-dir（测试 / 非默认 profile 用）
        #[arg(long, value_name = "DIR")]
        user_data_dir: Option<PathBuf>,
        /// 钉住一个标签页：`--pin-tab` = 默认标签页；`--pin-tab 2` = 第 2 个；也收 targetId / URL / 标题片段。
        /// 被关掉报 tab_gone；被别的 Space 钉住或标签页无响应报 tab_locked
        #[arg(long, value_name = "TARGET", num_args = 0..=1, default_missing_value = "")]
        pin_tab: Option<String>,
        /// 等 Chrome 144+「允许远程调试」确认框的最长秒数（默认：--auto-connect 25s，显式端口 10s）
        #[arg(long, value_name = "SECS")]
        consent_timeout: Option<u64>,
        /// 授权超时 / 被拒时怎么办：fail（默认，退出码 3）| fallback（降级为 reticle 托管的隔离内核）
        #[arg(long, value_name = "MODE", default_value = "fail")]
        on_timeout: String,
    },
    /// Space 生命周期（S3）：new / list / close
    Space {
        #[command(subcommand)]
        action: SpaceAction,
    },
    /// 列出所有 Space（等价 `space list`）
    Spaces,
    /// 看这个 Space 最近抓到的网络请求（observe v2）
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
    /// WebMCP：读/调用页面注册的工具（内核加 --chrome-arg=--enable-features=WebMCP）
    Webmcp {
        #[command(subcommand)]
        action: WebmcpAction,
    },
    /// 把 network 事件导成 HAR（可被 Chrome DevTools 导入）
    Har {
        #[arg(short = 'o', long)]
        out: std::path::PathBuf,
        /// 只导出最近 N 条（0 = 全部）
        #[arg(long, default_value_t = 0)]
        limit: usize,
    },
    /// 等待条件成立（S4）：选择器 / 文本 / JS 表达式 / URL 包含，四选一
    WaitFor {
        /// CSS 选择器
        #[arg(long)]
        selector: Option<String>,
        /// 页面文本片段
        #[arg(long)]
        text: Option<String>,
        /// JS 表达式：轮询它，为真即返回（waitForFunction）
        #[arg(long = "fn", value_name = "EXPR", allow_hyphen_values = true)]
        fn_expr: Option<String>,
        /// 等 location.href 包含这个串（waitForURL）
        #[arg(long, value_name = "SUBSTR")]
        url: Option<String>,
        /// 超时（毫秒）
        #[arg(long, default_value_t = 10_000)]
        timeout_ms: u64,
    },
    /// 列出当前 Space 的标签页（S4）
    Tabs,
    /// 多标签页：list / new [url] / switch <序号|targetId|url片段> / close [targetId]
    Tab {
        /// list（默认）| new | switch | close
        #[arg(default_value = "list")]
        action: String,
        /// switch/close 的目标（序号从 1 开始 / targetId 前缀 / url 或标题片段）
        target: Option<String>,
        /// `new` 的初始地址（缺省 about:blank）
        url: Option<String>,
    },
    /// 直接转发一条 CDP 命令（S4）
    CdpRaw {
        /// CDP 方法名，如 Page.getLayoutMetrics
        method: String,
        /// JSON 对象参数（默认 {}）
        #[arg(long, default_value = "{}")]
        params: String,
        /// 走 browser 级连接（默认 page session）
        #[arg(long)]
        browser: bool,
    },
    /// 把鼠标移到元素中心（不点击）
    Hover {
        /// ref（21 / @21 / ref=21）或 CSS / role= / href= / text= / xpath= 定位符
        target: String,
        /// 动作后输出差分（无变化输出 unchanged）
        #[arg(long)]
        diff: bool,
    },
    /// 高亮元素（CDP Overlay 叠加层，不往页面 DOM 里塞节点）
    Highlight {
        /// ref（21 / @21 / ref=21）或 CSS / role= / href= / text= / xpath= 定位符
        target: String,
        /// 高亮停留时间（毫秒）
        #[arg(long, default_value_t = 800)]
        duration_ms: u64,
    },
    /// 双击元素
    Dblclick {
        /// ref（21 / @21 / ref=21）或 CSS / role= / href= / text= / xpath= 定位符
        target: String,
        /// 动作后输出差分（无变化输出 unchanged）
        #[arg(long)]
        diff: bool,
    },
    /// 拖拽：从 from 元素拖到 to 元素
    Drag {
        /// 起点元素（ref 或定位符）
        from: String,
        /// 终点元素（ref 或定位符）
        to: String,
        /// 动作后输出差分（无变化输出 unchanged）
        #[arg(long)]
        diff: bool,
    },
    /// 对 <select> 选中一个 option（按 value 或可见文本）
    Select {
        /// <select> 元素（ref 或定位符）
        target: String,
        /// option 的 value 或可见文本
        #[arg(allow_hyphen_values = true)]
        value: String,
        /// 动作后输出差分（无变化输出 unchanged）
        #[arg(long)]
        diff: bool,
    },
    /// 给 <input type=file> 设文件（setInputFiles）
    Upload {
        /// <input type=file> 元素（ref 或定位符）
        target: String,
        /// 文件路径（可多个；目标没 multiple 时只能传一个）
        #[arg(required = true, value_name = "FILE")]
        files: Vec<String>,
        /// 动作后输出差分（无变化输出 unchanged）
        #[arg(long)]
        diff: bool,
    },
    /// 处理 JS 对话框：accept / dismiss
    Dialog {
        /// accept（接受）或 dismiss（取消）
        action: String,
    },
    /// 在页面上下文里用 fetch() 发请求（带 cookie）
    Fetch {
        /// 目标 URL（可写相对路径，按页面地址解析）
        url: String,
        /// HTTP 方法：GET/POST/PUT/PATCH/DELETE/HEAD
        #[arg(long, default_value = "GET")]
        method: String,
        /// 请求体（GET/HEAD 不能带）
        #[arg(long, allow_hyphen_values = true)]
        body: Option<String>,
        /// 请求头，形如 "Content-Type: application/json"（可重复）
        #[arg(long = "header", value_name = "Key: Value")]
        headers: Vec<String>,
    },
    /// 多步批量执行：读 JSON 数组里的多条 op，按顺序在同一个 Space 上跑
    Script {
        /// op 数组的 JSON 文件（缺省从 stdin 读）
        #[arg(long, value_name = "PATH")]
        file: Option<PathBuf>,
    },
    /// 性能打点：动作往返 / snapshot 的 P50/P95（S6）
    #[command(hide = true)]
    Bench {
        /// 每类操作重复次数
        #[arg(long, default_value_t = 30)]
        iterations: usize,
        /// 页面 URL（默认本地 18095 测试站点）
        #[arg(long)]
        url: Option<String>,
        /// 用来打点 click/type 的元素选择器
        #[arg(long, default_value = "input#username")]
        target: String,
    },
    /// MCP server（stdio JSON-RPC，S4）
    Mcp {
        /// 只列出全部 20 个工具定义
        #[arg(long)]
        list: bool,
        /// 用 jsonschema 校验全部工具 schema
        #[arg(long)]
        validate: bool,
        /// 用 Streamable HTTP 提供 MCP（POST /mcp），默认 stdio
        #[arg(long)]
        http: bool,
        /// HTTP 监听端口（只绑 127.0.0.1）
        #[arg(long, default_value_t = 8788)]
        port: u16,
        /// HTTP Bearer token（缺失/错误返回 401）
        #[arg(long)]
        token: Option<String>,
        /// 工具档位：core（经典 20）| full（默认 24：+ tab/observe_query/webmcp/highlight）
        #[arg(long, default_value = "full")]
        tools: String,
        /// 额外注册 connect 工具（接管已在运行的浏览器；第 25 个）
        #[arg(long)]
        allow_attach: bool,
    },
    /// 图形控制台（reticle-gui）：实时画面 + 地址栏 + 标签页 + Aim 准星取元素
    Gui {
        /// GUI 本地服务端口（默认从 18100 起找空闲）
        #[arg(long)]
        port: Option<u16>,
        /// 验收模式：不创建窗口，只跑本地服务（脚本用）
        #[arg(long, hide = true)]
        no_window: bool,
    },
    /// 轻录放：validate / run 流程文件
    Flow {
        #[command(subcommand)]
        action: FlowAction,
    },
    /// 持久化 profile：launch <name> [--port 9222] [--url <url>]
    Profile {
        #[command(subcommand)]
        action: ProfileAction,
    },
    /// Cookie：读取 Chrome/Edge 库、跨 Space 导出/导入（S3）
    Cookies {
        #[command(subcommand)]
        action: CookiesAction,
    },
    /// 本地确定性测试站点（S3 验收用，隐藏命令）
    #[command(name = "testserver", hide = true)]
    TestServer {
        /// 监听端口
        #[arg(long, default_value_t = 8899)]
        port: u16,
    },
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
    /// 回放流程文件（targets 依次降级；全不命中即停）
    Run {
        file: PathBuf,
        /// 模板变量 `k=v`（可重复）
        #[arg(long = "var", value_name = "K=V")]
        vars: Vec<String>,
        /// 严格观测：步骤触发网络失败 / console 错误 / 页面异常即失败停机
        #[arg(long)]
        strict_observe: bool,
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

/// 渲染上下文：全局参数 + 内核启动选项。
pub(crate) struct Ctx {
    space: String,
    json: bool,
    launch: LaunchOptions,
    policy: Policy,
    approve: action::Approval,
    /// `--approve` 的原始值（转发给 serve 时原样带上）
    approve_raw: Option<String>,
    /// `--direct`：强制直连
    direct: bool,
}

impl Ctx {
    /// 输出单行 JSON。
    fn emit_json(&self, value: &Value) {
        match serde_json::to_string(value) {
            Ok(text) => println!("{text}"),
            Err(e) => eprintln!("序列化输出失败: {e}"),
        }
    }

    /// `--json` 时输出 JSON，否则输出人类可读文本。
    fn emit(&self, value: Value, human: impl AsRef<str>) {
        if self.json {
            self.emit_json(&value);
        } else {
            println!("{}", human.as_ref().trim_end());
        }
    }

    /// 打开（必要时自动拉起）Space 会话。
    async fn session(&self) -> Result<Session> {
        Session::open(&self.space, &self.launch).await
    }

    /// `--approve` 原始值（转发给 serve）。
    fn approve_flag(&self) -> Option<&str> {
        self.approve_raw.as_deref()
    }
}

/// 解析全局参数并分发子命令。
/// `space reap` 的同步入口：main.rs 对 reap **不建 tokio runtime**，
/// 因为 reaper 的关闭路径自己建临时 runtime 发 `Browser.close`，在外层 runtime
/// 的 async 上下文里再嵌套 runtime 会 panic（两种姿势都实测炸过）。
/// 其余命令走 [`run`]（async，正常 runtime）。
pub fn run_reap(cli: Cli) -> Result<u8> {
    match cli.cmd {
        Command::Space {
            action: SpaceAction::Reap { once },
        } => space_reap(once, cli.json),
        _ => unreachable!("main.rs 只把 space reap 路由到这里"),
    }
}

pub async fn run(cli: Cli) -> Result<u8> {
    let launch = LaunchOptions {
        kernel_path: cli.chrome.clone(),
        headless: !cli.headful,
        extra_args: cli.chrome_args.clone(),
        ..LaunchOptions::default()
    };
    // 全局 --space 与 space 子命令用同一套命名规则：只允许 [A-Za-z0-9_-]。
    // 不校验的话 "a b" 会被 sanitize 成 a_b 与真正的 a_b 撞同一个状态文件。
    if paths::sanitize(&cli.space) != cli.space {
        return Err(AbError::BadArg(format!(
            "Space 名只能包含 [A-Za-z0-9_-]，收到: {}",
            cli.space
        )));
    }
    let mut allow = cli.allow_domain.clone();
    if let Some(path) = &cli.allowlist {
        let text = std::fs::read_to_string(path).map_err(|e| {
            AbError::BadArg(format!("读不到 allowlist 文件 {}: {e}", path.display()))
        })?;
        allow.extend(text.lines().map(str::to_string));
    }
    let direct = cli.direct
        || std::env::var("RETICLE_DIRECT").is_ok_and(|v| {
            let v = v.trim().to_ascii_lowercase();
            v == "1" || v == "true" || v == "yes"
        });
    let cdp_flag = cli.cdp.clone();
    let auto_connect_flag = cli.auto_connect;
    let ctx = Ctx {
        space: cli.space.clone(),
        json: cli.json,
        launch,
        policy: {
            let mut policy = Policy::new(allow)
                .with_observe(cli.observe)
                .with_webmcp(cli.chrome_args.iter().any(|a| a.contains("WebMCP")));
            policy.record = cli.record.clone();
            policy
        },
        approve: action::Approval::from_flag(cli.approve.as_deref().unwrap_or(""))?,
        approve_raw: cli.approve.clone(),
        direct,
    };

    // 全局 `--cdp <target>` / `--auto-connect`：Space 还没 attach 时先接管（已 attach 则直接复用）。
    // `connect` 子命令自己处理目标，跳过这一步。
    let skip_pre_attach = matches!(
        cli.cmd,
        Command::Connect { .. }
            | Command::Space { .. }
            | Command::Spaces
            | Command::Doctor
            | Command::Serve { .. }
            | Command::Mcp { .. }
            | Command::Gui { .. }
            | Command::TestServer { .. }
    );
    if !skip_pre_attach && (cdp_flag.is_some() || auto_connect_flag) {
        ensure_attached_from_flags(&ctx, cdp_flag.clone(), auto_connect_flag).await?;
    }

    match cli.cmd {
        Command::Serve { port, token } => serve(&ctx, port, token).await,
        Command::Doctor => doctor(&ctx).await,
        Command::Connect {
            target,
            user_data_dir,
            pin_tab,
            consent_timeout,
            on_timeout,
        } => {
            connect_cmd(
                &ctx,
                target,
                user_data_dir,
                pin_tab,
                consent_timeout,
                &on_timeout,
                cdp_flag,
                auto_connect_flag,
            )
            .await
        }
        Command::Open { url } => open(&ctx, &url).await,
        Command::Title => title(&ctx).await,
        Command::Url => url(&ctx).await,
        Command::Snapshot {
            format,
            scope,
            diff,
            raw_clickable,
            root,
            no_closed_shadow,
        } => {
            snapshot_cmd(
                &ctx,
                &format,
                &scope,
                diff,
                raw_clickable,
                root.clone(),
                no_closed_shadow,
            )
            .await
        }
        Command::Click { target, diff } => click(&ctx, &target, diff).await,
        Command::Type { target, text, diff } => type_cmd(&ctx, &target, &text, diff).await,
        Command::Press { key, diff } => press(&ctx, &key, diff).await,
        Command::Scroll { direction, diff } => scroll(&ctx, &direction, diff).await,
        Command::Screenshot { out } => screenshot(&ctx, out.as_deref()).await,
        Command::Evaluate { expression } => evaluate(&ctx, &expression).await,
        Command::Space { action } => space_cmd(&ctx, action).await,
        Command::Spaces => space_list(&ctx).await,
        Command::Network {
            failed,
            count,
            clear,
            limit,
            id,
        } => network_cmd(&ctx, failed, count, clear, limit, id),
        Command::Console {
            count,
            clear,
            limit,
            level,
        } => console_cmd(&ctx, count, clear, limit, level.as_deref()),
        Command::Errors {
            count,
            clear,
            limit,
        } => errors_cmd(&ctx, count, clear, limit),
        Command::Har { out, limit } => har_cmd(&ctx, &out, limit),
        Command::Webmcp { action } => webmcp_cmd(&ctx, action).await,
        Command::Flow { action } => flow_cmd(&ctx, action).await,
        Command::Profile { action } => match action {
            ProfileAction::Launch { name, port, url } => {
                profile_launch_cmd(&ctx, &name, port, url.as_deref()).await
            }
        },
        Command::Cookies { action } => cookies_cmd(&ctx, action).await,
        Command::WaitFor {
            selector,
            text,
            fn_expr,
            url,
            timeout_ms,
        } => wait_for_cmd(&ctx, selector, text, fn_expr, url, timeout_ms).await,
        Command::Tabs => tabs_cmd(&ctx).await,
        Command::Tab {
            action,
            target,
            url,
        } => {
            run_op(
                &ctx,
                agent::cmd::Op::Tab {
                    action,
                    target,
                    url,
                },
            )
            .await
        }
        Command::CdpRaw {
            method,
            params,
            browser,
        } => cdp_raw_cmd(&ctx, &method, &params, browser).await,
        Command::Hover { target, diff } => hover_cmd(&ctx, &target, diff).await,
        Command::Highlight {
            target,
            duration_ms,
        } => highlight_cmd(&ctx, &target, duration_ms).await,
        Command::Dblclick { target, diff } => dblclick_cmd(&ctx, &target, diff).await,
        Command::Drag { from, to, diff } => drag_cmd(&ctx, &from, &to, diff).await,
        Command::Select {
            target,
            value,
            diff,
        } => select_cmd(&ctx, &target, &value, diff).await,
        Command::Upload {
            target,
            files,
            diff,
        } => upload_cmd(&ctx, &target, &files, diff).await,
        Command::Dialog { action } => dialog_cmd(&ctx, &action).await,
        Command::Fetch {
            url,
            method,
            body,
            headers,
        } => fetch_cmd(&ctx, &url, &method, body.as_deref(), &headers).await,
        Command::Script { file } => script_cmd(&ctx, file.as_deref()).await,
        Command::Bench {
            iterations,
            url,
            target,
        } => bench_cmd(&ctx, iterations, url.as_deref(), &target).await,
        Command::Mcp {
            list,
            validate,
            http,
            port,
            token,
            tools,
            allow_attach,
        } => {
            mcp_cmd(
                &ctx,
                list,
                validate,
                http,
                port,
                token,
                &tools,
                allow_attach,
            )
            .await
        }
        Command::Gui { port, no_window } => gui_cmd(&ctx, port, no_window).await,
        Command::TestServer { port } => crate::testserver::serve(port).await,
    }
}

pub(crate) async fn serve(ctx: &Ctx, port: u16, token: Option<String>) -> Result<u8> {
    println!(
        "reticle {} · http://127.0.0.1:{port}",
        reticle_core::VERSION
    );
    match detect::detect_kernel(ctx.launch.kernel_path.as_deref()) {
        Ok(k) => println!(
            "内核: {} ({}, {})",
            k.path.display(),
            k.kind.as_str(),
            k.version
        ),
        Err(e) => println!("内核: 未探测到（浏览器类命令会以退出码 3 失败）: {e}"),
    }
    println!(
        "鉴权: {}",
        match token.as_deref() {
            Some(_) => "Bearer token（/health 除外）",
            None => "无",
        }
    );
    println!("数据目录: {}", paths::root_dir().display());

    reticle_api::serve(reticle_api::ServeConfig {
        port,
        token,
        launch: ctx.launch.clone(),
    })
    .await?;
    Ok(0)
}

/// 打开 URL：导航 → readyState → **等 DOM 静默** → 把「可能不是最终形态」的信号
/// 明确回报。
///
/// 为什么 open 必须自己等静默（而不是让调用方 sleep）：验收脚本、agent 都是
/// 「open 完立刻 snapshot」，这些空档本来就不该由调用方去猜。实测 bing 搜索页在
/// readyState=complete 之后仍有 0.5–1.0 s 的持续 DOM 变动，那段时间里拍的快照
/// 是半成品（元素被换、ref 表对不上）。
pub(crate) async fn open(ctx: &Ctx, raw_url: &str) -> Result<u8> {
    run_op(
        ctx,
        agent::cmd::Op::Open {
            url: raw_url.to_string(),
        },
    )
    .await
}

pub(crate) async fn title(ctx: &Ctx) -> Result<u8> {
    run_op(ctx, agent::cmd::Op::Title).await
}

pub(crate) async fn url(ctx: &Ctx) -> Result<u8> {
    run_op(ctx, agent::cmd::Op::Url).await
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn snapshot_cmd(
    ctx: &Ctx,
    format: &str,
    scope: &str,
    diff: bool,
    raw_clickable: bool,
    root: Option<String>,
    no_closed_shadow: bool,
) -> Result<u8> {
    run_op(
        ctx,
        agent::cmd::Op::Snapshot {
            format: format.to_string(),
            scope: scope.to_string(),
            diff,
            raw_clickable,
            root: root.clone(),
            no_closed_shadow,
        },
    )
    .await
}

pub(crate) async fn click(ctx: &Ctx, raw_target: &str, diff: bool) -> Result<u8> {
    run_op(
        ctx,
        agent::cmd::Op::Click {
            target: raw_target.to_string(),
            diff,
        },
    )
    .await
}

pub(crate) async fn type_cmd(ctx: &Ctx, raw_target: &str, text: &str, diff: bool) -> Result<u8> {
    run_op(
        ctx,
        agent::cmd::Op::Type {
            target: raw_target.to_string(),
            text: text.to_string(),
            diff,
        },
    )
    .await
}

pub(crate) async fn press(ctx: &Ctx, key: &str, diff: bool) -> Result<u8> {
    run_op(
        ctx,
        agent::cmd::Op::Press {
            key: key.to_string(),
            diff,
        },
    )
    .await
}

pub(crate) async fn scroll(ctx: &Ctx, direction: &str, diff: bool) -> Result<u8> {
    run_op(
        ctx,
        agent::cmd::Op::Scroll {
            direction: direction.to_string(),
            diff,
        },
    )
    .await
}

pub(crate) async fn screenshot(ctx: &Ctx, out: Option<&Path>) -> Result<u8> {
    run_op(
        ctx,
        agent::cmd::Op::Screenshot {
            out: out.map(|p| p.display().to_string()),
        },
    )
    .await
}

pub(crate) async fn evaluate(ctx: &Ctx, expression: &str) -> Result<u8> {
    run_op(
        ctx,
        agent::cmd::Op::Evaluate {
            expression: expression.to_string(),
        },
    )
    .await
}

// ---------------------------------------------------------------------------
// S4：wait_for / tabs / cdp_raw / MCP
// ---------------------------------------------------------------------------

pub(crate) async fn wait_for_cmd(
    ctx: &Ctx,
    selector: Option<String>,
    text: Option<String>,
    fn_expr: Option<String>,
    url: Option<String>,
    timeout_ms: u64,
) -> Result<u8> {
    run_op(
        ctx,
        agent::cmd::Op::WaitFor {
            selector,
            text,
            fn_expr,
            url,
            timeout_ms,
        },
    )
    .await
}

pub(crate) async fn tabs_cmd(ctx: &Ctx) -> Result<u8> {
    run_op(ctx, agent::cmd::Op::Tabs).await
}

pub(crate) async fn cdp_raw_cmd(
    ctx: &Ctx,
    method: &str,
    raw_params: &str,
    browser: bool,
) -> Result<u8> {
    let params: Value = serde_json::from_str(raw_params)
        .map_err(|e| AbError::BadArg(format!("--params 不是合法 JSON: {e}")))?;
    run_op(
        ctx,
        agent::cmd::Op::CdpRaw {
            method: method.to_string(),
            params,
            browser,
        },
    )
    .await
}

// ---------------------------------------------------------------------------
// S9：动作面补齐（hover / dblclick / drag / select / upload / dialog / fetch）+ script
// ---------------------------------------------------------------------------

pub(crate) async fn hover_cmd(ctx: &Ctx, target: &str, diff: bool) -> Result<u8> {
    run_op(
        ctx,
        agent::cmd::Op::Hover {
            target: target.to_string(),
            diff,
        },
    )
    .await
}

pub(crate) async fn highlight_cmd(ctx: &Ctx, target: &str, duration_ms: u64) -> Result<u8> {
    run_op(
        ctx,
        agent::cmd::Op::Highlight {
            target: target.to_string(),
            duration_ms,
        },
    )
    .await
}

pub(crate) async fn dblclick_cmd(ctx: &Ctx, target: &str, diff: bool) -> Result<u8> {
    run_op(
        ctx,
        agent::cmd::Op::DblClick {
            target: target.to_string(),
            diff,
        },
    )
    .await
}

pub(crate) async fn drag_cmd(ctx: &Ctx, from: &str, to: &str, diff: bool) -> Result<u8> {
    run_op(
        ctx,
        agent::cmd::Op::Drag {
            from: from.to_string(),
            to: to.to_string(),
            diff,
        },
    )
    .await
}

pub(crate) async fn select_cmd(ctx: &Ctx, target: &str, value: &str, diff: bool) -> Result<u8> {
    run_op(
        ctx,
        agent::cmd::Op::Select {
            target: target.to_string(),
            value: value.to_string(),
            diff,
        },
    )
    .await
}

pub(crate) async fn upload_cmd(
    ctx: &Ctx,
    target: &str,
    files: &[String],
    diff: bool,
) -> Result<u8> {
    // 路径在 CLI 侧就转绝对路径：转发给常驻 serve 时，相对路径会按 serve 的 cwd 解析
    // （不是命令所在的目录），传绝对值两条路才一致。
    let files: Vec<String> = files
        .iter()
        .map(|f| {
            std::path::absolute(f)
                .map(|p| p.display().to_string())
                .unwrap_or_else(|_| f.clone())
        })
        .collect();
    run_op(
        ctx,
        agent::cmd::Op::Upload {
            target: target.to_string(),
            files,
            diff,
        },
    )
    .await
}

pub(crate) async fn dialog_cmd(ctx: &Ctx, action: &str) -> Result<u8> {
    run_op(
        ctx,
        agent::cmd::Op::Dialog {
            action: action.to_string(),
        },
    )
    .await
}

pub(crate) async fn fetch_cmd(
    ctx: &Ctx,
    url: &str,
    method: &str,
    body: Option<&str>,
    headers: &[String],
) -> Result<u8> {
    run_op(
        ctx,
        agent::cmd::Op::Fetch {
            url: url.to_string(),
            method: method.to_string(),
            body: body.map(str::to_string),
            headers: headers.to_vec(),
        },
    )
    .await
}

/// `script`：读 JSON（`--file` 或 stdin）→ 解析成 op 列表 → 交给同一套执行入口。
///
/// 转发给 serve 时整段只走一次 HTTP（一条 CDP 长连接内按序执行），比 shell 里连着
/// 调 N 次 CLI 省掉 N 次「起进程 + 连 CDP + 等稳定」。
pub(crate) async fn script_cmd(ctx: &Ctx, file: Option<&Path>) -> Result<u8> {
    let text = match file {
        Some(path) => std::fs::read_to_string(path)
            .map_err(|e| AbError::BadArg(format!("读不到 script 文件 {}: {e}", path.display())))?,
        None => {
            use tokio::io::AsyncReadExt as _;
            let mut buf = String::new();
            let mut stdin = tokio::io::stdin();
            stdin
                .read_to_string(&mut buf)
                .await
                .map_err(|e| AbError::BadArg(format!("读 stdin 失败: {e}")))?;
            buf
        }
    };
    let ops = parse_script_ops(&text)?;
    run_op(ctx, agent::cmd::Op::Script { ops }).await
}

/// 把 script 的 JSON 文本解析成 op 列表。
///
/// 接受两种写法：op 对象**数组**（标准），或**单个 op 对象**（省一层方括号，方便
/// `echo '{"op":"title"}' | reticle script`）。每条 op 都要求是对象且带 `op` 字段。
pub(crate) fn parse_script_ops(text: &str) -> Result<Vec<agent::cmd::Op>> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Err(AbError::BadArg(
            "script 需要从 stdin 或 --file 读一段 JSON：op 对象数组，形如 [{\"op\":\"open\",\"url\":\"https://…\"}]"
                .to_string(),
        ));
    }
    let value: Value = serde_json::from_str(trimmed)
        .map_err(|e| AbError::BadArg(format!("script 输入不是合法 JSON: {e}")))?;
    match value {
        Value::Array(items) => items
            .into_iter()
            .enumerate()
            .map(|(index, item)| {
                serde_json::from_value::<agent::cmd::Op>(item).map_err(|e| {
                    AbError::BadArg(format!("script 第 {} 条 op 解析失败: {e}", index + 1))
                })
            })
            .collect(),
        Value::Object(_) => Ok(vec![serde_json::from_value::<agent::cmd::Op>(value)
            .map_err(|e| AbError::BadArg(format!("script 的单条 op 解析失败: {e}")))?]),
        other => Err(AbError::BadArg(format!(
            "script 需要 op 对象数组（形如 [{{\"op\":\"open\",\"url\":\"…\"}}]），收到: {other}"
        ))),
    }
}

// ---------------------------------------------------------------------------
// 统一出入口：先走常驻 serve，miss 就回退直连（两条路共用 agent::cmd::exec）
// ---------------------------------------------------------------------------

/// 命令是否按 `--json` 渲染（`snapshot --format json` 强制 JSON）。
pub(crate) fn op_want_json(op: &agent::cmd::Op, global_json: bool) -> bool {
    match op {
        agent::cmd::Op::Snapshot { format, .. } => {
            format.eq_ignore_ascii_case("json") || global_json
        }
        _ => global_json,
    }
}

/// 单条命令的执行入口。
///
/// 1. 有 serve 就转发（命中即返回；serve 输出的 stdout 与直连逐字节一致）；
/// 2. 没有 serve / 连不上 / 响应坏 → 直连（`--direct` 强制走这条）；
/// 3. serve 真的执行了命令并报错 → 原样返回错误，**不重放**（避免 click 跑两次）。
pub(crate) async fn run_op(ctx: &Ctx, op: agent::cmd::Op) -> Result<u8> {
    // 参数/策略错误在拉起内核之前就报（与 S1/S2 的退出码语义一致）。
    agent::cmd::precheck(&ctx.policy, &op)?;
    let want_json = op_want_json(&op, ctx.json);
    let started = Instant::now();
    // `--record` 必须在本地直连执行：serve 那侧不认识 flow 文件，远端跑完录不到。
    if !ctx.direct && ctx.policy.record.is_none() {
        match crate::remote::try_exec(
            &ctx.space,
            &ctx.policy.allow,
            ctx.approve_flag(),
            &op,
            want_json,
            ctx.policy.observe,
        )
        .await
        {
            Ok(Some(stdout)) => {
                log_route(&op, "server_hit", started);
                print!("{stdout}");
                use std::io::Write as _;
                let _ = std::io::stdout().flush();
                return Ok(0);
            }
            Ok(None) => {}
            Err(e) if !op.has_side_effect() && matches!(e, AbError::Other(_) | AbError::Io(_)) => {
                log_route(&op, "serve_err_fallback", started);
            }
            Err(e) => {
                log_route(&op, "server_err", started);
                return Err(e);
            }
        }
    }
    // 直连：dialog 不能先建完整会话。弹框开着时渲染进程被 JS 阻塞，`Session::open` 里的
    // `Page.enable` / `Runtime.enable` 等不到回应（实测卡满 20 s 超时）；而这条命令只需要
    // 「连 ws + attach + enable + handle」四步，走 `space::DialogChannel` 轻量通道。
    // （serve 命中时不走这里：serve 的缓存会话早就 enable 过 Page，它才接得住弹框。）
    if matches!(op, agent::cmd::Op::Dialog { .. }) {
        let reply = agent::cmd::exec_dialog_light(&ctx.space, &op).await?;
        log_route(&op, "direct_dialog", started);
        print!("{}", reply.render(want_json));
        return Ok(0);
    }
    let mut session = ctx.session().await?;
    let reply = agent::cmd::exec(
        &mut session,
        &ctx.space,
        &ctx.policy,
        ctx.approve,
        op.clone(),
    )
    .await?;
    log_route(
        &op,
        if ctx.direct {
            "direct"
        } else {
            "direct_fallback"
        },
        started,
    );
    print!("{}", reply.render(want_json));
    Ok(0)
}

/// 结构化打点：每条命令一行（`route` = server_hit / direct / direct_fallback / …）。
pub(crate) fn log_route(op: &agent::cmd::Op, route: &str, started: Instant) {
    tracing::info!(
        target: "ab.cli",
        evt = "cmd",
        cmd = op.name(),
        route = %route,
        elapsed_ms = started.elapsed().as_millis() as u64,
        "命令完成"
    );
}

/// 百分位（线性插值；样本少时就是最近的两个）。
pub(crate) fn percentile(sorted: &[u128], p: f64) -> u128 {
    if sorted.is_empty() {
        return 0;
    }
    if sorted.len() == 1 {
        return sorted[0];
    }
    let rank = (p / 100.0) * (sorted.len() - 1) as f64;
    let lo = rank.floor() as usize;
    let hi = rank.ceil() as usize;
    if lo == hi {
        sorted[lo]
    } else {
        let w = rank - lo as f64;
        (sorted[lo] as f64 * (1.0 - w) + sorted[hi] as f64 * w).round() as u128
    }
}

pub(crate) fn summarise(mut samples: Vec<u128>) -> Value {
    samples.sort_unstable();
    json!({
        "n": samples.len(),
        "p50_ms": percentile(&samples, 50.0),
        "p95_ms": percentile(&samples, 95.0),
        "max_ms": samples.last().copied().unwrap_or(0),
    })
}

/// 性能打点：每类操作在同一页面内重复 N 次，报告 P50/P95（毫秒）。
pub(crate) async fn bench_cmd(
    ctx: &Ctx,
    iterations: usize,
    url: Option<&str>,
    target: &str,
) -> Result<u8> {
    let url = url.unwrap_or("http://127.0.0.1:18095/");
    let iterations = iterations.max(1);
    let mut session = ctx.session().await?;
    session.client.navigate(url).await?;
    session.ensure_snapshot().await?;

    let mut click = Vec::new();
    let mut type_ms = Vec::new();
    let mut press = Vec::new();
    let mut scroll = Vec::new();
    let mut evaluate = Vec::new();
    let mut snap = Vec::new();

    let click_target = Target::Selector(target.to_string());
    let type_target = Target::Selector(target.to_string());
    for _ in 0..iterations {
        let t = Instant::now();
        action::click(
            &session.client,
            &click_target,
            None,
            action::Approval::Auto,
            &ctx.space,
        )
        .await?;
        click.push(t.elapsed().as_millis());

        let t = Instant::now();
        action::type_text(&session.client, &type_target, "bench", None).await?;
        type_ms.push(t.elapsed().as_millis());

        let t = Instant::now();
        action::press(&session.client, "Tab").await?;
        press.push(t.elapsed().as_millis());

        let t = Instant::now();
        action::scroll(&session.client, ScrollSpec::parse("down")?).await?;
        scroll.push(t.elapsed().as_millis());

        let t = Instant::now();
        let _ = session.client.evaluate("1 + 1").await?;
        evaluate.push(t.elapsed().as_millis());

        let t = Instant::now();
        let _ = snapshot::capture(
            &session.client,
            snapshot::Options {
                scope: Scope::Page,
                diff: false,
                ..Default::default()
            },
        )
        .await?;
        snap.push(t.elapsed().as_millis());
    }
    session.touch()?;

    let value = json!({
        "ok": true,
        "space": ctx.space,
        "url": url,
        "iterations": iterations,
        "ops": {
            "click": summarise(click),
            "type": summarise(type_ms),
            "press": summarise(press),
            "scroll": summarise(scroll),
            "evaluate": summarise(evaluate),
            "snapshot": summarise(snap),
        },
    });
    let mut human = format!("bench: {iterations} 轮 @ {url}");
    if let Some(ops) = value["ops"].as_object() {
        for (name, stats) in ops {
            human.push_str(&format!(
                "\n  {name:<9} p50={} ms  p95={} ms  max={} ms",
                stats["p50_ms"], stats["p95_ms"], stats["max_ms"]
            ));
        }
    }
    ctx.emit(value, human);
    Ok(0)
}

// ---------------------------------------------------------------------------
// observe v2：network / console / errors / har
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
pub(crate) async fn mcp_cmd(
    ctx: &Ctx,
    list: bool,
    validate: bool,
    http: bool,
    port: u16,
    token: Option<String>,
    tools_tier: &str,
    allow_attach: bool,
) -> Result<u8> {
    let opts = crate::mcp::McpOptions {
        tools: crate::mcp::ToolsTier::parse(tools_tier)?,
        allow_attach,
    };
    if list {
        crate::mcp::print_tools(&opts, ctx.json);
        return Ok(0);
    }
    if validate {
        return crate::mcp::validate_tools();
    }
    if http {
        return crate::mcp::serve_http(
            ctx.space.clone(),
            ctx.launch.clone(),
            ctx.policy.clone(),
            port,
            token,
            opts,
        )
        .await;
    }
    crate::mcp::serve(
        ctx.space.clone(),
        ctx.launch.clone(),
        ctx.policy.clone(),
        opts,
    )
    .await
}

// ---------------------------------------------------------------------------
// 0.6.0：profile launch —— 持久化真浏览器 + 固定端口 + 自动 attach
// ---------------------------------------------------------------------------

/// `reticle connect ...`：接管已有浏览器，并把该 Space 标记为 `mode=attached`。
///
/// 失败时的 `--on-timeout fallback`：授权超时 / 被拒（Chrome 144+ 弹框）时**降级**为
/// reticle 自己托管的隔离内核（独立 profile），并在输出里标 `degraded: true`。
pub(crate) async fn space_cmd(ctx: &Ctx, action: SpaceAction) -> Result<u8> {
    match action {
        SpaceAction::New { name, copy_from } => space_new(ctx, &name, copy_from.as_deref()).await,
        SpaceAction::List => space_list(ctx).await,
        SpaceAction::Reap { once } => space_reap(once, ctx.json),
        SpaceAction::Close { name, purge } => space_close(&name, purge).await,
    }
}

/// 请浏览器自己退出（`Browser.close`），用于 `space close` 前把 cookie 刷进磁盘。
///
/// 返回 `true` 只表示「关闭请求已经发出去」，进程是否真退出由调用方轮询 pid 判断。
pub(crate) async fn request_browser_close(ws_url: &str) -> bool {
    if ws_url.is_empty() {
        return false;
    }
    let attempt = async {
        let client = CdpClient::connect(ws_url).await.ok()?;
        // Browser.close 会立刻断连接，响应常常收不到；请求发出去就算成功。
        let _ = client.browser_call("Browser.close", Value::Null).await;
        Some(())
    };
    tokio::time::timeout(Duration::from_secs(5), attempt)
        .await
        .ok()
        .flatten()
        .is_some()
}

/// 递归复制目录（Space profile 复制用）。
pub(crate) fn copy_dir_recursive(src: &Path, dst: &Path) -> Result<()> {
    if !src.is_dir() {
        return Err(AbError::BadArg(format!("源目录不存在: {}", src.display())));
    }
    paths::ensure_dir(dst)?;
    let entries = std::fs::read_dir(src)
        .map_err(|e| AbError::other(format!("读 {} 失败: {e}", src.display())))?;
    for entry in entries.flatten() {
        let from = entry.path();
        let to = dst.join(entry.file_name());
        if from.is_dir() {
            copy_dir_recursive(&from, &to)?;
        } else {
            std::fs::copy(&from, &to)
                .map_err(|e| AbError::other(format!("复制 {} 失败: {e}", from.display())))?;
        }
    }
    Ok(())
}

pub(crate) fn human_uptime(ms: u64) -> String {
    let secs = ms / 1000;
    let (d, h, m, s) = (
        secs / 86_400,
        (secs % 86_400) / 3600,
        (secs % 3600) / 60,
        secs % 60,
    );
    if d > 0 {
        format!("{d}d{h}h{m}m")
    } else if h > 0 {
        format!("{h}h{m}m")
    } else if m > 0 {
        format!("{m}m{s}s")
    } else {
        format!("{s}s")
    }
}

// ---------------------------------------------------------------------------
// S3：Cookie 读取 / 导入 / 导出
// ---------------------------------------------------------------------------

pub(crate) async fn cookies_probe(
    ctx: &Ctx,
    from: Option<&str>,
    profile: Option<&str>,
) -> Result<u8> {
    let kind = match from {
        Some(raw) => Some(BrowserKind::parse(raw)?),
        None => None,
    };
    let profiles = cookie::discover(kind, profile)?;
    let mut entries = Vec::new();
    for p in &profiles {
        match cookie::read_profile(p) {
            Ok((report, _)) => entries.push(serde_json::to_value(&report)?),
            Err(e) => entries.push(json!({
                "browser": p.browser.as_str(),
                "profile": p.profile_name,
                "error": e.to_string(),
            })),
        }
    }
    if ctx.json {
        ctx.emit_json(&json!({"ok": true, "profiles": entries}));
        return Ok(0);
    }
    for entry in &entries {
        if let Some(err) = entry.get("error").and_then(Value::as_str) {
            println!(
                "{} / {}: 读取失败: {err}",
                entry["browser"].as_str().unwrap_or("?"),
                entry["profile"].as_str().unwrap_or("?")
            );
            continue;
        }
        println!(
            "{} / {}",
            entry["browser"].as_str().unwrap_or("?"),
            entry["profile"].as_str().unwrap_or("?")
        );
        println!(
            "  库: {}（{} 字节）",
            entry["cookies_db"].as_str().unwrap_or("?"),
            entry["db_bytes"].as_u64().unwrap_or(0)
        );
        let schemes = entry["scheme_counts"]
            .as_object()
            .map(|m| {
                m.iter()
                    .map(|(k, v)| format!("{k}={v}"))
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .unwrap_or_default();
        println!(
            "  行数: {}  方案: {}",
            entry["total"].as_u64().unwrap_or(0),
            if schemes.is_empty() { "-" } else { &schemes }
        );
        println!(
            "  key: {}（app_bound_key_present={}）{}",
            entry["key_source"].as_str().unwrap_or("?"),
            entry["app_bound_key_present"].as_bool().unwrap_or(false),
            entry["key_error"]
                .as_str()
                .map(|e| format!(" · 错误: {e}"))
                .unwrap_or_default()
        );
        println!(
            "  解密成功: {}  失败: {}  过期: {}  encrypted_cookies: {}",
            entry["decrypted"].as_u64().unwrap_or(0),
            entry["failed"].as_u64().unwrap_or(0),
            entry["expired"].as_u64().unwrap_or(0),
            entry["vault_rows"]
                .as_u64()
                .map(|v| v.to_string())
                .unwrap_or_else(|| "-".to_string())
        );
        if let Some(failures) = entry["failures"].as_array() {
            for f in failures {
                println!("  失败样本: {}", f.as_str().unwrap_or("?"));
            }
        }
    }
    Ok(0)
}

pub(crate) async fn cookies_import(
    ctx: &Ctx,
    from: &str,
    profile: Option<&str>,
    domains: &[String],
    limit: usize,
    dry_run: bool,
    verbose: bool,
) -> Result<u8> {
    let (source_desc, mut cookies) = if let Some(path) = from.strip_prefix("file:") {
        (
            format!("file:{path}"),
            cookie::read_cookie_file(Path::new(path))?,
        )
    } else {
        let kind = BrowserKind::parse(from)?;
        let profiles = cookie::discover(Some(kind), profile)?;
        let p = &profiles[0];
        let (report, cookies) = cookie::read_profile(p)?;
        let desc = format!(
            "{}:{}（解密 {}/{}，失败 {}，过期 {}）",
            p.browser.as_str(),
            p.profile_name,
            report.decrypted,
            report.total,
            report.failed,
            report.expired
        );
        (desc, cookies)
    };

    let now = now_unix();
    let candidates_before_filter = cookies.len();
    cookies.retain(|c| !c.is_expired(now));
    if !domains.is_empty() {
        cookies.retain(|c| domains.iter().any(|d| c.matches_domain(d)));
    }
    cookies.sort_by(|a, b| {
        (a.domain.as_str(), a.name.as_str(), a.path.as_str()).cmp(&(
            b.domain.as_str(),
            b.name.as_str(),
            b.path.as_str(),
        ))
    });
    cookies.dedup_by(|a, b| a.domain == b.domain && a.name == b.name && a.path == b.path);
    if limit > 0 && cookies.len() > limit {
        cookies.truncate(limit);
    }

    let mut by_domain: BTreeMap<String, usize> = BTreeMap::new();
    for c in &cookies {
        *by_domain.entry(c.domain.clone()).or_default() += 1;
    }

    if dry_run {
        let domains_json: Value = serde_json::to_value(&by_domain)?;
        ctx.emit(
            json!({
                "ok": true,
                "dry_run": true,
                "space": ctx.space,
                "source": source_desc,
                "source_cookies": candidates_before_filter,
                "to_import": cookies.len(),
                "domains": domains_json,
            }),
            format!(
                "[dry-run] 源: {source_desc}\n待导入 {} 条，覆盖 {} 个域",
                cookies.len(),
                by_domain.len()
            ),
        );
        return Ok(0);
    }

    let mut session = ctx.session().await?;
    let before = session.client.get_all_cookies().await?.len();
    let params: Vec<Value> = cookies.iter().map(Cookie::to_cdp).collect();
    let mut injected = 0usize;
    let mut failures: Vec<String> = Vec::new();
    for chunk in params.chunks(100) {
        match session.client.set_cookies(chunk).await {
            Ok(()) => injected += chunk.len(),
            Err(batch_err) => {
                // 批量里只要有一条非法（比如 SameSite=None 却不 Secure），整批会被拒。
                // 退化成逐条写，能写多少写多少，并留下失败原因。
                for one in chunk {
                    if let Err(e) = session.client.set_cookies(std::slice::from_ref(one)).await {
                        if failures.len() < 5 {
                            failures.push(format!(
                                "{} {}: {e}",
                                one["domain"].as_str().unwrap_or("?"),
                                one["name"].as_str().unwrap_or("?")
                            ));
                        }
                    } else {
                        injected += 1;
                    }
                }
                if injected == 0 && failures.is_empty() {
                    failures.push(format!("整批写入失败: {batch_err}"));
                }
            }
        }
    }

    let after_cookies = session.client.get_all_cookies().await?;
    let written: HashSet<(String, String, String)> = after_cookies
        .iter()
        .filter_map(Cookie::from_cdp)
        .map(|c| cookie_key(&c))
        .collect();
    let verified = cookies
        .iter()
        .filter(|c| written.contains(&cookie_key(c)))
        .count();
    session.touch()?;

    let domains_json: Value = serde_json::to_value(&by_domain)?;
    let failed = cookies.len().saturating_sub(injected);
    ctx.emit(
        json!({
            "ok": failed == 0,
            "space": ctx.space,
            "source": source_desc,
            "source_cookies": candidates_before_filter,
            "candidates": cookies.len(),
            "injected": injected,
            "failed": failed,
            "verified": verified,
            "cookies_before": before,
            "cookies_after": after_cookies.len(),
            "domains": domains_json,
            "failures": failures,
        }),
        format!(
            "导入 Space `{}` ← {source_desc}\n候选 {} 条，写入 {} 条，失败 {} 条，回读校验 {} 条\n浏览器内 cookie: {} → {}，覆盖 {} 个域",
            ctx.space,
            cookies.len(),
            injected,
            failed,
            verified,
            before,
            after_cookies.len(),
            by_domain.len()
        ),
    );

    if verbose {
        for c in &cookies {
            println!("  {:<32} {:<28} {}", c.domain, c.name, c.path);
        }
    }
    Ok(if failed == 0 { 0 } else { 1 })
}

pub(crate) async fn cookies_export(ctx: &Ctx, out: &Path, domains: &[String]) -> Result<u8> {
    let mut session = ctx.session().await?;
    let raw = session.client.get_all_cookies().await?;
    session.touch()?;
    let now = now_unix();
    let total = raw.len();
    let mut cookies: Vec<Cookie> = raw
        .iter()
        .filter_map(Cookie::from_cdp)
        .filter(|c| !c.is_expired(now))
        .filter(|c| domains.is_empty() || domains.iter().any(|d| c.matches_domain(d)))
        .collect();
    cookies.sort_by(|a, b| {
        (a.domain.as_str(), a.name.as_str(), a.path.as_str()).cmp(&(
            b.domain.as_str(),
            b.name.as_str(),
            b.path.as_str(),
        ))
    });

    let file = CookieFile::new(Some(ctx.space.clone()), cookies);
    if let Some(parent) = out.parent() {
        if !parent.as_os_str().is_empty() {
            paths::ensure_dir(parent)?;
        }
    }
    let text = serde_json::to_string_pretty(&file)?;
    std::fs::write(out, text)
        .map_err(|e| AbError::other(format!("写 {} 失败: {e}", out.display())))?;

    let count = file.cookies.len();
    ctx.emit(
        json!({
            "ok": true,
            "space": ctx.space,
            "path": out.display().to_string(),
            "count": count,
            "browser_cookies": total,
        }),
        format!(
            "已导出 {count} 条 cookie（浏览器内共 {total} 条）→ {}\n注意：文件里是明文凭据，别提交进 git。",
            out.display()
        ),
    );
    Ok(0)
}

pub(crate) async fn cookies_list(ctx: &Ctx, domains: &[String], show_values: bool) -> Result<u8> {
    let mut session = ctx.session().await?;
    let raw = session.client.get_all_cookies().await?;
    session.touch()?;
    let now = now_unix();
    let mut cookies: Vec<Cookie> = raw
        .iter()
        .filter_map(Cookie::from_cdp)
        .filter(|c| domains.is_empty() || domains.iter().any(|d| c.matches_domain(d)))
        .collect();
    cookies.sort_by(|a, b| {
        (a.domain.as_str(), a.name.as_str()).cmp(&(b.domain.as_str(), b.name.as_str()))
    });

    if ctx.json {
        let rows: Vec<Value> = cookies
            .iter()
            .map(|c| {
                let mut v = c.to_cdp();
                if !show_values {
                    v["value"] = json!("***");
                }
                v["expired"] = json!(c.is_expired(now));
                v
            })
            .collect();
        ctx.emit_json(
            &json!({"ok": true, "space": ctx.space, "count": rows.len(), "cookies": rows}),
        );
        return Ok(0);
    }

    println!(
        "Space `{}` 共 {} 条 cookie（域名过滤后）",
        ctx.space,
        cookies.len()
    );
    for c in &cookies {
        let flags = format!(
            "{}{}{}",
            if c.secure { "S" } else { "-" },
            if c.http_only { "H" } else { "-" },
            c.same_site
                .as_deref()
                .map(|s| match s {
                    "lax" => "L",
                    "strict" => "R",
                    "none" => "N",
                    _ => "?",
                })
                .unwrap_or("-")
        );
        let expires = c
            .expires
            .map(|ts| {
                if ts <= now {
                    "expired".to_string()
                } else {
                    ts.to_string()
                }
            })
            .unwrap_or_else(|| "session".to_string());
        let value = if show_values { c.value.as_str() } else { "***" };
        println!(
            "  {:<32} {:<30} {:<8} {:<6} {} {}",
            c.domain, c.name, c.path, flags, expires, value
        );
    }
    Ok(0)
}

pub(crate) fn cookie_key(c: &Cookie) -> (String, String, String) {
    (
        c.domain.trim_start_matches('.').to_ascii_lowercase(),
        c.name.clone(),
        c.path.clone(),
    )
}

pub(crate) fn now_unix() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// `network --failed` 的判定：被取消的请求（`canceled:true`）不算失败，
/// 哪怕记录里还带着 `error`（导航 / window.stop() / AbortController 都会取消）。
pub(crate) fn network_is_failed(e: &Value) -> bool {
    if e.get("canceled").and_then(Value::as_bool) == Some(true) {
        return false;
    }
    e.get("error").is_some()
        || e.get("status")
            .and_then(Value::as_u64)
            .is_some_and(|s| s >= 400)
}

#[cfg(test)]
mod network_filter_tests {
    use super::network_is_failed;
    use serde_json::json;

    #[test]
    fn canceled_request_is_not_failed_even_with_error() {
        let e = json!({"url": "http://x/slow", "error": "net::ERR_ABORTED", "canceled": true});
        assert!(!network_is_failed(&e));
    }

    #[test]
    fn real_errors_and_4xx_still_failed() {
        assert!(network_is_failed(
            &json!({"error": "net::ERR_NAME_NOT_RESOLVED"})
        ));
        assert!(network_is_failed(&json!({"status": 500})));
        assert!(network_is_failed(&json!({"status": 404})));
        assert!(!network_is_failed(&json!({"status": 200})));
    }

    #[test]
    fn canceled_false_with_error_still_failed() {
        let e = json!({"error": "net::ERR_CONNECTION_REFUSED", "canceled": false});
        assert!(network_is_failed(&e));
    }
}

// ---------------------------------------------------------------------------
// 0.7.0：flow —— 轻录放（validate / run）
// ---------------------------------------------------------------------------
