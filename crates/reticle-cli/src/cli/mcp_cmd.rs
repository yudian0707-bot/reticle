use super::*;
use reticle_core::error::Result;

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
