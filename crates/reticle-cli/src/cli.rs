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
use serde_json::{json, Value};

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
        policy: Policy::new(allow)
            .with_observe(cli.observe)
            .with_webmcp(cli.chrome_args.iter().any(|a| a.contains("WebMCP"))),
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
        Command::TestServer { port } => crate::testserver::serve(port).await,
    }
}

async fn serve(ctx: &Ctx, port: u16, token: Option<String>) -> Result<u8> {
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

async fn doctor(ctx: &Ctx) -> Result<u8> {
    let mut checks: Vec<(String, &'static str, String)> = Vec::new();

    checks.push((
        "版本".to_string(),
        "ok",
        format!("reticle {}", reticle_core::VERSION),
    ));
    checks.push((
        "平台".to_string(),
        "ok",
        format!("{} {}", std::env::consts::OS, std::env::consts::ARCH),
    ));

    // 数据目录可写性
    let root = paths::root_dir();
    let probe = root.join(".doctor-probe");
    let writable = paths::ensure_runtime_dirs()
        .and_then(|_| std::fs::write(&probe, b"ok"))
        .and_then(|_| std::fs::remove_file(&probe));
    match writable {
        Ok(()) => checks.push(("数据目录".to_string(), "ok", root.display().to_string())),
        Err(e) => checks.push((
            "数据目录".to_string(),
            "fail",
            format!("{} 不可写: {e}", root.display()),
        )),
    }

    // 内核（只探测一次：下面「记录版本 vs 当前版本」也复用它，避免重复一行日志）
    let mut kernel_failed = false;
    let detected = detect::detect_kernel(ctx.launch.kernel_path.as_deref());
    match &detected {
        Ok(k) => checks.push((
            "内核".to_string(),
            "ok",
            format!("{} ({}, v{})", k.path.display(), k.kind.as_str(), k.version),
        )),
        Err(e) => {
            kernel_failed = true;
            checks.push(("内核".to_string(), "fail", e.to_string()));
        }
    }

    // GUI（审批通道）在线状态：心跳 5 秒内更新过才算在线。
    let control_dir = reticle_core::control::control_dir();
    let gui_online = reticle_core::control::gui_online(&control_dir);
    checks.push((
        "GUI".to_string(),
        if gui_online { "ok" } else { "warn" },
        format!(
            "{}（审批通道 {}；--approve gui 依赖它）",
            if gui_online { "在线" } else { "未运行" },
            control_dir.display()
        ),
    ));

    // 日志目录（结构化日志/排查用）
    checks.push((
        "日志目录".to_string(),
        "ok",
        paths::logs_dir().display().to_string(),
    ));

    // TTL 回收器：心跳文件 reaper.heartbeat 5 秒内更新过 = 在跑。没跑只是 warn ——
    // 单机手工场景下可以不用回收器，验收/部署场景由部署脚本负责拉起。
    let ttl_secs = reticle_core::reaper::ttl_from_env().as_secs();
    let reaper_hb = paths::root_dir().join("reaper.heartbeat");
    let hb_age = std::fs::metadata(&reaper_hb)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.elapsed().ok())
        .map(|d| d.as_secs())
        .unwrap_or(u64::MAX);
    let reaper_online = hb_age < 5;
    checks.push((
        "TTL 回收器".to_string(),
        if reaper_online { "ok" } else { "warn" },
        if reaper_online {
            format!("在线（TTL={ttl_secs}s，心跳 {}s 前）", hb_age)
        } else {
            format!("未运行（`reticle space reap` 常驻进程负责回收空闲内核；TTL={ttl_secs}s）")
        },
    ));

    // HTTP 端口占用情况
    match std::net::TcpListener::bind(("127.0.0.1", 8787)) {
        Ok(_) => checks.push((
            "HTTP 8787".to_string(),
            "warn",
            "空闲（serve 未运行）".to_string(),
        )),
        Err(_) => checks.push((
            "HTTP 8787".to_string(),
            "ok",
            "已被监听（serve 在运行或有其他程序占用）".to_string(),
        )),
    }

    // 已落盘的 Space 存活情况；顺带核对「记录的内核版本 vs 当前探测到的版本」
    let detected_version = detected.as_ref().ok().map(|k| k.version.clone());
    let spaces = SpaceState::list_all();
    if spaces.is_empty() {
        checks.push(("Space".to_string(), "warn", "还没有任何 Space".to_string()));
    }
    for space in spaces {
        let alive = reticle_core::kernel::is_alive(space.port, &space.ws_url).await;
        let attached = space.is_attached();
        // 活跃 Space 再做一次真实 CDP 探活（1s 超时）：is_alive 只看端口/实例 uuid，
        // 有时候内核还在、CDP 已经被别的东西占死，这种「假活」要报出来。
        let mut cdp_note = String::new();
        if alive && !space.ws_url.is_empty() {
            let probe = async {
                let client = CdpClient::connect(&space.ws_url).await.ok()?;
                client
                    .browser_call("Browser.getVersion", Value::Null)
                    .await
                    .ok()
            };
            match tokio::time::timeout(Duration::from_secs(1), probe).await {
                Ok(Some(_)) => {}
                Ok(None) => cdp_note = " CDP 探活失败（端口通但命令不应答）".to_string(),
                Err(_) => cdp_note = " CDP 探活超时（1s）".to_string(),
            }
        }
        let status = if alive && cdp_note.is_empty() {
            "ok"
        } else {
            "warn"
        };
        let detail = format!(
            "pid={} port={} kernel={} v{} {}{}{}",
            space.pid,
            space.port,
            if space.kernel_kind.is_empty() {
                "?"
            } else {
                &space.kernel_kind
            },
            space.kernel_version,
            if attached { "[attached 接管] " } else { "" },
            if alive {
                "存活".to_string()
            } else if attached {
                "已失效（浏览器已退出；attach 不会自动重启，需要重新 connect）".to_string()
            } else {
                "已失效（下次命令会自动重启）".to_string()
            },
            cdp_note
        );
        checks.push((format!("Space {}", space.name), status, detail));
        if attached {
            // 接管的浏览器版本跟着用户浏览器走，不参与「托管内核版本漂移」检查。
            continue;
        }
        if let (Some(detected), false) = (
            &detected_version,
            space.kernel_version.is_empty() || space.kernel_version == "unknown",
        ) {
            if !detected.is_empty() && space.kernel_version != *detected {
                checks.push((
                    format!("Space {} 内核版本", space.name),
                    "warn",
                    format!(
                        "记录 {} / 当前 {}（版本漂移，CDP 行为可能不同；必要时 space close --purge 重建）",
                        space.kernel_version, detected
                    ),
                ));
            }
        }
    }

    let fail_count = checks.iter().filter(|c| c.1 == "fail").count();
    let warn_count = checks.iter().filter(|c| c.1 == "warn").count();
    let code = if kernel_failed {
        3
    } else if fail_count == 0 {
        0
    } else {
        1
    };
    // 三档结论：全部通过 / 通过（N 个警告） / 存在失败项。
    let status = if fail_count > 0 {
        "fail"
    } else if warn_count > 0 {
        "warn"
    } else {
        "ok"
    };
    let conclusion = match status {
        "ok" => "全部通过".to_string(),
        "warn" => format!("通过（{warn_count} 个警告）"),
        _ => format!("存在失败项（{fail_count} 个失败 / {warn_count} 个警告）"),
    };

    if ctx.json {
        let items: Vec<Value> = checks
            .iter()
            .map(|(name, status, detail)| json!({"name": name, "status": status, "detail": detail}))
            .collect();
        ctx.emit_json(&json!({
            "ok": code == 0,
            "status": status,
            "warn_count": warn_count,
            "fail_count": fail_count,
            "conclusion": conclusion,
            "version": reticle_core::VERSION,
            "checks": items,
        }));
    } else {
        for (name, status, detail) in &checks {
            println!("[{status:4}] {name}: {detail}");
        }
        println!("结论: {conclusion}");
    }
    Ok(code)
}

/// 打开 URL：导航 → readyState → **等 DOM 静默** → 把「可能不是最终形态」的信号
/// 明确回报。
///
/// 为什么 open 必须自己等静默（而不是让调用方 sleep）：验收脚本、agent 都是
/// 「open 完立刻 snapshot」，这些空档本来就不该由调用方去猜。实测 bing 搜索页在
/// readyState=complete 之后仍有 0.5–1.0 s 的持续 DOM 变动，那段时间里拍的快照
/// 是半成品（元素被换、ref 表对不上）。
async fn open(ctx: &Ctx, raw_url: &str) -> Result<u8> {
    run_op(
        ctx,
        agent::cmd::Op::Open {
            url: raw_url.to_string(),
        },
    )
    .await
}

async fn title(ctx: &Ctx) -> Result<u8> {
    run_op(ctx, agent::cmd::Op::Title).await
}

async fn url(ctx: &Ctx) -> Result<u8> {
    run_op(ctx, agent::cmd::Op::Url).await
}

#[allow(clippy::too_many_arguments)]
async fn snapshot_cmd(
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

async fn click(ctx: &Ctx, raw_target: &str, diff: bool) -> Result<u8> {
    run_op(
        ctx,
        agent::cmd::Op::Click {
            target: raw_target.to_string(),
            diff,
        },
    )
    .await
}

async fn type_cmd(ctx: &Ctx, raw_target: &str, text: &str, diff: bool) -> Result<u8> {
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

async fn press(ctx: &Ctx, key: &str, diff: bool) -> Result<u8> {
    run_op(
        ctx,
        agent::cmd::Op::Press {
            key: key.to_string(),
            diff,
        },
    )
    .await
}

async fn scroll(ctx: &Ctx, direction: &str, diff: bool) -> Result<u8> {
    run_op(
        ctx,
        agent::cmd::Op::Scroll {
            direction: direction.to_string(),
            diff,
        },
    )
    .await
}

async fn screenshot(ctx: &Ctx, out: Option<&Path>) -> Result<u8> {
    run_op(
        ctx,
        agent::cmd::Op::Screenshot {
            out: out.map(|p| p.display().to_string()),
        },
    )
    .await
}

async fn evaluate(ctx: &Ctx, expression: &str) -> Result<u8> {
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

async fn wait_for_cmd(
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

async fn tabs_cmd(ctx: &Ctx) -> Result<u8> {
    run_op(ctx, agent::cmd::Op::Tabs).await
}

async fn cdp_raw_cmd(ctx: &Ctx, method: &str, raw_params: &str, browser: bool) -> Result<u8> {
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

async fn hover_cmd(ctx: &Ctx, target: &str, diff: bool) -> Result<u8> {
    run_op(
        ctx,
        agent::cmd::Op::Hover {
            target: target.to_string(),
            diff,
        },
    )
    .await
}

async fn highlight_cmd(ctx: &Ctx, target: &str, duration_ms: u64) -> Result<u8> {
    run_op(
        ctx,
        agent::cmd::Op::Highlight {
            target: target.to_string(),
            duration_ms,
        },
    )
    .await
}

async fn dblclick_cmd(ctx: &Ctx, target: &str, diff: bool) -> Result<u8> {
    run_op(
        ctx,
        agent::cmd::Op::DblClick {
            target: target.to_string(),
            diff,
        },
    )
    .await
}

async fn drag_cmd(ctx: &Ctx, from: &str, to: &str, diff: bool) -> Result<u8> {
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

async fn select_cmd(ctx: &Ctx, target: &str, value: &str, diff: bool) -> Result<u8> {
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

async fn upload_cmd(ctx: &Ctx, target: &str, files: &[String], diff: bool) -> Result<u8> {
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

async fn dialog_cmd(ctx: &Ctx, action: &str) -> Result<u8> {
    run_op(
        ctx,
        agent::cmd::Op::Dialog {
            action: action.to_string(),
        },
    )
    .await
}

async fn fetch_cmd(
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
async fn script_cmd(ctx: &Ctx, file: Option<&Path>) -> Result<u8> {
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
fn parse_script_ops(text: &str) -> Result<Vec<agent::cmd::Op>> {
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
fn op_want_json(op: &agent::cmd::Op, global_json: bool) -> bool {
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
async fn run_op(ctx: &Ctx, op: agent::cmd::Op) -> Result<u8> {
    // 参数/策略错误在拉起内核之前就报（与 S1/S2 的退出码语义一致）。
    agent::cmd::precheck(&ctx.policy, &op)?;
    let want_json = op_want_json(&op, ctx.json);
    let started = Instant::now();
    if !ctx.direct {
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
fn log_route(op: &agent::cmd::Op, route: &str, started: Instant) {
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
fn percentile(sorted: &[u128], p: f64) -> u128 {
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

fn summarise(mut samples: Vec<u128>) -> Value {
    samples.sort_unstable();
    json!({
        "n": samples.len(),
        "p50_ms": percentile(&samples, 50.0),
        "p95_ms": percentile(&samples, 95.0),
        "max_ms": samples.last().copied().unwrap_or(0),
    })
}

/// 性能打点：每类操作在同一页面内重复 N 次，报告 P50/P95（毫秒）。
async fn bench_cmd(ctx: &Ctx, iterations: usize, url: Option<&str>, target: &str) -> Result<u8> {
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

fn network_cmd(
    ctx: &Ctx,
    failed_only: bool,
    count_only: bool,
    clear: bool,
    limit: usize,
    id: Option<u64>,
) -> Result<u8> {
    if clear {
        reticle_core::events::clear(&ctx.space)?;
    }
    let mut items =
        reticle_core::events::read(&ctx.space, Some("network"), reticle_core::events::CAP)?;
    if let Some(id) = id {
        items.retain(|e| e.get("seq").and_then(Value::as_u64) == Some(id));
    }
    if failed_only {
        items.retain(network_is_failed);
    }
    let total = items.len();
    if count_only {
        ctx.emit(
            json!({"ok": true, "space": ctx.space, "count": total, "cleared": clear}),
            format!("{total}"),
        );
        return Ok(0);
    }
    if items.len() > limit {
        items.drain(0..items.len() - limit);
    }
    let human = if items.is_empty() {
        format!(
            "（{} 还没有 network 事件；先跑一条带 --observe 的命令）",
            ctx.space
        )
    } else {
        items
            .iter()
            .map(|e| {
                let seq = e.get("seq").and_then(Value::as_u64).unwrap_or(0);
                let status = e
                    .get("status")
                    .and_then(Value::as_u64)
                    .map(|s| s.to_string())
                    .unwrap_or_else(|| "-".to_string());
                let method = e.get("method").and_then(Value::as_str).unwrap_or("?");
                let url = e.get("url").and_then(Value::as_str).unwrap_or("");
                let ms = e
                    .get("ms")
                    .and_then(Value::as_u64)
                    .map(|m| format!("{m}ms"))
                    .unwrap_or_default();
                let err = e.get("error").and_then(Value::as_str).unwrap_or("");
                format!("#{seq}  {status:>3}  {method:<6} {url}  {ms}  {err}")
            })
            .collect::<Vec<_>>()
            .join("\n")
    };
    ctx.emit(
        json!({"ok": true, "space": ctx.space, "count": total, "events": items}),
        human,
    );
    Ok(0)
}

fn console_cmd(
    ctx: &Ctx,
    count_only: bool,
    clear: bool,
    limit: usize,
    level: Option<&str>,
) -> Result<u8> {
    if clear {
        reticle_core::events::clear(&ctx.space)?;
    }
    let mut items =
        reticle_core::events::read(&ctx.space, Some("console"), reticle_core::events::CAP)?;
    if let Some(level) = level {
        items.retain(|e| e.get("level").and_then(Value::as_str) == Some(level));
    }
    let total = items.len();
    if count_only {
        ctx.emit(
            json!({"ok": true, "space": ctx.space, "count": total, "cleared": clear}),
            format!("{total}"),
        );
        return Ok(0);
    }
    if items.len() > limit {
        items.drain(0..items.len() - limit);
    }
    let human = if items.is_empty() {
        format!("（{} 还没有 console 事件）", ctx.space)
    } else {
        items
            .iter()
            .map(|e| {
                let level = e.get("level").and_then(Value::as_str).unwrap_or("log");
                let seq = e.get("seq").and_then(Value::as_u64).unwrap_or(0);
                let text = e.get("text").and_then(Value::as_str).unwrap_or("");
                format!("#{seq}  [{level}] {text}")
            })
            .collect::<Vec<_>>()
            .join("\n")
    };
    ctx.emit(
        json!({"ok": true, "space": ctx.space, "count": total, "events": items}),
        human,
    );
    Ok(0)
}

fn errors_cmd(ctx: &Ctx, count_only: bool, clear: bool, limit: usize) -> Result<u8> {
    if clear {
        reticle_core::events::clear(&ctx.space)?;
    }
    let mut items =
        reticle_core::events::read(&ctx.space, Some("error"), reticle_core::events::CAP)?;
    let total = items.len();
    if count_only {
        ctx.emit(
            json!({"ok": true, "space": ctx.space, "count": total, "cleared": clear}),
            format!("{total}"),
        );
        return Ok(0);
    }
    if items.len() > limit {
        items.drain(0..items.len() - limit);
    }
    let human = if items.is_empty() {
        format!("（{} 还没有页面异常）", ctx.space)
    } else {
        items
            .iter()
            .map(|e| {
                let seq = e.get("seq").and_then(Value::as_u64).unwrap_or(0);
                let text = e.get("text").and_then(Value::as_str).unwrap_or("");
                let line = e.get("line").and_then(Value::as_i64).unwrap_or(0);
                format!("#{seq}  {text}  (line {line})")
            })
            .collect::<Vec<_>>()
            .join("\n")
    };
    ctx.emit(
        json!({"ok": true, "space": ctx.space, "count": total, "events": items}),
        human,
    );
    Ok(0)
}

fn har_cmd(ctx: &Ctx, out: &std::path::Path, limit: usize) -> Result<u8> {
    let mut items =
        reticle_core::events::read(&ctx.space, Some("network"), reticle_core::events::CAP)?;
    if limit > 0 && items.len() > limit {
        items.drain(0..items.len() - limit);
    }
    let har = reticle_core::events::to_har(&items);
    if let Some(dir) = out.parent() {
        if !dir.as_os_str().is_empty() {
            std::fs::create_dir_all(dir)?;
        }
    }
    std::fs::write(out, serde_json::to_string_pretty(&har)?)?;
    let entries = har
        .pointer("/log/entries")
        .and_then(Value::as_array)
        .map_or(0, Vec::len);
    ctx.emit(
        json!({"ok": true, "space": ctx.space, "path": out.display().to_string(), "entries": entries}),
        format!("HAR 已写入 {}（{entries} 条）", out.display()),
    );
    Ok(0)
}

async fn webmcp_cmd(ctx: &Ctx, action: WebmcpAction) -> Result<u8> {
    match action {
        WebmcpAction::List => {
            let actx = agent::Ctx::new(ctx.space.clone(), ctx.launch.clone(), ctx.policy.clone());
            let value = reticle_core::webmcp::list(&actx).await?;
            let tools = value
                .get("tools")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let human = if tools.is_empty() {
                "（页面没有注册 WebMCP 工具）".to_string()
            } else {
                tools
                    .iter()
                    .map(|t| {
                        let name = t.get("name").and_then(Value::as_str).unwrap_or("?");
                        let desc = t.get("description").and_then(Value::as_str).unwrap_or("");
                        let cross = t
                            .get("crossOrigin")
                            .and_then(Value::as_bool)
                            .unwrap_or(false);
                        format!(
                            "{name}{}  {desc}",
                            if cross { "  [cross-origin]" } else { "" }
                        )
                    })
                    .collect::<Vec<_>>()
                    .join(
                        "
",
                    )
            };
            ctx.emit(value, human);
            Ok(0)
        }
        WebmcpAction::Invoke {
            name,
            args,
            allow_cross_origin,
        } => {
            let args: Value = match args {
                Some(text) => serde_json::from_str(&text).map_err(|e| {
                    reticle_core::error::AbError::BadArg(format!("--args 不是合法 JSON: {e}"))
                })?,
                None => json!({}),
            };
            let actx = agent::Ctx::new(ctx.space.clone(), ctx.launch.clone(), ctx.policy.clone());
            let value =
                reticle_core::webmcp::invoke(&actx, &name, &args, allow_cross_origin, ctx.approve)
                    .await?;
            let human = serde_json::to_string(&value).unwrap_or_default();
            ctx.emit(value, human);
            Ok(0)
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn mcp_cmd(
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

async fn profile_launch_cmd(
    ctx: &Ctx,
    name: &str,
    port: Option<u16>,
    url: Option<&str>,
) -> Result<u8> {
    let url = url.unwrap_or("about:blank");
    let report = reticle_core::profile::launch(&ctx.space, name, port, url).await?;
    ctx.emit(report.to_json(), report.to_human());
    Ok(0)
}

// ---------------------------------------------------------------------------
// 0.5.0：attach —— 接管已在运行的浏览器（connect / --cdp / --auto-connect）
// ---------------------------------------------------------------------------

/// `reticle connect ...`：接管已有浏览器，并把该 Space 标记为 `mode=attached`。
///
/// 失败时的 `--on-timeout fallback`：授权超时 / 被拒（Chrome 144+ 弹框）时**降级**为
/// reticle 自己托管的隔离内核（独立 profile），并在输出里标 `degraded: true`。
#[allow(clippy::too_many_arguments)]
async fn connect_cmd(
    ctx: &Ctx,
    target: Option<String>,
    user_data_dir: Option<PathBuf>,
    pin_tab: Option<String>,
    consent_timeout: Option<u64>,
    on_timeout: &str,
    cdp_flag: Option<String>,
    auto_flag: bool,
) -> Result<u8> {
    let mode = on_timeout.trim().to_ascii_lowercase();
    if mode != "fail" && mode != "fallback" {
        return Err(AbError::BadArg(format!(
            "--on-timeout 只能是 fail 或 fallback，收到: {on_timeout}"
        )));
    }
    if consent_timeout == Some(0) {
        return Err(AbError::BadArg(
            "--consent-timeout 必须大于 0 秒".to_string(),
        ));
    }
    let explicit = target.or(cdp_flag);
    let auto = auto_flag || (explicit.is_none() && user_data_dir.is_some());
    if auto && explicit.is_some() {
        return Err(AbError::BadArg(
            "connect 目标与 --auto-connect 只能二选一：给 <port|url|ws> 或 --auto-connect"
                .to_string(),
        ));
    }
    let spec = if auto {
        reticle_core::attach::AttachSpec::Auto { user_data_dir }
    } else {
        match explicit {
            Some(t) => reticle_core::attach::AttachSpec::Explicit(t),
            None => {
                return Err(AbError::BadArg(
                    "connect 需要目标：<端口 9222 | host:port | http://host:port | ws://…/devtools/browser/…>，\
                     或 --auto-connect"
                        .to_string(),
                ))
            }
        }
    };
    let opts = reticle_core::attach::AttachOptions {
        pin_tab,
        consent_timeout: consent_timeout.map(Duration::from_secs),
    };
    match reticle_core::attach::attach_space(&ctx.space, &spec, &opts).await {
        Ok(report) => {
            ctx.emit(report.to_json(), report.to_human());
            Ok(0)
        }
        Err(e)
            if mode == "fallback"
                && matches!(e, AbError::Consent(_) | AbError::ConsentDenied(_)) =>
        {
            let reason = e.kind();
            eprintln!("⚠️ 接管失败（{reason}）：{e}");
            eprintln!(
                "↘ 按 --on-timeout fallback 降级为 reticle 托管的隔离内核（独立 profile，不含用户浏览器登录态）"
            );
            // 之前可能残留 attached 状态（例如上次成功、这次 token 失效）：先断开，再按 owned 打开。
            reticle_core::attach::detach_space(&ctx.space)?;
            let session = ctx.session().await?;
            let state = &session.state;
            let warning = format!(
                "接管失败（{reason}），已降级为 reticle 托管内核（隔离 profile，不含用户登录态）"
            );
            ctx.emit(
                json!({
                    "ok": true,
                    "space": state.name,
                    "degraded": true,
                    "reason": reason,
                    "warning": warning,
                    "mode": state.mode,
                    "attached": false,
                    "pid": state.pid,
                    "port": state.port,
                    "ws_url": state.ws_url,
                    "kernel": state.kernel_kind,
                    "version": state.kernel_version,
                    "profile": state.user_data_dir,
                    "reused": session.kernel.reused,
                }),
                format!(
                    "⚠️ {warning}\nSpace `{}` 已就绪（托管内核）pid={} port={} 内核={} {} profile={}",
                    state.name,
                    state.pid,
                    state.port,
                    state.kernel_kind,
                    state.kernel_version,
                    state.user_data_dir
                ),
            );
            Ok(0)
        }
        Err(e) => Err(e),
    }
}

/// 全局 `--cdp <target>` / `--auto-connect`：Space 还没 attach 时先接管（已 attach 直接复用）。
async fn ensure_attached_from_flags(
    ctx: &Ctx,
    cdp_flag: Option<String>,
    auto_connect: bool,
) -> Result<()> {
    if let Some(st) = SpaceState::load(&ctx.space) {
        if st.is_attached() {
            return Ok(());
        }
    }
    let spec = if auto_connect {
        if cdp_flag.is_some() {
            return Err(AbError::BadArg(
                "--cdp 与 --auto-connect 只能二选一".to_string(),
            ));
        }
        reticle_core::attach::AttachSpec::Auto {
            user_data_dir: None,
        }
    } else {
        match cdp_flag {
            Some(t) => reticle_core::attach::AttachSpec::Explicit(t),
            None => return Ok(()),
        }
    };
    let report = reticle_core::attach::attach_space(
        &ctx.space,
        &spec,
        &reticle_core::attach::AttachOptions::default(),
    )
    .await?;
    tracing::info!(
        space = %ctx.space,
        target = %report.target_id,
        pinned = report.pinned,
        "已接管已有浏览器（--cdp / --auto-connect）"
    );
    Ok(())
}

// ---------------------------------------------------------------------------
// S3：Space 生命周期
// ---------------------------------------------------------------------------

async fn space_cmd(ctx: &Ctx, action: SpaceAction) -> Result<u8> {
    match action {
        SpaceAction::New { name, copy_from } => space_new(ctx, &name, copy_from.as_deref()).await,
        SpaceAction::List => space_list(ctx).await,
        SpaceAction::Reap { once } => space_reap(once, ctx.json),
        SpaceAction::Close { name, purge } => space_close(&name, purge).await,
    }
}

async fn space_new(ctx: &Ctx, name: &str, copy_from: Option<&str>) -> Result<u8> {
    if paths::sanitize(name) != name {
        return Err(AbError::BadArg(format!(
            "Space 名只能包含 [A-Za-z0-9_-]，收到: {name}"
        )));
    }
    let existing = SpaceState::load(name);
    let already_running = existing
        .as_ref()
        .map(|s| s.pid != 0 && reticle_core::proc::pid_alive(s.pid))
        .unwrap_or(false);

    if let Some(src) = copy_from {
        if paths::sanitize(src) != src {
            return Err(AbError::BadArg(format!("源 Space 名非法: {src}")));
        }
        let src_state = SpaceState::load(src)
            .ok_or_else(|| AbError::BadArg(format!("源 Space `{src}` 不存在")))?;
        if src_state.pid != 0 && reticle_core::proc::pid_alive(src_state.pid) {
            return Err(AbError::BadArg(format!(
                "源 Space `{src}` 还在运行：先 `space close {src}` 再复制（运行中的 profile 不一致）"
            )));
        }
        let dest = paths::profile_dir_for(name);
        if dest.exists() {
            let non_empty = std::fs::read_dir(&dest)
                .map(|mut d| d.next().is_some())
                .unwrap_or(false);
            if non_empty {
                return Err(AbError::BadArg(format!(
                    "目标 profile {} 非空；复制前先 `space close {name} --purge`",
                    dest.display()
                )));
            }
        }
        copy_dir_recursive(&paths::profile_dir_for(src), &dest)?;
    }

    let session = Session::open(name, &ctx.launch).await?;
    let state = &session.state;
    ctx.emit(
        json!({
            "ok": true,
            "created": !already_running,
            "space": state.name,
            "mode": state.mode,
            "attached": state.is_attached(),
            "pid": state.pid,
            "port": state.port,
            "ws_url": state.ws_url,
            "kernel": state.kernel_kind,
            "version": state.kernel_version,
            "profile": state.user_data_dir,
            "reused": session.kernel.reused,
        }),
        format!(
            "Space `{}`{} pid={} port={} 内核={} {}{} profile={}",
            state.name,
            if already_running {
                "（已在运行）"
            } else {
                " 已就绪"
            },
            state.pid,
            state.port,
            state.kernel_kind,
            state.kernel_version,
            if state.is_attached() {
                " (attached 接管)"
            } else {
                ""
            },
            state.user_data_dir
        ),
    );
    Ok(0)
}

async fn space_list(ctx: &Ctx) -> Result<u8> {
    let states = SpaceState::list_all();
    let now = paths::now_ms();
    let mut rows = Vec::new();
    for state in states {
        let alive = if state.ws_url.is_empty() {
            state.pid != 0 && reticle_core::proc::pid_alive(state.pid)
        } else {
            reticle_core::kernel::is_alive(state.port, &state.ws_url).await
        };
        let tabs = if alive && !state.ws_url.is_empty() {
            let probe = async {
                let client = CdpClient::connect(&state.ws_url).await.ok()?;
                client.page_count().await.ok()
            };
            tokio::time::timeout(Duration::from_secs(5), probe)
                .await
                .ok()
                .flatten()
        } else {
            None
        };
        let uptime_ms = now.saturating_sub(state.created_at_ms);
        let idle = reticle_core::reaper::idle_ms(&state, now);
        rows.push(json!({
            "name": state.name,
            "mode": state.mode,
            "attached": state.is_attached(),
            "pinned": state.pinned,
            "pid": state.pid,
            "port": state.port,
            "alive": alive,
            "tabs": tabs,
            "uptime_ms": uptime_ms,
            "uptime": human_uptime(uptime_ms),
            "idle_ms": idle,
            "idle": human_uptime(idle),
            "kernel": state.kernel_kind,
            "version": state.kernel_version,
            "profile": state.user_data_dir,
        }));
    }

    if ctx.json {
        ctx.emit_json(&json!({"ok": true, "count": rows.len(), "spaces": rows}));
        return Ok(0);
    }
    println!(
        "{:<16} {:>8} {:>6} {:>5} {:>10}  KERNEL",
        "NAME", "PID", "PORT", "TABS", "UPTIME"
    );
    for row in &rows {
        let tabs = row["tabs"]
            .as_u64()
            .map(|v| v.to_string())
            .unwrap_or_else(|| "-".to_string());
        println!(
            "{:<16} {:>8} {:>6} {:>5} {:>10}  {}{}",
            row["name"].as_str().unwrap_or("?"),
            row["pid"].as_u64().unwrap_or(0),
            row["port"].as_u64().unwrap_or(0),
            tabs,
            row["uptime"].as_str().unwrap_or("-"),
            row["kernel"].as_str().unwrap_or("?"),
            match (
                row["attached"].as_bool().unwrap_or(false),
                row["alive"].as_bool().unwrap_or(false),
                row["pinned"].as_bool().unwrap_or(false),
            ) {
                (true, true, true) => " attached pinned",
                (true, true, false) => " attached",
                (true, false, _) => " attached (dead)",
                (false, true, _) => "",
                (false, false, _) => " (dead)",
            },
        );
    }
    Ok(0)
}

/// TTL 回收器：`--once` 单轮扫描（验收断言用），缺省常驻（每 [`reticle_core::reaper::SCAN_INTERVAL`] 一轮）。
/// 是常驻服务，main.rs 已把它列进看门狗豁免名单。
fn space_reap(once: bool, json: bool) -> Result<u8> {
    let ttl = reticle_core::reaper::ttl_from_env();
    if once {
        // --once 是给验收/排查用的：这一轮每个 Space 的处置都要可见（skip_* 也是证据）。
        let outcomes = reticle_core::reaper::reap_pass(ttl)?;
        print_reap_outcomes(&outcomes, true, json);
        return Ok(0);
    }
    let started = std::time::Instant::now();
    println!(
        "reticle space reap · TTL={}s · 扫描间隔={}s · 数据目录 {}",
        ttl.as_secs(),
        reticle_core::reaper::SCAN_INTERVAL.as_secs(),
        paths::root_dir().display()
    );
    reticle_core::reaper::run_forever(ttl, |outcomes| {
        print_reap_outcomes(outcomes, true, json);
    })?;
    tracing::debug!(elapsed = ?started.elapsed(), "reaper 退出");
    Ok(0)
}

/// 打印一轮处置结果：只报 `reaped*` / `cleanup_stale_state`（skip_* 属于正常无操作，
/// 常驻模式下打出来只会刷屏；`--once` 模式由调用方决定要不要全部展开）。
fn print_reap_outcomes(outcomes: &[reticle_core::reaper::ReapOutcome], show_all: bool, json: bool) {
    let rows: Vec<&reticle_core::reaper::ReapOutcome> = outcomes
        .iter()
        .filter(|o| {
            show_all
                || (o.action != "skip_fresh"
                    && o.action != "skip_locked"
                    && o.action != "skip_attached")
        })
        .collect();
    if json {
        // --json：一行一个对象（JSONL），给脚本/验收解析。
        for o in rows {
            println!(
                "{{\"reap\":\"{}\",\"space\":\"{}\",\"pid\":{},\"idle_ms\":{}}}",
                o.action, o.name, o.pid, o.idle_ms
            );
        }
        return;
    }
    // 默认：可读表格（0.6.0）。
    if rows.is_empty() {
        println!("（没有 Space 需要处理）");
        return;
    }
    println!(
        "{:<22} {:<24} {:>8} {:>10}",
        "ACTION", "SPACE", "PID", "IDLE_MS"
    );
    for o in rows {
        println!(
            "{:<22} {:<24} {:>8} {:>10}",
            o.action, o.name, o.pid, o.idle_ms
        );
    }
}

async fn space_close(name: &str, purge: bool) -> Result<u8> {
    // 先让常驻 serve 放掉这条 CDP 长连接（尽力而为；serve 不在也无所谓）。
    crate::remote::space_close(name).await;
    if paths::sanitize(name) != name {
        return Err(AbError::BadArg(format!("Space 名非法: {name}")));
    }
    let state = SpaceState::load(name);
    if let Some(st) = &state {
        // attached Space：只断开接管，**绝不** Browser.close / taskkill（那是用户自己的浏览器）。
        if st.is_attached() {
            if purge {
                return Err(AbError::BadArg(format!(
                    "Space `{name}` 是接管模式（attached）：没有属于 reticle 的 profile，--purge 不适用（不会删用户浏览器的数据）"
                )));
            }
            let state_path = SpaceState::path_for(name);
            let removed = std::fs::remove_file(&state_path).is_ok();
            reticle_core::attach::release_tab_locks(name);
            println!(
                "Space `{name}` 已断开接管（attached；浏览器保持运行{}）",
                if removed {
                    ""
                } else {
                    "；状态文件已不在"
                }
            );
            return Ok(0);
        }
    }
    if state.is_none() && !purge {
        return Err(AbError::BadArg(format!(
            "Space `{name}` 不存在（没有状态文件）"
        )));
    }

    let pid = state.as_ref().map(|s| s.pid).unwrap_or(0);
    let ws_url = state.as_ref().map(|s| s.ws_url.clone()).unwrap_or_default();
    let mut killed = false;
    let mut graceful = false;
    if pid != 0 && reticle_core::proc::pid_alive(pid) {
        // 先请浏览器自己退出（`Browser.close`）：taskkill /F 会让 Chromium 来不及把
        // cookie / session 刷进 SQLite，登录态会在下次启动时丢 —— Plan B 的持久化就靠它。
        graceful = request_browser_close(&ws_url).await;
        if graceful {
            for _ in 0..50 {
                if !reticle_core::proc::pid_alive(pid) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }
    }
    if pid != 0 && reticle_core::proc::pid_alive(pid) {
        reticle_core::kernel::kill_pid(pid);
        killed = true;
        // taskkill /T /F 之后通常 <1s 退干净；给 2s 让 pid 真的消失，报告不说假话。
        for _ in 0..20 {
            if !reticle_core::proc::pid_alive(pid) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }
    let alive_after = pid != 0 && reticle_core::proc::pid_alive(pid);

    let state_path = SpaceState::path_for(name);
    let state_removed = if state_path.exists() {
        std::fs::remove_file(&state_path).is_ok()
    } else {
        false
    };
    if !state_removed && state_path.exists() {
        eprintln!("⚠️ 删不掉状态文件: {}", state_path.display());
    }

    let profile = paths::profile_dir_for(name);
    let mut purged = false;
    if purge && profile.exists() {
        std::fs::remove_dir_all(&profile)
            .map_err(|e| AbError::other(format!("删除 profile 失败: {e}")))?;
        purged = true;
    }

    let human = format!(
        "Space `{name}` 已关闭（pid={pid}{}{}）{}",
        if graceful { " 优雅退出" } else { "" },
        if killed { " 已 taskkill" } else { "" },
        if purged {
            " · profile 已删除"
        } else {
            " · profile 保留"
        }
    );
    println!(
        "{}",
        if alive_after {
            format!("{human}\n⚠️ pid {pid} 仍未退出")
        } else {
            human
        }
    );
    Ok(if alive_after { 1 } else { 0 })
}

/// 请浏览器自己退出（`Browser.close`），用于 `space close` 前把 cookie 刷进磁盘。
///
/// 返回 `true` 只表示「关闭请求已经发出去」，进程是否真退出由调用方轮询 pid 判断。
async fn request_browser_close(ws_url: &str) -> bool {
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
fn copy_dir_recursive(src: &Path, dst: &Path) -> Result<()> {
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

fn human_uptime(ms: u64) -> String {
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

async fn cookies_cmd(ctx: &Ctx, action: CookiesAction) -> Result<u8> {
    match action {
        CookiesAction::Probe { from, profile } => {
            cookies_probe(ctx, from.as_deref(), profile.as_deref()).await
        }
        CookiesAction::Import {
            from,
            profile,
            domain,
            limit,
            dry_run,
            verbose,
        } => {
            cookies_import(
                ctx,
                &from,
                profile.as_deref(),
                &domain,
                limit,
                dry_run,
                verbose,
            )
            .await
        }
        CookiesAction::Export { out, domain } => cookies_export(ctx, &out, &domain).await,
        CookiesAction::List {
            domain,
            show_values,
        } => cookies_list(ctx, &domain, show_values).await,
    }
}

async fn cookies_probe(ctx: &Ctx, from: Option<&str>, profile: Option<&str>) -> Result<u8> {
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

async fn cookies_import(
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

async fn cookies_export(ctx: &Ctx, out: &Path, domains: &[String]) -> Result<u8> {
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

async fn cookies_list(ctx: &Ctx, domains: &[String], show_values: bool) -> Result<u8> {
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

fn cookie_key(c: &Cookie) -> (String, String, String) {
    (
        c.domain.trim_start_matches('.').to_ascii_lowercase(),
        c.name.clone(),
        c.path.clone(),
    )
}

fn now_unix() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// `network --failed` 的判定：被取消的请求（`canceled:true`）不算失败，
/// 哪怕记录里还带着 `error`（导航 / window.stop() / AbortController 都会取消）。
fn network_is_failed(e: &Value) -> bool {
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
