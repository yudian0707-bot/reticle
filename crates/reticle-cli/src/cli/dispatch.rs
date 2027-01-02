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
    let mut launch = LaunchOptions {
        kernel_path: cli.chrome.clone(),
        headless: !cli.headful,
        extra_args: cli.chrome_args.clone(),
        ..LaunchOptions::default()
    };
    apply_engine_opts(&mut launch, &cli.engine_opts)?;
    let block_trackers_flag = cli.net_opts.block_trackers || env_flag("RETICLE_BLOCK_TRACKERS");
    let block_private_flag =
        cli.net_opts.block_private_network || env_flag("RETICLE_BLOCK_PRIVATE_NETWORK");
    launch.block_private_network = block_private_flag;
    // auto 规则：--headful 需要真窗口浏览器 → 直接 Chromium（Obscura 无头）。
    if launch.engine == reticle_core::kernel::EngineChoice::Auto && !launch.headless {
        launch.engine = reticle_core::kernel::EngineChoice::Chromium;
    }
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
            policy.block_trackers = block_trackers_flag;
            policy.block_private_network = block_private_flag;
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
            | Command::Observe { .. }
            | Command::Doctor
            | Command::Serve { .. }
            | Command::Engine { .. }
            | Command::Mcp { .. }
            | Command::Gui { .. }
            | Command::Skills { .. }
            | Command::Memory { .. }
            | Command::Diff(_)
    );
    if !skip_pre_attach && (cdp_flag.is_some() || auto_connect_flag) {
        ensure_attached_from_flags(&ctx, cdp_flag.clone(), auto_connect_flag).await?;
    }

    match cli.cmd {
        Command::Serve { port, token } => serve(&ctx, port, token).await,
        Command::Engine { action } => engine_cmd(&ctx, action).await,
        Command::Emulate {
            device,
            viewport,
            dpr,
            color_scheme,
            reduced_motion,
            ua,
            touch,
            reset,
        } => {
            emulate_cmd(
                &ctx,
                device,
                viewport,
                dpr,
                color_scheme,
                reduced_motion,
                ua,
                touch,
                reset,
            )
            .await
        }
        Command::Links {
            root,
            same_origin,
            limit,
        } => {
            let root = root
                .map(|r| {
                    if is_ref_arg(&r) {
                        Ok(r)
                    } else {
                        ctx.read_arg(&r)
                    }
                })
                .transpose()?;
            links_cmd(&ctx, root, same_origin, limit).await
        }
        Command::Extract {
            kind,
            root,
            index,
            format,
        } => {
            let root = root
                .map(|r| {
                    if is_ref_arg(&r) {
                        Ok(r)
                    } else {
                        ctx.read_arg(&r)
                    }
                })
                .transpose()?;
            extract_cmd(&ctx, kind, root, index, format).await
        }
        Command::Diff(d) => {
            diff_cmd(
                &ctx,
                &d.left,
                &d.right,
                &d.mode,
                d.threshold,
                d.fail_on_diff,
                d.out.as_deref(),
                d.tolerance,
            )
            .await
        }
        Command::Skills { action } => skills_cmd(&ctx, action),
        Command::Memory { action } => memory_cmd(&ctx, action),
        Command::Batch {
            urls,
            file,
            concurrency,
            mode,
            expr,
            timeout_ms,
            output,
        } => {
            batch_cmd(
                &ctx,
                urls,
                file,
                concurrency,
                mode,
                expr,
                timeout_ms,
                output,
            )
            .await
        }
        Command::Doctor => doctor(&ctx).await,
        Command::Connect {
            target,
            user_data_dir,
            pin_tab,
            consent_timeout,
            on_timeout,
            launch_profile,
            port,
            url,
            tab_group,
            tab_group_color,
        } => {
            if let Some(name) = launch_profile {
                if target.is_some()
                    || cdp_flag.is_some()
                    || auto_connect_flag
                    || user_data_dir.is_some()
                    || pin_tab.is_some()
                    || consent_timeout.is_some()
                    || !on_timeout.eq_ignore_ascii_case("fail")
                    || tab_group.is_some()
                    || tab_group_color.is_some()
                {
                    return Err(AbError::BadArg(
                        "--launch-profile 与 <target>/--cdp/--auto-connect/--user-data-dir/--pin-tab/--consent-timeout/--on-timeout/--tab-group 互斥"
                            .to_string(),
                    ));
                }
                profile_launch_cmd(&ctx, &name, port, url.as_deref()).await
            } else if port.is_some() || url.is_some() {
                Err(AbError::BadArg(
                    "--port / --url 仅与 --launch-profile 配合使用".to_string(),
                ))
            } else {
                connect_cmd(
                    &ctx,
                    target,
                    user_data_dir,
                    pin_tab,
                    consent_timeout,
                    &on_timeout,
                    tab_group,
                    tab_group_color,
                    cdp_flag,
                    auto_connect_flag,
                )
                .await
            }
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
            interactive,
            depth,
        } => {
            let root = match root {
                Some(r) if is_ref_arg(&r) => Some(r),
                Some(r) => Some(ctx.read_arg(&r)?),
                None => None,
            };
            snapshot_cmd(
                &ctx,
                &format,
                &scope,
                diff,
                raw_clickable,
                root,
                no_closed_shadow,
                interactive,
                depth,
            )
            .await
        }
        Command::Click {
            target,
            diff,
            delta,
        } => click(&ctx, &ctx.target_or_file(target.as_deref())?, diff, delta).await,
        Command::Type {
            target,
            text,
            submit,
            diff,
            delta,
        } => {
            let (t, raw_text) = match (target, text) {
                (Some(t), Some(x)) => (Some(t), x),
                (Some(x), None) if ctx.target_file.is_some() => (None, x),
                _ => {
                    return Err(reticle_core::error::AbError::BadArg(
                        "type 需要 <target> <text>（或 --target-file + <text>）".to_string(),
                    ))
                }
            };
            type_cmd(
                &ctx,
                &ctx.target_or_file(t.as_deref())?,
                &ctx.read_arg(&raw_text)?,
                submit,
                diff,
                delta,
            )
            .await
        }
        Command::Press { key, diff, delta } => press(&ctx, &key, diff, delta).await,
        Command::Scroll { direction, diff } => scroll(&ctx, &direction, diff).await,
        Command::Screenshot {
            out,
            annotate,
            target,
        } => screenshot(&ctx, out.as_deref(), annotate, target).await,
        Command::Evaluate { expression } => {
            let expression = ctx.read_arg(&expression)?;
            evaluate(&ctx, &expression).await
        }
        Command::Space { action } => space_cmd(&ctx, action).await,
        Command::Spaces => space_list(&ctx).await,
        Command::Observe { action } => match action {
            ObserveAction::Network {
                failed,
                count,
                clear,
                limit,
                id,
            } => network_cmd(&ctx, failed, count, clear, limit, id),
            ObserveAction::Console {
                count,
                clear,
                limit,
                level,
            } => console_cmd(&ctx, count, clear, limit, level.as_deref()),
            ObserveAction::Errors {
                count,
                clear,
                limit,
            } => errors_cmd(&ctx, count, clear, limit),
            ObserveAction::Har { out, limit } => har_cmd(&ctx, &out, limit),
        },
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
        } => {
            let selector = selector.map(|v| ctx.read_arg(&v)).transpose()?;
            let text = text.map(|v| ctx.read_arg(&v)).transpose()?;
            let fn_expr = fn_expr.map(|v| ctx.read_arg(&v)).transpose()?;
            wait_for_cmd(&ctx, selector, text, fn_expr, url, timeout_ms).await
        }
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
        Command::Dblclick {
            target,
            diff,
            delta,
        } => dblclick_cmd(&ctx, &ctx.target_or_file(target.as_deref())?, diff, delta).await,
        Command::Drag { from, to, diff } => {
            drag_cmd(&ctx, &ctx.target_arg(&from)?, &ctx.read_arg(&to)?, diff).await
        }
        Command::Select {
            target,
            value,
            diff,
            delta,
        } => {
            let (t, raw_value) = match (target, value) {
                (Some(t), Some(v)) => (Some(t), v),
                (Some(v), None) if ctx.target_file.is_some() => (None, v),
                _ => {
                    return Err(reticle_core::error::AbError::BadArg(
                        "select 需要 <target> <value>（或 --target-file + <value>）".to_string(),
                    ))
                }
            };
            let value = ctx.read_arg(&raw_value)?;
            select_cmd(
                &ctx,
                &ctx.target_or_file(t.as_deref())?,
                &value,
                diff,
                delta,
            )
            .await
        }
        Command::Upload {
            target,
            files,
            diff,
        } => {
            let (mut t, mut files) = (target, files);
            if files.is_empty() && ctx.target_file.is_some() {
                if let Some(first) = t.take() {
                    files = vec![first];
                }
            }
            if files.is_empty() {
                return Err(reticle_core::error::AbError::BadArg(
                    "upload 至少需要一个文件".to_string(),
                ));
            }
            upload_cmd(&ctx, &ctx.target_or_file(t.as_deref())?, &files, diff).await
        }
        Command::Dialog { action } => dialog_cmd(&ctx, &action).await,
        Command::Fetch {
            url,
            method,
            body,
            headers,
        } => {
            let body = match body {
                Some(b) => Some(ctx.read_arg(&b)?),
                None => None,
            };
            fetch_cmd(&ctx, &url, &method, body.as_deref(), &headers).await
        }
        Command::Back => back(&ctx).await,
        Command::Forward => forward(&ctx).await,
        Command::Reload => reload(&ctx).await,
        Command::Pdf {
            out,
            landscape,
            no_background,
            scale,
        } => pdf_cmd(&ctx, &out, landscape, no_background, scale).await,
        Command::Read { root, max_chars } => {
            let root = root
                .map(|r| {
                    if is_ref_arg(&r) {
                        Ok(r)
                    } else {
                        ctx.read_arg(&r)
                    }
                })
                .transpose()?;
            read_cmd(&ctx, root, max_chars).await
        }
        Command::Assert { action } => match action {
            AssertAction::Text {
                target,
                text,
                mode,
                negate,
            } => {
                let text = ctx.read_arg(&text)?;
                assert_text_cmd(&ctx, target, text, &mode, negate).await
            }
            AssertAction::Url {
                contains,
                regex,
                negate,
            } => assert_url_cmd(&ctx, contains, regex, negate).await,
            AssertAction::Selector {
                target,
                state,
                count,
                negate,
            } => assert_selector_cmd(&ctx, target, &state, count, negate).await,
        },
        Command::AssertText {
            target,
            text,
            mode,
            negate,
        } => {
            let text = ctx.read_arg(&text)?;
            assert_text_cmd(&ctx, target, text, &mode, negate).await
        }
        Command::AssertUrl {
            contains,
            regex,
            negate,
        } => assert_url_cmd(&ctx, contains, regex, negate).await,
        Command::AssertSelector {
            target,
            state,
            count,
            negate,
        } => assert_selector_cmd(&ctx, target, &state, count, negate).await,
        Command::Script { file } => script_cmd(&ctx, file.as_deref()).await,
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
    }
}
