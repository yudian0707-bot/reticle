//! `cli` 的 webmcp 命令组（0.7.0 拆分）。

use super::*;

pub(crate) async fn webmcp_cmd(ctx: &Ctx, action: WebmcpAction) -> Result<u8> {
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
