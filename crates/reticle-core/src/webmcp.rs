//! WebMCP：读页面注册的工具，并可调用其中一个。
//!
//! 两代 API 都要认（Chrome 160 起 `getTools()` 返回 `Tool` 对象、主入口转向
//! `window.toolManager`；旧 API 是 `document.modelContext.executeTool`）：
//!
//! ```text
//! reticle --chrome-arg=--enable-features=WebMCP --space work open <url>
//! reticle --space work webmcp list
//! reticle --space work webmcp invoke add --args '{"a":1,"b":2}'
//! ```
//!
//! 边界：
//! - 只读 + 显式调用，不替页面注册工具；
//! - 工具带 `origin`（新 API 在 `source.origin`）且与当前页不同源时标 `crossOrigin`，
//!   默认拒绝调用（退出码 5），要放行必须 `--allow-cross-origin`；
//! - 工具名/参数命中危险词（付款/删除…）时按危险动作处理：没有 `--approve` 直接拒绝；
//! - 配置了 allowlist 时，工具来源 origin 也必须在白名单里；
//! - 内核没有这个 API 时给出明确提示，而不是空列表。

use serde_json::{json, Value};

use crate::action::Approval;
use crate::agent::Ctx;
use crate::error::{AbError, Result};

/// 页面是否提供 WebMCP（新旧两种入口任一存在即算）。
pub const PROBE_JS: &str = r#"(() => { const tm = window.toolManager || document.modelContext; return !!(tm && tm.getTools); })()"#;

const NO_API: &str = "WebMCP 不可用：启动内核时加 --chrome-arg=--enable-features=WebMCP";

/// 危险词（与 click 的闸门同一套词表口径）。
const DANGEROUS: &[&str] = &[
    "pay", "purchase", "checkout", "buy", "delete", "remove", "支付", "付款", "购买", "下单",
    "删除", "移除",
];

/// 任一危险词出现在工具名或参数里 → `Some(命中的词)`。
fn dangerous_word(name: &str, args: &Value) -> Option<&'static str> {
    let haystack = format!("{name} {}", args);
    let lower = haystack.to_ascii_lowercase();
    DANGEROUS
        .iter()
        .find(|w| lower.contains(&w.to_ascii_lowercase()))
        .copied()
}

/// 列出页面注册的工具。
pub async fn list(ctx: &Ctx) -> Result<Value> {
    let mut session = ctx.session().await?;
    let js = format!(
        r#"(async () => {{
            const tm = window.toolManager || document.modelContext;
            if (!tm || !tm.getTools) return {{ok:false, error:{no_api}}};
            const tools = await tm.getTools();
            return {{ok:true, tools: tools.map(t => {{
                const src = (t.source && t.source.origin != null) ? t.source.origin : null;
                const origin = (t.origin != null) ? t.origin : src;
                return {{
                    name: t.name,
                    title: t.title || null,
                    description: t.description || "",
                    inputSchema: t.inputSchema || null,
                    outputSchema: t.outputSchema || null,
                    origin: origin,
                    crossOrigin: !!(origin && origin !== location.origin),
                    api: (typeof t.execute === "function") ? "tool" : "modelcontext",
                }};
            }})}};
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
///
/// `approve`：危险词工具/参数需要 `--approve true` 才放行（与 click 的闸门口径一致）。
pub async fn invoke(
    ctx: &Ctx,
    name: &str,
    args: &Value,
    allow_cross_origin: bool,
    approve: Approval,
) -> Result<Value> {
    if let Some(word) = dangerous_word(name, args) {
        if approve != Approval::Auto {
            return Err(AbError::Policy(format!(
                "WebMCP 工具 `{name}` 命中危险词 `{word}`（付款/删除类操作）；确认要执行请加 --approve true"
            )));
        }
    }

    let mut session = ctx.session().await?;
    let js = format!(
        r#"(async () => {{
            const tm = window.toolManager || document.modelContext;
            if (!tm || !tm.getTools) return {{ok:false, error:{no_api}}};
            const name = {name};
            const tools = await tm.getTools();
            const tool = tools.find(t => t.name === name);
            if (!tool) return {{ok:false, error:"没有这个工具: " + name}};
            const src = (tool.source && tool.source.origin != null) ? tool.source.origin : null;
            const origin = (tool.origin != null) ? tool.origin : src;
            const crossOrigin = !!(origin && origin !== location.origin);
            if (crossOrigin && !{allow_cross}) {{
                return {{ok:false, error:"cross-origin tool: " + origin, crossOrigin:true, origin: origin}};
            }}
            const raw = (typeof tool.execute === "function")
                ? await tool.execute({args})
                : await tm.executeTool(tool, {args});
            let result = raw;
            if (typeof raw === "string") {{
                try {{ result = JSON.parse(raw); }} catch (e) {{ result = raw; }}
            }}
            if (result === undefined) result = null;
            return {{ok:true, name: tool.name, origin: origin || null, crossOrigin: crossOrigin, result: result}};
        }})()"#,
        no_api = serde_json::to_string(NO_API)?,
        name = serde_json::to_string(name)?,
        args = serde_json::to_string(args)?,
        allow_cross = if allow_cross_origin { "true" } else { "false" },
    );
    let value = session.client.evaluate(&js).await?;
    session.touch()?;

    if value.get("ok").and_then(Value::as_bool) != Some(true) {
        let cross = value
            .get("crossOrigin")
            .and_then(Value::as_bool)
            .unwrap_or(false);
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

    // allowlist：工具来源也必须在白名单里（没配 allowlist 时 `check_url` 直接放行）。
    if let Some(origin) = value.get("origin").and_then(Value::as_str) {
        if !origin.is_empty() {
            ctx.policy.check_url(origin)?;
        }
    }
    Ok(json!({"ok": true, "space": ctx.space, "tool": value}))
}

/// snapshot 用的一行公告（没有工具时返回 None）。用已持有的 session，避免二次加锁。
pub async fn hint_session(session: &mut crate::space::Session) -> Option<String> {
    let value = session.client.evaluate(PROBE_JS).await.ok()?;
    if value.as_bool() != Some(true) {
        return None;
    }
    let js = r#"(async () => { const tm = window.toolManager || document.modelContext; return (await tm.getTools()).map(t => t.name); })()"#;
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
    fn probe_js_knows_both_entrypoints() {
        assert!(PROBE_JS.contains("toolManager"));
        assert!(PROBE_JS.contains("modelContext"));
        assert!(PROBE_JS.contains("getTools"));
    }

    #[test]
    fn dangerous_word_matches_name_and_args() {
        assert_eq!(dangerous_word("pay_now", &json!({})), Some("pay"));
        assert_eq!(
            dangerous_word("add", &json!({"title": "删除订单"})),
            Some("删除")
        );
        assert_eq!(dangerous_word("add", &json!({"a": 1, "b": 2})), None);
    }
}
