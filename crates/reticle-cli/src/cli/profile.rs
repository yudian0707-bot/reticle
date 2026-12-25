//! `cli` 的 profile 命令组（0.7.0 拆分）。

use super::*;

pub(crate) async fn profile_launch_cmd(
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
