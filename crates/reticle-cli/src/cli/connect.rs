//! `cli` 的 connect 命令组（0.7.0 拆分）。

use super::*;

#[allow(clippy::too_many_arguments)]
pub(crate) async fn connect_cmd(
    ctx: &Ctx,
    target: Option<String>,
    user_data_dir: Option<PathBuf>,
    pin_tab: Option<String>,
    consent_timeout: Option<u64>,
    on_timeout: &str,
    tab_group: Option<String>,
    tab_group_color: Option<String>,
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
        tab_group,
        tab_group_color,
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
pub(crate) async fn ensure_attached_from_flags(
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
