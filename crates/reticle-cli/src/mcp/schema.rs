//! MCP 工具表 / schema / 打印（0.11.0 精简 schema 瘦身，4 档位：minimal/slim/core/full）。

use super::*;

pub(crate) const SPACE_PROP: &str = r#""space":{"type":"string"}"#;

pub(crate) fn schema(body: &str) -> Value {
    let text = format!("{{{body}}}");
    serde_json::from_str(&text).expect("内置工具 schema 写错了")
}

/// 经典 20 工具定义（精简英文描述 + 零 `$schema` 重复开销）。
pub(crate) fn raw_tools() -> Vec<Value> {
    vec![
        json!({
            "name": "open",
            "description": "Open URL (bare host or file path supported; allowlist enforced)",
            "inputSchema": schema(&format!(
                r#""type":"object","properties":{{"url":{{"type":"string"}},"engine":{{"type":"string","enum":["chromium","obscura","auto"]}},"block_trackers":{{"type":"boolean","default":false}},{SPACE_PROP}}},"required":["url"],"additionalProperties":false"#
            )),
        }),
        json!({
            "name": "snapshot",
            "description": "Capture structured page snapshot with element refs",
            "inputSchema": schema(&format!(
                r#""type":"object","properties":{{"format":{{"type":"string","enum":["text","json"],"default":"text"}},"scope":{{"type":"string","enum":["page","viewport"],"default":"page"}},"diff":{{"type":"boolean","default":false}},"raw_clickable":{{"type":"boolean","default":false}},"root":{{"type":"string"}},"no_closed_shadow":{{"type":"boolean","default":false}},"interactive":{{"type":"boolean","default":false}},"depth":{{"type":"integer","minimum":1}},{SPACE_PROP}}},"additionalProperties":false"#
            )),
        }),
        json!({
            "name": "click",
            "description": "Click, dblclick, or hover element (ref/CSS/role=/href=/text=/xpath=); dangerous actions require approve",
            "inputSchema": schema(&format!(
                r#""type":"object","properties":{{"target":{{"type":"string"}},"action":{{"type":"string","enum":["click","dblclick","hover"],"default":"click"}},"diff":{{"type":"boolean","default":false}},"delta":{{"type":"boolean","default":false}},"approve":{{"type":["boolean","string"],"enum":[true,false,"gui"],"default":false}},{SPACE_PROP}}},"required":["target"],"additionalProperties":false"#
            )),
        }),
        json!({
            "name": "type",
            "description": "Type text into an input element (optional submit=true presses Enter; dangerous forms require approve)",
            "inputSchema": schema(&format!(
                r#""type":"object","properties":{{"target":{{"type":"string"}},"text":{{"type":"string"}},"submit":{{"type":"boolean","default":false}},"diff":{{"type":"boolean","default":false}},"delta":{{"type":"boolean","default":false}},"approve":{{"type":["boolean","string"],"enum":[true,false,"gui"],"default":false}},{SPACE_PROP}}},"required":["target","text"],"additionalProperties":false"#
            )),
        }),
        json!({
            "name": "press",
            "description": "Send keyboard key (Enter/Tab/Escape/Arrow*/F1-F12/char)",
            "inputSchema": schema(&format!(
                r#""type":"object","properties":{{"key":{{"type":"string"}},"diff":{{"type":"boolean","default":false}},"delta":{{"type":"boolean","default":false}},{SPACE_PROP}}},"required":["key"],"additionalProperties":false"#
            )),
        }),
        json!({
            "name": "scroll",
            "description": "Scroll page (up/down/top/bottom/pixels)",
            "inputSchema": schema(&format!(
                r#""type":"object","properties":{{"direction":{{"type":"string"}},"diff":{{"type":"boolean","default":false}},{SPACE_PROP}}},"required":["direction"],"additionalProperties":false"#
            )),
        }),
        json!({
            "name": "wait_for",
            "description": "Wait for selector, text, JS expression (fn), or URL substring",
            "inputSchema": schema(&format!(
                r#""type":"object","properties":{{"selector":{{"type":"string"}},"text":{{"type":"string"}},"fn":{{"type":"string"}},"url":{{"type":"string"}},"timeout_ms":{{"type":"integer","minimum":1,"default":10000}},{SPACE_PROP}}},"oneOf":[{{"required":["selector"]}},{{"required":["text"]}},{{"required":["fn"]}},{{"required":["url"]}}],"additionalProperties":false"#
            )),
        }),
        json!({
            "name": "screenshot",
            "description": "Capture PNG screenshot (optional element target or optical annotations)",
            "inputSchema": schema(&format!(
                r#""type":"object","properties":{{"out":{{"type":"string"}},"annotate":{{"type":"boolean","default":false}},"target":{{"type":"string"}},{SPACE_PROP}}},"additionalProperties":false"#
            )),
        }),
        json!({
            "name": "evaluate",
            "description": "Evaluate JS expression in page context",
            "inputSchema": schema(&format!(
                r#""type":"object","properties":{{"expression":{{"type":"string"}},{SPACE_PROP}}},"required":["expression"],"additionalProperties":false"#
            )),
        }),
        json!({
            "name": "tabs",
            "description": "List open tabs in current Space",
            "inputSchema": schema(&format!(
                r#""type":"object","properties":{{{SPACE_PROP}}},"additionalProperties":false"#
            )),
        }),
        json!({
            "name": "spaces",
            "description": "List all local Spaces (pid/port/tabs/alive)",
            "inputSchema": schema(r#""type":"object","properties":{},"additionalProperties":false"#),
        }),
        json!({
            "name": "cdp_raw",
            "description": "Send raw CDP command (page or browser session)",
            "inputSchema": schema(&format!(
                r#""type":"object","properties":{{"method":{{"type":"string"}},"params":{{"type":"object","default":{{}}}},"session":{{"type":"string","enum":["page","browser"],"default":"page"}},{SPACE_PROP}}},"required":["method"],"additionalProperties":false"#
            )),
        }),
        json!({
            "name": "hover",
            "description": "Move pointer to element center without clicking",
            "inputSchema": schema(&format!(
                r#""type":"object","properties":{{"target":{{"type":"string"}},"diff":{{"type":"boolean","default":false}},{SPACE_PROP}}},"required":["target"],"additionalProperties":false"#
            )),
        }),
        json!({
            "name": "dblclick",
            "description": "Double-click element; dangerous actions require approve",
            "inputSchema": schema(&format!(
                r#""type":"object","properties":{{"target":{{"type":"string"}},"diff":{{"type":"boolean","default":false}},"delta":{{"type":"boolean","default":false}},"approve":{{"type":["boolean","string"],"enum":[true,false,"gui"],"default":false}},{SPACE_PROP}}},"required":["target"],"additionalProperties":false"#
            )),
        }),
        json!({
            "name": "drag",
            "description": "Drag from source element to target element",
            "inputSchema": schema(&format!(
                r#""type":"object","properties":{{"from":{{"type":"string"}},"to":{{"type":"string"}},"diff":{{"type":"boolean","default":false}},{SPACE_PROP}}},"required":["from","to"],"additionalProperties":false"#
            )),
        }),
        json!({
            "name": "select",
            "description": "Select <select> option by value or visible label",
            "inputSchema": schema(&format!(
                r#""type":"object","properties":{{"target":{{"type":"string"}},"value":{{"type":["string","number"]}},"diff":{{"type":"boolean","default":false}},"delta":{{"type":"boolean","default":false}},{SPACE_PROP}}},"required":["target","value"],"additionalProperties":false"#
            )),
        }),
        json!({
            "name": "upload",
            "description": "Set files on <input type=file>",
            "inputSchema": schema(&format!(
                r#""type":"object","properties":{{"target":{{"type":"string"}},"files":{{"type":"array","items":{{"type":"string"}},"minItems":1}},"diff":{{"type":"boolean","default":false}},{SPACE_PROP}}},"required":["target","files"],"additionalProperties":false"#
            )),
        }),
        json!({
            "name": "dialog",
            "description": "Accept or dismiss open JS dialog",
            "inputSchema": schema(&format!(
                r#""type":"object","properties":{{"action":{{"type":"string","enum":["accept","dismiss"]}},{SPACE_PROP}}},"required":["action"],"additionalProperties":false"#
            )),
        }),
        json!({
            "name": "fetch",
            "description": "Send in-page fetch() with cookies (supports SSRF guard)",
            "inputSchema": schema(&format!(
                r#""type":"object","properties":{{"url":{{"type":"string"}},"method":{{"type":"string","enum":["GET","POST","PUT","PATCH","DELETE","HEAD"],"default":"GET"}},"body":{{"type":"string"}},"headers":{{}},"block_private_network":{{"type":"boolean","default":false}},{SPACE_PROP}}},"required":["url"],"additionalProperties":false"#
            )),
        }),
        json!({
            "name": "script",
            "description": "Run a sequence of browser ops in one call; stops on first error",
            "inputSchema": schema(&format!(
                r#""type":"object","properties":{{"ops":{{"type":"array","items":{{"type":"object"}}}},"approve":{{"type":"boolean","default":false}},{SPACE_PROP}}},"required":["ops"],"additionalProperties":false"#
            )),
        }),
    ]
}

// ---------------------------------------------------------------------------
// MCP 2026-07-28：版本协商、工具注解、resources
// ---------------------------------------------------------------------------

/// 最新支持的协议版本。
pub const PROTOCOL_LATEST: &str = "2026-07-28";
/// 支持的版本（新的在前）；老客户端按自己那份协商。
pub const SUPPORTED_VERSIONS: [&str; 3] = ["2026-07-28", "2025-11-25", "2024-11-05"];
/// 暴露给宿主的 skill resource（0.4.0 的旧 URI，继续可读）。
pub const SKILL_URI: &str = "reticle://skill/SKILL.md";
/// SEP-2640（Skills over MCP）要求的 manifest URI。
pub const SKILL_MANIFEST_URI: &str = "skill://reticle/SKILL.md";
/// Skills 扩展 id（`capabilities.extensions` 里的键）。
pub const SKILLS_EXTENSION_ID: &str = "io.modelcontextprotocol/skills";

pub(crate) const INSTRUCTIONS: &str = "reticle browser automation: open URL, snapshot for refs, click/type by ref, read for Markdown. Each Space is an isolated browser process and profile.";

/// skill 正文（编译期嵌入，跟着仓库走）。
pub(crate) const SKILL_TEXT: &str = include_str!("../../../../skills/reticle/SKILL.md");

/// 协商：客户端要求的版本在支持列表里就用它，否则给最新的。
pub fn negotiate(requested: &str) -> &'static str {
    SUPPORTED_VERSIONS
        .iter()
        .find(|v| **v == requested)
        .copied()
        .unwrap_or(PROTOCOL_LATEST)
}

/// `initialize` / `server/discover` 共用的能力声明。
pub fn capabilities() -> Value {
    json!({
        "tools": {"listChanged": false},
        "resources": {"subscribe": false, "listChanged": false},
        "prompts": {"listChanged": false},
        "extensions": {SKILLS_EXTENSION_ID: {}},
    })
}

/// 给单个工具补 2026-07-28 的 `annotations` 与精简 `outputSchema`。
pub(crate) fn annotate(mut tool: Value) -> Value {
    let name = tool
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let read_only = matches!(
        name.as_str(),
        "snapshot"
            | "tabs"
            | "spaces"
            | "wait_for"
            | "screenshot"
            | "read"
            | "observe_query"
            | "highlight"
    );
    let open_world = matches!(
        name.as_str(),
        "open" | "fetch" | "click" | "evaluate" | "cdp_raw" | "script" | "connect" | "run"
    );
    if let Some(obj) = tool.as_object_mut() {
        obj.insert(
            "annotations".to_string(),
            json!({
                "readOnlyHint": read_only,
                "destructiveHint": !read_only,
                "idempotentHint": read_only,
                "openWorldHint": open_world,
            }),
        );
        if !obj.contains_key("outputSchema") {
            obj.insert("outputSchema".to_string(), json!({"type": "object"}));
        }
    }
    tool
}

/// 按档位生成工具表（带 2026-07-28 注解）。
///
/// 档位：`minimal`=3 | `slim`(默认)=12 | `core`=20 | `full`=26；`--allow-attach` 再加 `connect`。
pub fn tools(opts: &McpOptions) -> Vec<Value> {
    let mut pool = raw_tools();
    pool.extend(extra_tools());
    let mut raw: Vec<Value> = match opts.tools {
        ToolsTier::Minimal => {
            let mut v = vec![run_tool_def()];
            for want in ["snapshot", "read"] {
                if let Some(t) = pool.iter().find(|x| x["name"] == want) {
                    v.push(t.clone());
                }
            }
            v
        }
        ToolsTier::Slim => SLIM_TOOL_NAMES
            .iter()
            .filter_map(|want| pool.iter().find(|x| x["name"] == *want).cloned())
            .collect(),
        ToolsTier::Core => raw_tools(),
        ToolsTier::Full => pool,
    };
    if opts.allow_attach {
        raw.push(attach_tool());
    }
    let mut out: Vec<Value> = raw.into_iter().map(annotate).map(with_observe).collect();
    if crate::mcp_mrtr::fixtures_enabled() {
        out.extend(crate::mcp_mrtr::fixture_tools());
    }
    out
}

/// 当前档位下注册的工具名（验收/`mcp --list` 用）。
pub fn tool_names(opts: &McpOptions) -> Vec<String> {
    tools(opts)
        .iter()
        .filter_map(|t| t.get("name").and_then(Value::as_str).map(str::to_string))
        .collect()
}

/// `prompts/list` 的返回（默认空；夹具开关打开时带一个 conformance 提示词）。
pub fn prompts() -> Vec<Value> {
    if crate::mcp_mrtr::fixtures_enabled() {
        return crate::mcp_mrtr::fixture_prompts();
    }
    Vec::new()
}

/// 对外暴露的 resources（agent skill：SEP-2640 的 `skill://` + 0.4.0 的旧 URI）。
pub fn resources() -> Vec<Value> {
    let front = skill_frontmatter();
    let name = front
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("reticle");
    let description = front
        .get("description")
        .and_then(Value::as_str)
        .unwrap_or_default();
    vec![
        json!({
            "uri": SKILL_MANIFEST_URI,
            "name": name,
            "title": "reticle agent skill",
            "description": description,
            "mimeType": "text/markdown",
            "size": SKILL_TEXT.len(),
            "annotations": {"audience": ["assistant"], "priority": 0.8},
        }),
        json!({
            "uri": SKILL_URI,
            "name": "reticle skill (legacy)",
            "title": "reticle agent skill",
            "description": "reticle CLI / MCP guide (matches skills/reticle/SKILL.md)",
            "mimeType": "text/markdown",
            "size": SKILL_TEXT.len(),
            "annotations": {"audience": ["assistant"], "priority": 0.8},
        }),
    ]
}

/// `resources/read` 的结果；不认识的 URI 返回 None。
pub fn read_resource(uri: &str) -> Option<Value> {
    if uri != SKILL_URI && uri != SKILL_MANIFEST_URI {
        return None;
    }
    Some(json!({
        "contents": [{
            "uri": uri,
            "mimeType": "text/markdown",
            "text": SKILL_TEXT,
        }],
        "resultType": "complete",
        "cacheScope": "public",
        "ttlMs": 60_000,
    }))
}

pub(crate) fn skill_frontmatter() -> Value {
    let mut map = serde_json::Map::new();
    let mut in_front = false;
    for line in SKILL_TEXT.lines() {
        let trimmed = line.trim();
        if trimmed == "---" {
            if in_front {
                break;
            }
            in_front = true;
            continue;
        }
        if !in_front {
            continue;
        }
        if let Some((key, value)) = trimmed.split_once(':') {
            let mut value = value.trim().to_string();
            let quoted = value.len() >= 2
                && ((value.starts_with('"') && value.ends_with('"'))
                    || (value.starts_with('\'') && value.ends_with('\'')));
            if quoted {
                value = value[1..value.len() - 1].to_string();
            }
            map.insert(key.trim().to_string(), Value::String(value));
        }
    }
    Value::Object(map)
}

pub(crate) fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for byte in digest {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

pub(crate) fn skill_entry() -> Value {
    json!({
        "uri": SKILL_MANIFEST_URI,
        "frontmatter": skill_frontmatter(),
        "resources": [{
            "uri": SKILL_MANIFEST_URI,
            "digest": format!("sha256:{}", sha256_hex(SKILL_TEXT.as_bytes())),
            "size": SKILL_TEXT.len(),
        }],
    })
}

pub fn skills_list_result() -> Value {
    json!({
        "skills": [skill_entry()],
        "resultType": "complete",
        "cacheScope": "public",
        "ttlMs": 60_000,
    })
}

pub fn skills_get_result(uri: &str) -> Option<Value> {
    if uri != SKILL_MANIFEST_URI {
        return None;
    }
    Some(json!({
        "skill": skill_entry(),
        "resultType": "complete",
        "cacheScope": "public",
        "ttlMs": 60_000,
    }))
}

pub fn discover_result() -> Value {
    json!({
        "supportedVersions": SUPPORTED_VERSIONS,
        "capabilities": capabilities(),
        "instructions": INSTRUCTIONS,
        "resultType": "complete",
        "cacheScope": "public",
        "ttlMs": 60_000,
    })
}

/// `mcp --list`：列出工具（JSON 或人类可读）。
pub fn print_tools(opts: &McpOptions, json_out: bool) {
    let tools = tools(opts);
    if json_out {
        let body =
            json!({"ok": true, "tier": opts.tools.as_str(), "count": tools.len(), "tools": tools});
        println!("{}", serde_json::to_string(&body).unwrap_or_default());
        return;
    }
    println!(
        "reticle MCP tools（{} 个；tools={} allow_attach={}）",
        tools.len(),
        opts.tools.as_str(),
        opts.allow_attach
    );
    for tool in &tools {
        let name = tool["name"].as_str().unwrap_or("?");
        let required = tool["inputSchema"]["required"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(", ")
            })
            .unwrap_or_default();
        println!(
            "  {:<14} {:<22} {}",
            name,
            if required.is_empty() {
                "-".to_string()
            } else {
                format!("required: {required}")
            },
            tool["description"].as_str().unwrap_or("")
        );
    }
    println!();
    println!("接入：在 MCP 客户端里把 command 指向 `reticle mcp`（stdio），或 `reticle mcp --http --port 8788 --token <t>`。");
    println!("档位：`--tools slim`（默认 12）/ `minimal`（3：run/snapshot/read）/ `core`（20）/ `full`（26）；`--allow-attach` 额外注册 connect。");
}
