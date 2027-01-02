//! reticle 命令行入口。
//!
//! 退出码约定见 `docs/spec-s0-s1.md`：1 通用错误，2 参数错误，3 内核不可用，4 元素未找到。

mod cli;
mod mcp;
mod mcp_mrtr;
mod remote;

use std::io::Write;
use std::process::ExitCode;
use std::time::Duration;

use clap::Parser;

fn main() -> ExitCode {
    let argv = normalize_argv();
    if let Some(code) = cli::maybe_emit_help_json(&argv) {
        let _ = std::io::stdout().flush();
        return ExitCode::from(code);
    }
    let parsed = cli::Cli::parse_from(argv);
    // 常驻服务 / 显式要求才写文件日志；短命令只打控制台（0.6.0）。
    let resident = matches!(
        parsed.cmd,
        cli::Command::Gui { .. }
            | cli::Command::Serve { .. }
            | cli::Command::Mcp { .. }
            | cli::Command::Space {
                action: cli::SpaceAction::Reap { .. },
            }
    );
    let _log_guard = reticle_core::logging::init_with_file(
        if parsed.misc_opts.verbose {
            Some("debug")
        } else {
            None
        },
        parsed.misc_opts.log_json,
        reticle_core::logging::file_logging_wanted(
            parsed.misc_opts.verbose,
            parsed.misc_opts.log_json,
            resident,
        ),
    );
    // 顺手清 7 天前的自动截图（失败忽略）。
    reticle_core::paths::cleanup_old_screenshots(7);

    let json = parsed.json;
    // `serve` / `testserver` 是常驻服务，不能套看门狗（否则到点就被杀）；其余命令都有硬上限，
    // 保证「再糟也会结束并说清卡在哪一步」，而不是像之前那样 40 秒没输出然后挂死。
    let is_serve = matches!(
        parsed.cmd,
        cli::Command::Gui { .. }
            | cli::Command::Serve { .. }
            | cli::Command::Mcp { .. }
            | cli::Command::Space {
                action: cli::SpaceAction::Reap { .. },
            }
    );
    if !is_serve {
        reticle_core::watchdog::arm(watchdog_limit(&parsed), json);
    }

    // `space reap` 是纯同步的阻塞扫描（文件 + taskkill + thread::sleep），不碰 CDP；
    // main 的 tokio runtime 只为 async 命令服务，reap 完全绕开它 —— 让「同步命令」
    // 和「异步命令」的执行环境各自干净（早期在 async 上下文里嵌套临时 runtime
    // 发 CDP 调用，实测两种姿势都 panic：worker 线程 block_on 嵌套 /
    // "there is no reactor running"）。reap 是常驻进程，也不套看门狗。
    let is_reap = matches!(
        parsed.cmd,
        cli::Command::Space {
            action: cli::SpaceAction::Reap { .. },
        }
    );
    let runtime = if is_reap {
        None
    } else if is_serve {
        match tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
        {
            Ok(rt) => Some(rt),
            Err(e) => {
                eprintln!("初始化 tokio 运行时失败: {e}");
                return ExitCode::from(1);
            }
        }
    } else {
        // 短命令：单线程 runtime 足够（CDP 全是 IO 等待），少起 N-1 个 worker 线程。
        match tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
        {
            Ok(rt) => Some(rt),
            Err(e) => {
                eprintln!("初始化 tokio 运行时失败: {e}");
                return ExitCode::from(1);
            }
        }
    };
    let outcome = if let Some(ref rt) = runtime {
        rt.block_on(cli::run(parsed))
    } else {
        cli::run_reap(parsed)
    };

    let code = match outcome {
        Ok(code) => u32::from(code),
        Err(err) => {
            let message = err.user_message();
            if json {
                let mut payload = serde_json::json!({
                    "ok": false,
                    "error": message,
                    "kind": err.kind(),
                    "code": err.code(),
                    "exit_code": err.exit_code(),
                });
                if let Some(advice) = err.advice() {
                    payload["advice"] = serde_json::json!(advice);
                }
                println!("{payload}");
            } else {
                eprintln!("错误: {message}");
                if let Some(advice) = err.advice() {
                    eprintln!("建议: {advice}");
                }
            }
            tracing::debug!("命令失败: {err}");
            u32::try_from(err.exit_code()).unwrap_or(1)
        }
    };

    // 诊断信息先落地再退出：stdout 被重定向成管道时，任何没 flush 的内容都会丢。
    let _ = std::io::stdout().flush();
    let _ = std::io::stderr().flush();
    reticle_core::watchdog::disarm();

    // CDP 的 WebSocket 读任务会一直挂在 tokio 运行时里，正常走完 main 时运行时析构
    // 会等这些任务，表现成 CLI「命令早就成功了却退不出来」。命令逻辑此刻已经结束，
    // 直接结束进程，别给后台任务拖住的机会。
    drop(runtime);
    std::process::exit(i32::try_from(code).unwrap_or(1));
}

/// clap 的 `subcommand_precedence_over_arg` 会把 `--approve gui click` 里的 `gui` 当成子命令
/// （0.8.0 新增了 `reticle gui`）。这里把「`--approve` 紧跟 `gui`」改写成等号形式
/// `--approve=gui`，老写法继续可用，其余参数原样不动。
fn normalize_argv() -> Vec<std::ffi::OsString> {
    normalize_args(std::env::args_os().collect())
}

fn normalize_args(args: Vec<std::ffi::OsString>) -> Vec<std::ffi::OsString> {
    let mut out = Vec::with_capacity(args.len());
    let mut after_ddash = false;
    let mut i = 0;
    while i < args.len() {
        let text = args[i].to_string_lossy();
        if text == "--" {
            after_ddash = true;
        }
        if !after_ddash
            && text.eq_ignore_ascii_case("--approve")
            && i + 1 < args.len()
            && args[i + 1].to_string_lossy().eq_ignore_ascii_case("gui")
        {
            out.push(std::ffi::OsString::from("--approve=gui"));
            i += 2;
            continue;
        }
        out.push(args[i].clone());
        i += 1;
    }
    out
}

/// 命令硬上限：`max(120s, 命令预算 + 15s)`。
///
/// 命令预算取 `RETICLE_TIMEOUT_SECS`（未设/非法按默认 120s）与该命令自带的
/// `--timeout-ms`（如 `wait-for`）里较大的那个；再加 15s 余量，保证看门狗
/// 永远晚于命令自己的预算 —— 不会出现「CLI 先被看门狗杀掉、serve/内核侧
/// 的命令还在继续带副作用执行」。
fn watchdog_limit(parsed: &cli::Cli) -> Duration {
    let env_secs = std::env::var("RETICLE_TIMEOUT_SECS")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .filter(|v| *v > 0)
        .unwrap_or(reticle_core::watchdog::DEFAULT_LIMIT_SECS);
    let cmd_ms = match &parsed.cmd {
        cli::Command::WaitFor { timeout_ms, .. } => *timeout_ms,
        _ => 0,
    };
    let budget_ms = env_secs.saturating_mul(1000).max(cmd_ms);
    let floor = Duration::from_secs(reticle_core::watchdog::DEFAULT_LIMIT_SECS);
    (Duration::from_millis(budget_ms) + Duration::from_secs(15)).max(floor)
}

#[cfg(test)]
mod argv_tests {
    use super::normalize_args;
    use std::ffi::OsString;

    fn run(items: &[&str]) -> Vec<String> {
        let input: Vec<OsString> = items.iter().copied().map(OsString::from).collect();
        normalize_args(input)
            .into_iter()
            .map(|s| s.to_string_lossy().to_string())
            .collect()
    }

    #[test]
    fn approve_gui_rewritten_case_insensitive() {
        assert_eq!(
            run(&["reticle", "--approve", "GUI", "click", "21"]),
            vec!["reticle", "--approve=gui", "click", "21"]
        );
        assert_eq!(
            run(&["reticle", "--APPROVE", "gui", "click", "21"]),
            vec!["reticle", "--approve=gui", "click", "21"]
        );
    }

    #[test]
    fn stops_after_double_dash() {
        assert_eq!(
            run(&["reticle", "--", "--approve", "gui"]),
            vec!["reticle", "--", "--approve", "gui"]
        );
    }
}
