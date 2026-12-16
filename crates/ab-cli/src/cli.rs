//! CLI 契约实现（`docs/spec-s0-s1.md`）。
//!
//! ```text
//! agent-browser --version
//! agent-browser serve [--port 8787] [--token <t>]
//! agent-browser doctor
//! agent-browser open <url> [--space default] [--json]
//! agent-browser title [--space default]
//! agent-browser url   [--space default]
//! agent-browser snapshot [--space default] [--format text|json] [--scope page|viewport] [--diff]
//! agent-browser click <ref|@ref|ref=N|selector> [--space default] [--diff]
//! agent-browser type <ref|selector> <text> [--space default] [--diff]
//! agent-browser press <Key> [--space default] [--diff]
//! agent-browser scroll <up|down|top|bottom|N> [--space default] [--diff]
//! agent-browser screenshot [--space default] [-o path.png]
//! agent-browser evaluate <expression>     # S1 附加：供验收脚本断言页面状态
//! ```

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use ab_core::action::{self, ScrollSpec, Target};
use ab_core::agent::{self, Policy, WaitTarget};
use ab_core::cdp::CdpClient;
use ab_core::cookie::{self, BrowserKind, Cookie, CookieFile};
use ab_core::error::{AbError, Result};
use ab_core::kernel::{detect, LaunchOptions};
use ab_core::paths;
use ab_core::snapshot::{self, Scope};
use ab_core::space::{Session, SpaceState};
use ab_core::stability;
use clap::{Parser, Subcommand};
use serde_json::{json, Value};

/// 专供 AI agent 使用的浏览器外壳。
#[derive(Debug, Parser)]
#[command(name = "agent-browser", version, about, long_about = None)]
pub struct Cli {
    /// Space 名（每个 Space = 独立内核进程 + 独立 user-data-dir + 独立端口）
    #[arg(long, global = true, default_value = "default", value_name = "NAME")]
    pub space: String,

    /// 输出单行 JSON 到 stdout
    #[arg(long, global = true)]
    pub json: bool,

    /// 显式指定内核可执行文件（默认优先 Chrome，回退 Edge）
    #[arg(long, global = true, value_name = "PATH")]
    pub chrome: Option<PathBuf>,

    /// 无头运行内核（默认 headful，便于人工接管）
    #[arg(long, global = true)]
    pub headless: bool,

    /// 输出调试日志
    #[arg(long, global = true, short = 'v')]
    pub verbose: bool,

    /// 允许导航的域名（可重复；自动包含子域）。不传 = 不限制
    #[arg(long = "allow-domain", global = true, value_name = "HOST")]
    pub allow_domain: Vec<String>,

    /// allowlist 文件（每行一个域名，`#` 开头为注释）
    #[arg(long, global = true, value_name = "PATH")]
    pub allowlist: Option<PathBuf>,

    /// 文件日志写成 JSON Lines（结构化日志，S6）
    #[arg(long = "log-json", global = true)]
    pub log_json: bool,

    /// 危险动作审批：true=直接放行，gui=等 GUI 里人工确认；不传=拒绝
    #[arg(long, global = true, value_name = "true|gui")]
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
        /// 输出路径（默认 %LOCALAPPDATA%\agent-browser\screenshots\）
        #[arg(short = 'o', long, value_name = "PATH")]
        out: Option<PathBuf>,
    },
    /// 在页面里执行 JS 表达式（S1 附加，供验收断言）
    Evaluate {
        /// JS 表达式
        expression: String,
    },
    /// Space 生命周期（S3）：new / list / close
    #[command(alias = "spaces")]
    Space {
        #[command(subcommand)]
        action: SpaceAction,
    },
    /// 等待元素或文本出现（S4）
    WaitFor {
        /// CSS 选择器
        #[arg(long)]
        selector: Option<String>,
        /// 页面文本片段
        #[arg(long)]
        text: Option<String>,
        /// 超时（毫秒）
        #[arg(long, default_value_t = 10_000)]
        timeout_ms: u64,
    },
    /// 列出当前 Space 的标签页（S4）
    Tabs,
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
        /// 只列出 12 个工具定义
        #[arg(long)]
        list: bool,
        /// 用 jsonschema 校验全部工具 schema
        #[arg(long)]
        validate: bool,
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
    /// 隐藏命令：部署侧用 `AB_TTL_SECS=<秒> agent-browser space reap` 常驻启动，不进 agent 契约。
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
struct Ctx {
    space: String,
    json: bool,
    launch: LaunchOptions,
    policy: Policy,
    approve: action::Approval,
}

impl Ctx {
    /// 操作层上下文（MCP 与 CLI 新命令共用）。
    fn agent(&self) -> agent::Ctx {
        agent::Ctx::new(self.space.clone(), self.launch.clone(), self.policy.clone())
    }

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
        } => space_reap(once),
        _ => unreachable!("main.rs 只把 space reap 路由到这里"),
    }
}

pub async fn run(cli: Cli) -> Result<u8> {
    let launch = LaunchOptions {
        kernel_path: cli.chrome.clone(),
        headless: cli.headless,
        ..LaunchOptions::default()
    };
    let mut allow = cli.allow_domain.clone();
    if let Some(path) = &cli.allowlist {
        let text = std::fs::read_to_string(path).map_err(|e| {
            AbError::BadArg(format!("读不到 allowlist 文件 {}: {e}", path.display()))
        })?;
        allow.extend(text.lines().map(str::to_string));
    }
    let ctx = Ctx {
        space: cli.space.clone(),
        json: cli.json,
        launch,
        policy: Policy::new(allow),
        approve: action::Approval::from_flag(cli.approve.as_deref().unwrap_or(""))?,
    };

    match cli.cmd {
        Command::Serve { port, token } => serve(&ctx, port, token).await,
        Command::Doctor => doctor(&ctx).await,
        Command::Open { url } => open(&ctx, &url).await,
        Command::Title => title(&ctx).await,
        Command::Url => url(&ctx).await,
        Command::Snapshot {
            format,
            scope,
            diff,
        } => snapshot_cmd(&ctx, &format, &scope, diff).await,
        Command::Click { target, diff } => click(&ctx, &target, diff).await,
        Command::Type { target, text, diff } => type_cmd(&ctx, &target, &text, diff).await,
        Command::Press { key, diff } => press(&ctx, &key, diff).await,
        Command::Scroll { direction, diff } => scroll(&ctx, &direction, diff).await,
        Command::Screenshot { out } => screenshot(&ctx, out.as_deref()).await,
        Command::Evaluate { expression } => evaluate(&ctx, &expression).await,
        Command::Space { action } => space_cmd(&ctx, action).await,
        Command::Cookies { action } => cookies_cmd(&ctx, action).await,
        Command::WaitFor {
            selector,
            text,
            timeout_ms,
        } => wait_for_cmd(&ctx, selector, text, timeout_ms).await,
        Command::Tabs => tabs_cmd(&ctx).await,
        Command::CdpRaw {
            method,
            params,
            browser,
        } => cdp_raw_cmd(&ctx, &method, &params, browser).await,
        Command::Bench {
            iterations,
            url,
            target,
        } => bench_cmd(&ctx, iterations, url.as_deref(), &target).await,
        Command::Mcp { list, validate } => mcp_cmd(&ctx, list, validate).await,
        Command::TestServer { port } => crate::testserver::serve(port).await,
    }
}

async fn serve(ctx: &Ctx, port: u16, token: Option<String>) -> Result<u8> {
    println!(
        "agent-browser {} · http://127.0.0.1:{port}",
        ab_core::VERSION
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

    ab_api::serve(ab_api::ServeConfig {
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
        format!("agent-browser {}", ab_core::VERSION),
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

    // 内核
    let mut kernel_failed = false;
    match detect::detect_kernel(ctx.launch.kernel_path.as_deref()) {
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
    let control_dir = ab_core::control::control_dir();
    let gui_online = ab_core::control::gui_online(&control_dir);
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
    let ttl_secs = ab_core::reaper::ttl_from_env().as_secs();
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
            format!(
                "未运行（`agent-browser space reap` 常驻进程负责回收空闲内核；TTL={ttl_secs}s）"
            )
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
    let detected_version = detect::detect_kernel(ctx.launch.kernel_path.as_deref())
        .ok()
        .map(|k| k.version);
    let spaces = SpaceState::list_all();
    if spaces.is_empty() {
        checks.push(("Space".to_string(), "warn", "还没有任何 Space".to_string()));
    }
    for space in spaces {
        let alive = ab_core::kernel::is_alive(space.port, &space.ws_url).await;
        let status = if alive { "ok" } else { "warn" };
        let detail = format!(
            "{}: pid={} port={} kernel={} v{} {}",
            space.name,
            space.pid,
            space.port,
            if space.kernel_kind.is_empty() {
                "?"
            } else {
                &space.kernel_kind
            },
            space.kernel_version,
            if alive {
                "存活".to_string()
            } else {
                "已失效（下次命令会自动重启）".to_string()
            }
        );
        checks.push((format!("Space {}", space.name), status, detail));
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

    let failed: Vec<&(String, &'static str, String)> =
        checks.iter().filter(|c| c.1 == "fail").collect();
    let code = if kernel_failed {
        3
    } else if failed.is_empty() {
        0
    } else {
        1
    };

    if ctx.json {
        let items: Vec<Value> = checks
            .iter()
            .map(|(name, status, detail)| json!({"name": name, "status": status, "detail": detail}))
            .collect();
        ctx.emit_json(&json!({
            "ok": code == 0,
            "version": ab_core::VERSION,
            "checks": items,
        }));
    } else {
        for (name, status, detail) in &checks {
            println!("[{status:4}] {name}: {detail}");
        }
        println!(
            "结论: {}",
            match code {
                0 => "全部通过",
                3 => "内核不可用",
                _ => "存在失败项",
            }
        );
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
    let target = ab_core::url::normalise(raw_url);
    ctx.policy.check_url(&target)?;
    let mut session = ctx.session().await?;
    session.client.navigate(&target).await?;
    let settle = stability::wait(&session.client, stability::SettleOptions::open()).await;
    let notices = stability::notices(&session.client)
        .await
        .unwrap_or_default();
    let title = session.client.current_title().await.unwrap_or_default();
    let final_url = session.client.current_url().await.unwrap_or_default();
    session.touch()?;

    let kernel = json!({
        "pid": session.kernel.pid,
        "port": session.kernel.port,
        "version": session.kernel.version,
        "reused": session.kernel.reused,
    });
    let messages = notices.messages();
    let mut human = format!(
        "已打开: {final_url}\n标题: {}\n内核: pid={} port={} v{}{}\n页面: {}",
        if title.is_empty() { "(空)" } else { &title },
        session.kernel.pid,
        session.kernel.port,
        session.kernel.version,
        if session.kernel.reused {
            " (复用)"
        } else {
            " (新启动)"
        },
        settle.describe()
    );
    for msg in &messages {
        human.push_str(&format!("\n注意: {msg}"));
    }
    ctx.emit(
        json!({
            "ok": true,
            "space": ctx.space,
            "url": final_url,
            "title": title,
            "kernel": kernel,
            "settle": settle.to_json(),
            "notices": notices.to_json(),
        }),
        human,
    );
    Ok(0)
}

async fn title(ctx: &Ctx) -> Result<u8> {
    let mut session = ctx.session().await?;
    let value = session.client.current_title().await?;
    session.touch()?;
    ctx.emit(
        json!({"ok": true, "space": ctx.space, "title": value}),
        value.clone(),
    );
    Ok(0)
}

async fn url(ctx: &Ctx) -> Result<u8> {
    let mut session = ctx.session().await?;
    let value = session.client.current_url().await?;
    session.touch()?;
    ctx.emit(
        json!({"ok": true, "space": ctx.space, "url": value}),
        value.clone(),
    );
    Ok(0)
}

async fn snapshot_cmd(ctx: &Ctx, format: &str, scope: &str, diff: bool) -> Result<u8> {
    let want_json = match format.to_ascii_lowercase().as_str() {
        "json" => true,
        "text" => ctx.json,
        other => {
            return Err(AbError::BadArg(format!(
                "--format 只支持 text 或 json，收到: {other}"
            )))
        }
    };
    let scope = Scope::parse(scope)?;

    let mut session = ctx.session().await?;
    session.ensure_snapshot().await?;
    // 短等待（250 ms 静默 / 1.5 s 上限）：快照是高频操作，不能像 open 那样等。
    // 撞上限也不报错 —— 把 settle 落在 stats 里，让调用方自己看要不要重拍。
    let settle = stability::wait(&session.client, stability::SettleOptions::snapshot()).await;
    let mut snap = snapshot::capture(&session.client, snapshot::Options { scope, diff }).await?;
    attach_settle(&mut snap.stats, &settle);
    session.remember_snapshot_doc(&snap.doc_id);
    session.touch()?;

    if want_json {
        ctx.emit_json(&snap.to_json());
    } else if diff {
        print_diff(&snap);
    } else {
        print!("{}", snap.to_text());
    }
    Ok(0)
}

/// 把稳定判定的结果塞进快照 stats（`stats.settle`）。
///
/// 只进 JSON，不动紧凑文本：文本要与「上一次快照」逐字节可比（`--diff`/幂等），
/// 往里加一行时间戳式的东西会让每次快照都「变了」。
fn attach_settle(stats: &mut Value, settle: &stability::SettleReport) {
    if let Some(obj) = stats.as_object_mut() {
        obj.insert("settle".to_string(), settle.to_json());
    }
}

/// 差分的人类可读输出：三条规则
/// * 无变化 → 就是一行 `unchanged`（要求 5 的硬要求，不能被「空输出」糊过去）；
/// * 有基线 → 只打变化部分；
/// * 页面换了（新文档没有基线）→ 退化成整页快照，避免 agent 以为「页面没变」。
fn print_diff(snap: &snapshot::Snapshot) {
    let first = snap
        .diff
        .as_ref()
        .and_then(|d| d.get("first"))
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(true);
    match snap.diff_text() {
        Some(text) if !first => println!("{text}"),
        _ => {
            println!("# 页面已切换（新文档没有差分基线），下面是整页快照");
            print!("{}", snap.to_text());
        }
    }
}

/// 动作之后的差分：只回传变化部分。
async fn action_diff(ctx: &Ctx, session: &mut Session) -> Result<()> {
    session.ensure_snapshot().await?;
    let snap = snapshot::capture(
        &session.client,
        snapshot::Options {
            scope: Scope::Page,
            diff: true,
        },
    )
    .await?;
    session.remember_snapshot_doc(&snap.doc_id);
    if ctx.json {
        ctx.emit_json(&json!({
            "ok": true,
            "space": ctx.space,
            "unchanged": snap.unchanged(),
            "diff": snap.diff,
            "diff_text": snap.diff_text,
            "url": snap.url,
        }));
    } else {
        print_diff(&snap);
    }
    Ok(())
}

async fn click(ctx: &Ctx, raw_target: &str, diff: bool) -> Result<u8> {
    let target = Target::parse(raw_target)?;
    let mut session = ctx.session().await?;
    let outcome = action::click(
        &session.client,
        &target,
        session.state.snapshot_doc_id.as_deref(),
        ctx.approve,
        &ctx.space,
    )
    .await?;
    session.touch()?;
    if diff {
        action_diff(ctx, &mut session).await?;
        return Ok(0);
    }
    ctx.emit(
        json!({
            "ok": true,
            "space": ctx.space,
            "target": raw_target,
            "mode": outcome.mode,
            "tag": outcome.tag,
            "name": outcome.name,
        }),
        format!(
            "已点击 {} · {}<{}> {}",
            target.describe(),
            outcome.mode,
            outcome.tag,
            outcome.name
        ),
    );
    Ok(0)
}

async fn type_cmd(ctx: &Ctx, raw_target: &str, text: &str, diff: bool) -> Result<u8> {
    let target = Target::parse(raw_target)?;
    let mut session = ctx.session().await?;
    let value = action::type_text(
        &session.client,
        &target,
        text,
        session.state.snapshot_doc_id.as_deref(),
    )
    .await?;
    session.touch()?;
    if diff {
        action_diff(ctx, &mut session).await?;
        return Ok(0);
    }
    ctx.emit(
        json!({"ok": true, "space": ctx.space, "target": raw_target, "value": value}),
        format!("已输入到 {}: {:?}", target.describe(), value),
    );
    Ok(0)
}

async fn press(ctx: &Ctx, key: &str, diff: bool) -> Result<u8> {
    let mut session = ctx.session().await?;
    action::press(&session.client, key).await?;
    session.touch()?;
    if diff {
        action_diff(ctx, &mut session).await?;
        return Ok(0);
    }
    ctx.emit(
        json!({"ok": true, "space": ctx.space, "key": key}),
        format!("已按键: {key}"),
    );
    Ok(0)
}

async fn scroll(ctx: &Ctx, direction: &str, diff: bool) -> Result<u8> {
    let spec = ScrollSpec::parse(direction)?;
    let mut session = ctx.session().await?;
    let outcome = action::scroll(&session.client, spec).await?;
    session.touch()?;
    if diff {
        action_diff(ctx, &mut session).await?;
        return Ok(0);
    }
    ctx.emit(
        json!({
            "ok": true,
            "space": ctx.space,
            "before": outcome.before,
            "after": outcome.after,
            "max": outcome.max,
            "via_wheel": outcome.via_wheel,
        }),
        format!(
            "滚动: {} -> {}（可滚上限 {}）{}",
            outcome.before,
            outcome.after,
            outcome.max,
            if outcome.via_wheel {
                " · 鼠标滚轮回退"
            } else {
                ""
            }
        ),
    );
    Ok(0)
}

async fn screenshot(ctx: &Ctx, out: Option<&Path>) -> Result<u8> {
    let mut session = ctx.session().await?;
    let path = action::screenshot(&session.client, out, &ctx.space).await?;
    session.touch()?;
    let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
    ctx.emit(
        json!({"ok": true, "space": ctx.space, "path": path.display().to_string(), "bytes": size}),
        format!("截图: {}（{size} 字节）", path.display()),
    );
    Ok(0)
}

async fn evaluate(ctx: &Ctx, expression: &str) -> Result<u8> {
    let mut session = ctx.session().await?;
    let value = session.client.evaluate(expression).await?;
    session.touch()?;
    let human = match &value {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    };
    ctx.emit(
        json!({"ok": true, "space": ctx.space, "value": value}),
        human,
    );
    Ok(0)
}

// ---------------------------------------------------------------------------
// S4：wait_for / tabs / cdp_raw / MCP
// ---------------------------------------------------------------------------

async fn wait_for_cmd(
    ctx: &Ctx,
    selector: Option<String>,
    text: Option<String>,
    timeout_ms: u64,
) -> Result<u8> {
    let target = match (selector, text) {
        (Some(sel), None) => WaitTarget::Selector(sel),
        (None, Some(text)) => WaitTarget::Text(text),
        _ => {
            return Err(AbError::BadArg(
                "--selector 与 --text 必须二选一".to_string(),
            ))
        }
    };
    let value = agent::wait_for(&ctx.agent(), &target, Duration::from_millis(timeout_ms)).await?;
    let human = format!(
        "已出现（{} ms）：{}",
        value["waited_ms"].as_u64().unwrap_or(0),
        value["selector"]
            .as_str()
            .map(|s| format!("selector={s}"))
            .or_else(|| value["text"].as_str().map(|t| format!("text={t:?}")))
            .unwrap_or_default()
    );
    ctx.emit(value, human);
    Ok(0)
}

async fn tabs_cmd(ctx: &Ctx) -> Result<u8> {
    let value = agent::tabs(&ctx.agent()).await?;
    let mut human = format!(
        "Space `{}` 共 {} 个标签页",
        ctx.space,
        value["count"].as_u64().unwrap_or(0)
    );
    if let Some(tabs) = value["tabs"].as_array() {
        for tab in tabs {
            human.push_str(&format!(
                "\n{} {:<44} {}",
                if tab["current"].as_bool().unwrap_or(false) {
                    "*"
                } else {
                    " "
                },
                tab["title"].as_str().unwrap_or(""),
                tab["url"].as_str().unwrap_or("")
            ));
        }
    }
    ctx.emit(value, human);
    Ok(0)
}

async fn cdp_raw_cmd(ctx: &Ctx, method: &str, raw_params: &str, browser: bool) -> Result<u8> {
    let params: Value = serde_json::from_str(raw_params)
        .map_err(|e| AbError::BadArg(format!("--params 不是合法 JSON: {e}")))?;
    let value = agent::cdp_raw(&ctx.agent(), method, params, !browser).await?;
    let human = serde_json::to_string_pretty(&value["result"]).unwrap_or_default();
    ctx.emit(value, human);
    Ok(0)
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

async fn mcp_cmd(ctx: &Ctx, list: bool, validate: bool) -> Result<u8> {
    if list {
        crate::mcp::print_tools(ctx.json);
        return Ok(0);
    }
    if validate {
        return crate::mcp::validate_tools();
    }
    crate::mcp::serve(ctx.space.clone(), ctx.launch.clone(), ctx.policy.clone()).await
}

// ---------------------------------------------------------------------------
// S3：Space 生命周期
// ---------------------------------------------------------------------------

async fn space_cmd(ctx: &Ctx, action: SpaceAction) -> Result<u8> {
    match action {
        SpaceAction::New { name, copy_from } => space_new(ctx, &name, copy_from.as_deref()).await,
        SpaceAction::List => space_list(ctx).await,
        SpaceAction::Reap { once } => space_reap(once),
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
        .map(|s| s.pid != 0 && ab_core::proc::pid_alive(s.pid))
        .unwrap_or(false);

    if let Some(src) = copy_from {
        if paths::sanitize(src) != src {
            return Err(AbError::BadArg(format!("源 Space 名非法: {src}")));
        }
        let src_state = SpaceState::load(src)
            .ok_or_else(|| AbError::BadArg(format!("源 Space `{src}` 不存在")))?;
        if src_state.pid != 0 && ab_core::proc::pid_alive(src_state.pid) {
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
            "pid": state.pid,
            "port": state.port,
            "ws_url": state.ws_url,
            "kernel": state.kernel_kind,
            "version": state.kernel_version,
            "profile": state.user_data_dir,
            "reused": session.kernel.reused,
        }),
        format!(
            "Space `{}`{} pid={} port={} 内核={} {} profile={}",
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
            state.pid != 0 && ab_core::proc::pid_alive(state.pid)
        } else {
            ab_core::kernel::is_alive(state.port, &state.ws_url).await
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
        let idle = ab_core::reaper::idle_ms(&state, now);
        rows.push(json!({
            "name": state.name,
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
            if row["alive"].as_bool().unwrap_or(false) {
                ""
            } else {
                " (dead)"
            },
        );
    }
    Ok(0)
}

/// TTL 回收器：`--once` 单轮扫描（验收断言用），缺省常驻（每 [`ab_core::reaper::SCAN_INTERVAL`] 一轮）。
/// 是常驻服务，main.rs 已把它列进看门狗豁免名单。
fn space_reap(once: bool) -> Result<u8> {
    let ttl = ab_core::reaper::ttl_from_env();
    if once {
        // --once 是给验收/排查用的：这一轮每个 Space 的处置都要可见（skip_* 也是证据）。
        let outcomes = ab_core::reaper::reap_pass(ttl)?;
        print_reap_outcomes(&outcomes, true);
        return Ok(0);
    }
    let started = std::time::Instant::now();
    println!(
        "agent-browser space reap · TTL={}s · 扫描间隔={}s · 数据目录 {}",
        ttl.as_secs(),
        ab_core::reaper::SCAN_INTERVAL.as_secs(),
        paths::root_dir().display()
    );
    ab_core::reaper::run_forever(ttl, |outcomes| {
        print_reap_outcomes(outcomes, true);
    })?;
    tracing::debug!(elapsed = ?started.elapsed(), "reaper 退出");
    Ok(0)
}

/// 打印一轮处置结果：只报 `reaped*` / `cleanup_stale_state`（skip_* 属于正常无操作，
/// 常驻模式下打出来只会刷屏；`--once` 模式由调用方决定要不要全部展开）。
fn print_reap_outcomes(outcomes: &[ab_core::reaper::ReapOutcome], show_all: bool) {
    for o in outcomes {
        let interesting = o.action != "skip_fresh" && o.action != "skip_locked";
        if !interesting && !show_all {
            continue;
        }
        println!(
            "{{\"reap\":\"{}\",\"space\":\"{}\",\"pid\":{},\"idle_ms\":{}}}",
            o.action, o.name, o.pid, o.idle_ms
        );
    }
}

async fn space_close(name: &str, purge: bool) -> Result<u8> {
    if paths::sanitize(name) != name {
        return Err(AbError::BadArg(format!("Space 名非法: {name}")));
    }
    let state = SpaceState::load(name);
    if state.is_none() && !purge {
        return Err(AbError::BadArg(format!(
            "Space `{name}` 不存在（没有状态文件）"
        )));
    }

    let pid = state.as_ref().map(|s| s.pid).unwrap_or(0);
    let ws_url = state.as_ref().map(|s| s.ws_url.clone()).unwrap_or_default();
    let mut killed = false;
    let mut graceful = false;
    if pid != 0 && ab_core::proc::pid_alive(pid) {
        // 先请浏览器自己退出（`Browser.close`）：taskkill /F 会让 Chromium 来不及把
        // cookie / session 刷进 SQLite，登录态会在下次启动时丢 —— Plan B 的持久化就靠它。
        graceful = request_browser_close(&ws_url).await;
        if graceful {
            for _ in 0..50 {
                if !ab_core::proc::pid_alive(pid) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }
    }
    if pid != 0 && ab_core::proc::pid_alive(pid) {
        ab_core::kernel::kill_pid(pid);
        killed = true;
        // taskkill /T /F 之后通常 <1s 退干净；给 2s 让 pid 真的消失，报告不说假话。
        for _ in 0..20 {
            if !ab_core::proc::pid_alive(pid) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }
    let alive_after = pid != 0 && ab_core::proc::pid_alive(pid);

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
