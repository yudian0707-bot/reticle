//! WebMCP（`document.modelContext`）：读页面注册的工具，并可调用其中一个。
//!
//! Chrome 159 起二进制里已有实现，但要显式打开特性：
//!
//! ```text
//! reticle --chrome-arg=--enable-features=WebMCP --space work open <url>
//! reticle --space work webmcp list
//! reticle --space work webmcp invoke add --args '{"a":1,"b":2}'
//! ```
//!
//! 边界：
//! - 只读 + 显式调用，不替页面注册工具；
//! - 工具带 `origin` 且与当前页不同源时标 `crossOrigin`，默认拒绝调用（退出码 5），
//!   要放行必须 `--allow-cross-origin`；
//! - 内核没有这个 API 时给出明确提示，而不是空列表。

use serde_json::{json, Value};

use crate::agent::Ctx;
use crate::error::{AbError, Result};

/// 页面是否提供 WebMCP（没有就返回 `false`，不抛）。
pub const PROBE_JS: &str =
    r#"(() => !!(document.modelContext && document.modelContext.getTools))()"#;

const NO_API: &str = "WebMCP 不可用：启动内核时加 --chrome-arg=--enable-features=WebMCP";

/// 列出页面注册的工具。
pub async fn list(ctx: &Ctx) -> Result<Value> {
    let mut session = ctx.session().await?;
    let js = format!(
        r#"(async () => {{
            const mc = document.modelContext;
            if (!mc || !mc.getTools) return {{ok:false, error:{no_api}}};
            const tools = await mc.getTools();
            return {{ok:true, tools: tools.map(t => ({{
                name: t.name,
                title: t.title || null,
                description: t.description || "",
                inputSchema: t.inputSchema || null,
                outputSchema: t.outputSchema || null,
                origin: t.origin || null,
                crossOrigin: !!(t.origin && t.origin !== location.origin),
            }}))}};
        }})()"#,
        no_api = serde_json::to_string(NO_API)?,
    );
    let value = session.client.evaluate(&js).await?;
    session.touch()?;
    if value.get("ok").and_then(Value::as_bool) != Some(true) {
        return Err(AbError::Kernel(
            value
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or(NO_API)
                .to_string(),
        ));
    }
    Ok(json!({
        "ok": true,
        "space": ctx.space,
        "count": value.get("tools").and_then(Value::as_array).map_or(0, Vec::len),
        "tools": value.get("tools").cloned().unwrap_or_else(|| json!([])),
    }))
}

/// 调用页面上的一个 WebMCP 工具。
pub async fn invoke(
    ctx: &Ctx,
    name: &str,
    args: &Value,
    allow_cross_origin: bool,
) -> Result<Value> {
    let mut session = ctx.session().await?;
    let js = format!(
        r#"(async () => {{
            const mc = document.modelContext;
            if (!mc || !mc.getTools) return {{ok:false, error:{no_api}}};
            const name = {name};
            const tools = await mc.getTools();
            const tool = tools.find(t => t.name === name);
            if (!tool) return {{ok:false, error:"没有这个工具: " + name}};
            const crossOrigin = !!(tool.origin && tool.origin !== location.origin);
            if (crossOrigin) return {{ok:false, error:"cross-origin tool: " + tool.origin, crossOrigin:true, origin: tool.origin}};
            const result = await mc.executeTool(tool, {args});
            return {{ok:true, name: tool.name, origin: tool.origin || null, crossOrigin:false, result}};
        }})()"#,
        no_api = serde_json::to_string(NO_API)?,
        name = serde_json::to_string(name)?,
        args = serde_json::to_string(args)?,
    );
    let value = session.client.evaluate(&js).await?;
    session.touch()?;

    if value.get("ok").and_then(Value::as_bool) != Some(true) {
        let cross = value
            .get("crossOrigin")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if cross && allow_cross_origin {
            // 放行时重跑一次：不带 cross-origin 拦截的路径。
            let js = format!(
                r#"(async () => {{
                    const mc = document.modelContext;
                    const name = {name};
                    const tools = await mc.getTools();
                    const tool = tools.find(t => t.name === name);
                    if (!tool) return {{ok:false, error:"没有这个工具: " + name}};
                    const result = await mc.executeTool(tool, {args});
                    return {{ok:true, name: tool.name, origin: tool.origin || null, crossOrigin:true, result}};
                }})()"#,
                name = serde_json::to_string(name)?,
                args = serde_json::to_string(args)?,
            );
            let value = session.client.evaluate(&js).await?;
            if value.get("ok").and_then(Value::as_bool) != Some(true) {
                return Err(AbError::Other(
                    value
                        .get("error")
                        .and_then(Value::as_str)
                        .unwrap_or("WebMCP 调用失败")
                        .to_string(),
                ));
            }
            return Ok(json!({"ok": true, "space": ctx.space, "tool": value}));
        }
        let message = value
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("WebMCP 调用失败")
            .to_string();
        if cross {
            return Err(AbError::Policy(format!(
                "{message}（放行加 --allow-cross-origin）"
            )));
        }
        return Err(AbError::Other(message));
    }
    Ok(json!({"ok": true, "space": ctx.space, "tool": value}))
}

/// snapshot 用的一行公告（没有工具时返回 None）。用已持有的 session，避免二次加锁。
pub async fn hint_session(session: &mut crate::space::Session) -> Option<String> {
    let value = session.client.evaluate(PROBE_JS).await.ok()?;
    if value.as_bool() != Some(true) {
        return None;
    }
    let js = r#"(async () => (await document.modelContext.getTools()).map(t => t.name))()"#;
    let names = session.client.evaluate(js).await.ok()?;
    let names = names.as_array()?;
    if names.is_empty() {
        return None;
    }
    let list = names
        .iter()
        .filter_map(Value::as_str)
        .collect::<Vec<_>>()
        .join(", ");
    Some(format!("webmcp: {} tool(s): {list}", names.len()))
}

/// 便捷版：自己拿 session。
pub async fn hint(ctx: &Ctx) -> Option<String> {
    let mut session = ctx.session().await.ok()?;
    hint_session(&mut session).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_api_message_is_actionable() {
        assert!(NO_API.contains("--chrome-arg=--enable-features=WebMCP"));
    }

    #[test]
    fn hint_js_probe_shape() {
        assert!(PROBE_JS.contains("getTools"));
    }
}
