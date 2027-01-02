//! 子命令集合（从 args.rs 拆出，保持 args.rs 精简 ≤600 行并给新子命令留空间）。

use super::engine::EngineAction;
use super::*;
use clap::Subcommand;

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
    /// 引擎管理：list / install <name> / remove <name>
    Engine {
        #[command(subcommand)]
        action: EngineAction,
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
        /// 只保留可交互节点与标题上下文（-i，极致 token 压缩）
        #[arg(short = 'i', long)]
        interactive: bool,
        /// 限制遍历深度（>=1）
        #[arg(long)]
        depth: Option<u32>,
    },
    /// 点击元素
    Click {
        /// ref（21 / @21 / ref=21）或 CSS / role= / href= 定位符（省略时读 --target-file）
        #[arg(value_name = "TARGET")]
        target: Option<String>,
        /// 动作后输出差分（无变化输出 unchanged）
        #[arg(long)]
        diff: bool,
        /// 动作后返回增量快照 delta
        #[arg(long)]
        delta: bool,
    },
    /// 往元素里输入文本（别名 `fill`）
    #[command(alias = "fill")]
    Type {
        /// ref（21 / @21 / ref=21）或 CSS / role= / href= 定位符（配 --target-file 时可省略）
        #[arg(value_name = "TARGET")]
        target: Option<String>,
        /// 要输入的文本（配 --target-file 时位置参数只给文本即可）
        #[arg(allow_hyphen_values = true)]
        text: Option<String>,
        /// 输入后直接按 Enter 提交（省一轮调用）
        #[arg(long)]
        submit: bool,
        /// 动作后输出差分（无变化输出 unchanged）
        #[arg(long)]
        diff: bool,
        /// 动作后返回增量快照 delta
        #[arg(long)]
        delta: bool,
    },
    /// 发送按键（Enter/Tab/Escape/Arrow*/F1-F12/单字符）
    Press {
        /// 键名
        key: String,
        /// 动作后输出差分（无变化输出 unchanged）
        #[arg(long)]
        diff: bool,
        /// 动作后返回增量快照 delta
        #[arg(long)]
        delta: bool,
    },
    /// 滚动页面
    Scroll {
        /// up / down / top / bottom / 像素数
        #[arg(allow_hyphen_values = true)]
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
        /// 在 PNG 上画光学编号标注（Rust 端绘制，零 DOM 注入）
        #[arg(long)]
        annotate: bool,
        /// 只截某个元素（ref / CSS / text= / role= / xpath=）
        #[arg(long)]
        target: Option<String>,
    },
    /// 在页面里执行 JS 表达式（S1 附加，供验收断言）
    Evaluate {
        /// JS 表达式
        #[arg(allow_hyphen_values = true)]
        expression: String,
    },
    /// 接管已在运行的浏览器（Chrome/Edge）：connect <port|url|ws> 或 connect --auto-connect
    /// 接管后该 Space 标记为 mode=attached：所有命令照常可用，但 reticle 永不 taskkill / 关闭它；
    /// `space reap` 输出 skip_attached，`space close` 只断开接管。
    Connect {
        /// 端口（9222）/ host:port / http://host:port / ws://…/devtools/browser/…（也可用全局 --cdp 传）
        target: Option<String>,
        /// 指定 --auto-connect 要读 DevToolsActivePort 的 user-data-dir（测试 / 非默认 profile 用）
        #[arg(long, value_name = "DIR")]
        user_data_dir: Option<PathBuf>,
        /// 钉住一个标签页：`--pin-tab` = 默认标签页；`--pin-tab 2` = 第 2 个；也收 targetId / URL / 标题片段。
        #[arg(long, value_name = "TARGET", num_args = 0..=1, default_missing_value = "")]
        pin_tab: Option<String>,
        /// 等 Chrome 144+「允许远程调试」确认框的最长秒数（默认：--auto-connect 25s，显式端口 10s）
        #[arg(long, value_name = "SECS")]
        consent_timeout: Option<u64>,
        /// 授权超时 / 被拒时怎么办：fail（默认，退出码 3）| fallback（降级为 reticle 托管的隔离内核）
        #[arg(long, value_name = "MODE", default_value = "fail")]
        on_timeout: String,
        /// 启动（或复用）持久化 profile 真浏览器并接管（等价旧 `profile launch`）
        #[arg(long = "launch-profile", value_name = "NAME")]
        launch_profile: Option<String>,
        /// 配合 --launch-profile 使用：固定调试端口（默认 9222）
        #[arg(long)]
        port: Option<u16>,
        /// 配合 --launch-profile 使用：启动后打开的地址（默认 about:blank）
        #[arg(long)]
        url: Option<String>,
        /// 多 Agent 逻辑 Tab Group 隔离名（自动新建并钉住独立标签页，不碰用户现有标签）
        #[arg(long = "tab-group", value_name = "NAME")]
        tab_group: Option<String>,
        /// Tab Group 颜色（grey/blue/red/yellow/green/pink/purple/cyan/orange，默认 blue）
        #[arg(long = "tab-group-color", value_name = "COLOR")]
        tab_group_color: Option<String>,
    },
    /// Space 生命周期（S3）：new / list / close
    Space {
        #[command(subcommand)]
        action: SpaceAction,
    },
    /// 列出所有 Space（等价 `space list`）
    #[command(hide = true)]
    Spaces,
    /// 观测事件：network / console / errors / har
    Observe {
        #[command(subcommand)]
        action: ObserveAction,
    },
    /// 看这个 Space 最近抓到的网络请求（observe v2；等价 `observe network`）
    #[command(hide = true)]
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
    /// 看这个 Space 最近的控制台输出（等价 `observe console`）
    #[command(hide = true)]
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
    /// 看这个 Space 最近的页面异常（等价 `observe errors`）
    #[command(hide = true)]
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
    /// 把 network 事件导成 HAR（等价 `observe har`）
    #[command(hide = true)]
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
    /// 列出当前 Space 的标签页（S4；等价 `tab list`）
    #[command(hide = true)]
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
        /// ref（21 / @21 / ref=21）或 CSS / role= / href= / text= / xpath= 定位符（省略时读 --target-file）
        #[arg(value_name = "TARGET")]
        target: Option<String>,
        /// 动作后输出差分（无变化输出 unchanged）
        #[arg(long)]
        diff: bool,
    },
    /// 高亮元素（CDP Overlay 叠加层，不往页面 DOM 里塞节点）
    Highlight {
        /// ref（21 / @21 / ref=21）或 CSS / role= / href= / text= / xpath= 定位符（省略时读 --target-file）
        #[arg(value_name = "TARGET")]
        target: Option<String>,
        /// 高亮停留时间（毫秒）
        #[arg(long, default_value_t = 800)]
        duration_ms: u64,
    },
    /// 双击元素
    Dblclick {
        /// ref（21 / @21 / ref=21）或 CSS / role= / href= / text= / xpath= 定位符（省略时读 --target-file）
        #[arg(value_name = "TARGET")]
        target: Option<String>,
        /// 动作后输出差分（无变化输出 unchanged）
        #[arg(long)]
        diff: bool,
        /// 动作后返回增量快照 delta
        #[arg(long)]
        delta: bool,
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
        /// <select> 元素（ref 或定位符；配 --target-file 时可省略）
        #[arg(value_name = "TARGET")]
        target: Option<String>,
        /// option 的 value 或可见文本（配 --target-file 时可省略）
        #[arg(allow_hyphen_values = true)]
        value: Option<String>,
        /// 动作后输出差分（无变化输出 unchanged）
        #[arg(long)]
        diff: bool,
        /// 动作后返回增量快照 delta
        #[arg(long)]
        delta: bool,
    },
    /// 给 <input type=file> 设文件（setInputFiles）
    Upload {
        /// <input type=file> 元素（ref 或定位符；配 --target-file 时可省略）
        #[arg(value_name = "TARGET")]
        target: Option<String>,
        /// 文件路径（可多个；目标没 multiple 时只能传一个）
        #[arg(value_name = "FILE")]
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
    /// 后退（浏览器历史）
    Back,
    /// 前进（浏览器历史）
    Forward,
    /// 刷新页面
    Reload,
    /// 导出 PDF（CDP Page.printToPDF）
    Pdf {
        /// 输出 PDF 路径
        out: PathBuf,
        /// 横向
        #[arg(long)]
        landscape: bool,
        /// 不打印背景
        #[arg(long)]
        no_background: bool,
        /// 缩放（0.1..2.0）
        #[arg(long)]
        scale: Option<f64>,
    },
    /// 抽取干净 Markdown 正文（isolated world）
    Read {
        /// 局部抽取：ref 或 CSS 选择器
        #[arg(long)]
        root: Option<String>,
        /// 最多字符数（默认 12000）
        #[arg(long)]
        max_chars: Option<u32>,
    },
    /// 断言：text / url / selector
    Assert {
        #[command(subcommand)]
        action: AssertAction,
    },
    /// 断言：文本包含/等于（等价 `assert text`）
    #[command(hide = true)]
    AssertText {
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
    /// 断言：当前 URL 包含子串或匹配正则（等价 `assert url`）
    #[command(hide = true)]
    AssertUrl {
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
    /// 断言：选择器 exists / visible / count（等价 `assert selector`）
    #[command(hide = true)]
    AssertSelector {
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
    /// 多步批量执行（等价 `flow run -`）
    #[command(hide = true)]
    Script {
        /// op 数组的 JSON 文件（缺省从 stdin 读）
        #[arg(long, value_name = "PATH")]
        file: Option<PathBuf>,
    },
    /// MCP server（stdio / Streamable HTTP JSON-RPC）
    Mcp {
        /// 只列出工具定义（默认 slim 12 个；minimal 3 / core 20 / full 26）
        #[arg(long)]
        list: bool,
        /// 校验全部工具 schema（结构校验；完整 Draft 2020-12 在 cargo test）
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
        /// 工具档位：minimal(3) | slim(默认 12) | core(20) | full(26)
        #[arg(long, default_value = "slim")]
        tools: String,
        /// 额外注册 connect 工具（接管已在运行的浏览器）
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
    /// 轻录放与批量回放：validate / inspect / run（支持 `-` 读 stdin 裸 op 数组）
    Flow {
        #[command(subcommand)]
        action: FlowAction,
    },
    /// 持久化 profile（等价 `connect --launch-profile`）
    #[command(hide = true)]
    Profile {
        #[command(subcommand)]
        action: ProfileAction,
    },
    /// Cookie：读取 Chrome/Edge 库、跨 Space 导出/导入（S3）
    Cookies {
        #[command(subcommand)]
        action: CookiesAction,
    },
    /// 设备与媒体偏好模拟（preset + 覆盖项；0.10.0 Wave 2）
    Emulate {
        /// 预设：desktop | mobile | tablet | iphone | android
        #[arg(long)]
        device: Option<String>,
        /// WxH（如 1280x720）
        #[arg(long)]
        viewport: Option<String>,
        /// 0.5..4.0
        #[arg(long)]
        dpr: Option<f64>,
        #[arg(long = "color-scheme")]
        color_scheme: Option<String>,
        #[arg(long = "reduced-motion")]
        reduced_motion: Option<String>,
        #[arg(long)]
        ua: Option<String>,
        #[arg(long)]
        touch: bool,
        #[arg(long)]
        reset: bool,
    },
    /// 提取页面全部链接（绝对 URL、去重）
    Links {
        /// 只抽这个 ref / CSS 选择器子树
        #[arg(long)]
        root: Option<String>,
        /// 只保留与当前页同源的链接
        #[arg(long = "same-origin")]
        same_origin: bool,
        /// 最多返回条数（默认 200）
        #[arg(long)]
        limit: Option<u32>,
    },
    /// 结构化抽取：table（表格 JSON/CSV）| meta（JSON-LD / OpenGraph / Meta）
    Extract {
        /// table | meta
        kind: String,
        /// 仅限 table：子树 ref / CSS 选择器
        #[arg(long)]
        root: Option<String>,
        /// 仅限 table：选择第 N 张表（0-based）
        #[arg(long)]
        index: Option<usize>,
        /// 输出格式：json（默认）| csv（仅 table）
        #[arg(long, default_value = "json")]
        format: String,
    },
    /// 结构快照或纯 Rust PNG 视觉像素比对（支持 --fail-on-diff CI 门禁）
    Diff(DiffArgs),
    /// 版本锁定内置 Skill 管理：get [core|mcp|flow] | install --harness <...>
    Skills {
        #[command(subcommand)]
        action: SkillsAction,
    },
    /// 本地零云端站点记忆：show / save / list / clear
    Memory {
        #[command(subcommand)]
        action: MemoryAction,
    },
    /// 并发批量抽取多 URL（read / links / text / eval）
    Batch {
        /// 目标 URL 列表（也可用 --file）
        urls: Vec<String>,
        /// 每行一个 URL（# 注释与空行忽略；- 读 stdin）
        #[arg(long)]
        file: Option<String>,
        /// 并发数（1..=16，默认 4）
        #[arg(long, default_value_t = 4)]
        concurrency: u32,
        /// read | links | text | eval
        #[arg(long, default_value = "read")]
        mode: String,
        /// eval 模式的 JS 表达式（其它模式传则报错）
        #[arg(long)]
        expr: Option<String>,
        /// 单 URL 超时（毫秒，默认 15000）
        #[arg(long = "timeout-ms", default_value_t = 15000)]
        timeout_ms: u64,
        /// 结果写 NDJSON 文件
        #[arg(long)]
        output: Option<String>,
    },
}
