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

use std::path::{Path, PathBuf};

use ab_core::action::{self, ScrollSpec, Target};
use ab_core::error::{AbError, Result};
use ab_core::kernel::{detect, LaunchOptions};
use ab_core::paths;
use ab_core::snapshot::{self, Scope};
use ab_core::space::{Session, SpaceState};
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
}

/// 渲染上下文：全局参数 + 内核启动选项。
struct Ctx {
    space: String,
    json: bool,
    launch: LaunchOptions,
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
}

/// 解析全局参数并分发子命令。
pub async fn run(cli: Cli) -> Result<u8> {
    let launch = LaunchOptions {
        kernel_path: cli.chrome.clone(),
        headless: cli.headless,
        ..LaunchOptions::default()
    };
    let ctx = Ctx {
        space: cli.space.clone(),
        json: cli.json,
        launch,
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

    // 已落盘的 Space 存活情况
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

async fn open(ctx: &Ctx, raw_url: &str) -> Result<u8> {
    let target = ab_core::url::normalise(raw_url);
    let mut session = ctx.session().await?;
    session.client.navigate(&target).await?;
    let title = session.client.current_title().await.unwrap_or_default();
    let final_url = session.client.current_url().await.unwrap_or_default();
    session.touch()?;

    let kernel = json!({
        "pid": session.kernel.pid,
        "port": session.kernel.port,
        "version": session.kernel.version,
        "reused": session.kernel.reused,
    });
    ctx.emit(
        json!({"ok": true, "space": ctx.space, "url": final_url, "title": title, "kernel": kernel}),
        format!(
            "已打开: {final_url}\n标题: {}\n内核: pid={} port={} v{}{}",
            if title.is_empty() { "(空)" } else { &title },
            session.kernel.pid,
            session.kernel.port,
            session.kernel.version,
            if session.kernel.reused {
                " (复用)"
            } else {
                " (新启动)"
            }
        ),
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
    let snap = snapshot::capture(&session.client, snapshot::Options { scope, diff }).await?;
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
