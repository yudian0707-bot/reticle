use super::bench::*;
use super::commands::*;
use super::commands2::*;
use super::connect::*;
use super::cookies::*;
use super::doctor::*;
use super::flow::*;
use super::gui::*;
use super::mcp_cmd::*;
use super::observe::*;
use super::profile::*;
use super::script_cmd::*;
use super::serve::*;
use super::space::*;
use super::space_extra::*;
use super::webmcp::*;
use super::*;
use reticle_core::action::{self};
use reticle_core::agent::{self, Policy};
use reticle_core::error::{AbError, Result};
use reticle_core::kernel::LaunchOptions;
use reticle_core::paths;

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
        target_file: cli.target_file.clone(),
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
        Command::Click { target, diff } => {
            click(
                &ctx,
                &ctx.target_arg(target.as_deref().unwrap_or(""))?,
                diff,
            )
            .await
        }
        Command::Type { target, text, diff } => {
            type_cmd(&ctx, &ctx.target_arg(&target)?, &ctx.read_arg(&text)?, diff).await
        }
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
        Command::Hover { target, diff } => {
            hover_cmd(
                &ctx,
                &ctx.target_arg(target.as_deref().unwrap_or(""))?,
                diff,
            )
            .await
        }
        Command::Highlight {
            target,
            duration_ms,
        } => {
            highlight_cmd(
                &ctx,
                &ctx.target_arg(target.as_deref().unwrap_or(""))?,
                duration_ms,
            )
            .await
        }
        Command::Dblclick { target, diff } => {
            dblclick_cmd(
                &ctx,
                &ctx.target_arg(target.as_deref().unwrap_or(""))?,
                diff,
            )
            .await
        }
        Command::Drag { from, to, diff } => {
            drag_cmd(&ctx, &ctx.target_arg(&from)?, &ctx.target_arg(&to)?, diff).await
        }
        Command::Select {
            target,
            value,
            diff,
        } => select_cmd(&ctx, &ctx.target_arg(&target)?, &value, diff).await,
        Command::Upload {
            target,
            files,
            diff,
        } => upload_cmd(&ctx, &ctx.target_arg(&target)?, &files, diff).await,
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
