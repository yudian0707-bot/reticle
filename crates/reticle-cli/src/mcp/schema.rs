//! MCP 工具表 / schema / 打印 / 校验（0.7.0 从 mcp.rs 拆出）。

use super::*;

pub(crate) const SPACE_PROP: &str =
    r#""space": {"type": "string", "description": "覆盖 server 默认的 Space"}"#;

pub(crate) fn schema(body: &str) -> Value {
    let text = format!(r#"{{"$schema": "https://json-schema.org/draft/2020-12/schema", {body}}}"#);
    serde_json::from_str(&text).expect("内置工具 schema 写错了")
}

/// 全部工具定义（`tools/list` 的返回体）。
pub(crate) fn raw_tools() -> Vec<Value> {
    vec![
        json!({
            "name": "open",
            "description": "打开 URL（支持裸域名；域名受 allowlist 限制）",
            "inputSchema": schema(&format!(
                r#""type": "object", "properties": {{"url": {{"type": "string", "description": "目标 URL / 域名 / 本地文件路径"}}, "engine": {{"type": "string", "enum": ["chromium", "obscura", "auto"], "description": "引擎选择（仅新建 Space 生效；默认 chromium）"}}, "block_trackers": {{"type": "boolean", "default": false, "description": "拦截广告/追踪/指纹域（Network.setBlockedURLs）"}}, {SPACE_PROP}}}, "required": ["url"], "additionalProperties": false"#
            )),
        }),
        json!({
            "name": "snapshot",
            "description": "采集页面结构快照（紧凑文本或带 ref 的 JSON）",
            "inputSchema": schema(&format!(
                r#""type": "object", "properties": {{"format": {{"type": "string", "enum": ["text", "json"], "default": "text"}}, "scope": {{"type": "string", "enum": ["page", "viewport"], "default": "page"}}, "diff": {{"type": "boolean", "default": false}}, "raw_clickable": {{"type": "boolean", "default": false, "description": "不折叠无名的 clickable 包装层（回到 0.4.0 字节金标）"}}, "root": {{"type": "string", "description": "只快照某个子树（ref 或 CSS 选择器）"}}, "no_closed_shadow": {{"type": "boolean", "default": false, "description": "跳过 closed shadow root 的整树扫描"}}, "interactive": {{"type": "boolean", "default": false, "description": "只保留可交互节点与标题上下文（极致 token 压缩）"}}, "depth": {{"type": "integer", "minimum": 1, "description": "限制遍历深度"}}, {SPACE_PROP}}}, "additionalProperties": false"#
            )),
        }),
        json!({
            "name": "click",
            "description": "点击元素（ref / CSS / role= / href= / text= / xpath=）。付款、删除、会提交表单的动作需要 approve=true",
            "inputSchema": schema(&format!(
                r#""type": "object", "properties": {{"target": {{"type": "string"}}, "diff": {{"type": "boolean", "default": false}}, "delta": {{"type": "boolean", "default": false, "description": "动作后返回增量快照 delta（url/added/removed，有界）"}}, "approve": {{"type": ["boolean", "string"], "enum": [true, false, "gui"], "description": "确认执行危险动作（true 或 \"gui\"）", "default": false}}, {SPACE_PROP}}}, "required": ["target"], "additionalProperties": false"#
            )),
        }),
        json!({
            "name": "type",
            "description": "往输入框输入文本",
            "inputSchema": schema(&format!(
                r#""type": "object", "properties": {{"target": {{"type": "string"}}, "text": {{"type": "string"}}, "diff": {{"type": "boolean", "default": false}}, "delta": {{"type": "boolean", "default": false, "description": "动作后返回增量快照 delta（url/added/removed，有界）"}}, {SPACE_PROP}}}, "required": ["target", "text"], "additionalProperties": false"#
            )),
        }),
        json!({
            "name": "press",
            "description": "发送按键（Enter/Tab/Escape/Arrow*/F1-F12/单字符）",
            "inputSchema": schema(&format!(
                r#""type": "object", "properties": {{"key": {{"type": "string"}}, "diff": {{"type": "boolean", "default": false}}, "delta": {{"type": "boolean", "default": false, "description": "动作后返回增量快照 delta（url/added/removed，有界）"}}, {SPACE_PROP}}}, "required": ["key"], "additionalProperties": false"#
            )),
        }),
        json!({
            "name": "scroll",
            "description": "滚动页面（up/down/top/bottom/像素数）",
            "inputSchema": schema(&format!(
                r#""type": "object", "properties": {{"direction": {{"type": "string"}}, "diff": {{"type": "boolean", "default": false}}, {SPACE_PROP}}}, "required": ["direction"], "additionalProperties": false"#
            )),
        }),
        json!({
            "name": "wait_for",
            "description": "等条件成立（selector / text / fn / url 四选一）；超时报元素未找到",
            "inputSchema": schema(&format!(
                r#""type": "object", "properties": {{"selector": {{"type": "string"}}, "text": {{"type": "string"}}, "fn": {{"type": "string", "description": "JS 表达式：轮询它，为真即返回（waitForFunction）"}}, "url": {{"type": "string", "description": "等 location.href 包含这个串（waitForURL）"}}, "timeout_ms": {{"type": "integer", "minimum": 1, "default": 10000}}, {SPACE_PROP}}}, "oneOf": [{{"required": ["selector"]}}, {{"required": ["text"]}}, {{"required": ["fn"]}}, {{"required": ["url"]}}], "additionalProperties": false"#
            )),
        }),
        json!({
            "name": "screenshot",
            "description": "截图并返回 PNG（路径 + 图片内容）",
            "inputSchema": schema(&format!(
                r#""type": "object", "properties": {{"out": {{"type": "string", "description": "输出路径；省略则落到数据目录"}}, "annotate": {{"type": "boolean", "default": false, "description": "在 PNG 上画光学编号标注（Rust 端绘制）"}}, "target": {{"type": "string", "description": "只截某个元素（ref / CSS / text= / role= / xpath=）"}}, {SPACE_PROP}}}, "additionalProperties": false"#
            )),
        }),
        json!({
            "name": "evaluate",
            "description": "在页面里执行 JS 表达式并返回结果",
            "inputSchema": schema(&format!(
                r#""type": "object", "properties": {{"expression": {{"type": "string"}}, {SPACE_PROP}}}, "required": ["expression"], "additionalProperties": false"#
            )),
        }),
        json!({
            "name": "tabs",
            "description": "列出当前 Space 的标签页",
            "inputSchema": schema(&format!(
                r#""type": "object", "properties": {{{SPACE_PROP}}}, "additionalProperties": false"#
            )),
        }),
        json!({
            "name": "spaces",
            "description": "列出本机所有 Space（pid/端口/标签数/存活）",
            "inputSchema": schema(r#""type": "object", "properties": {}, "additionalProperties": false"#),
        }),
        json!({
            "name": "cdp_raw",
            "description": "直接转发一条 CDP 命令（session=page 走页面会话，browser 走浏览器级）",
            "inputSchema": schema(&format!(
                r#""type": "object", "properties": {{"method": {{"type": "string"}}, "params": {{"type": "object", "default": {{}}}}, "session": {{"type": "string", "enum": ["page", "browser"], "default": "page"}}, {SPACE_PROP}}}, "required": ["method"], "additionalProperties": false"#
            )),
        }),
        json!({
            "name": "hover",
            "description": "把鼠标移到元素中心（不点击）",
            "inputSchema": schema(&format!(
                r#""type": "object", "properties": {{"target": {{"type": "string", "description": "ref / CSS / role= / href= / text= / xpath="}}, "diff": {{"type": "boolean", "default": false}}, {SPACE_PROP}}}, "required": ["target"], "additionalProperties": false"#
            )),
        }),
        json!({
            "name": "dblclick",
            "description": "双击元素；危险动作需要 approve=true",
            "inputSchema": schema(&format!(
                r#""type": "object", "properties": {{"target": {{"type": "string"}}, "diff": {{"type": "boolean", "default": false}}, "delta": {{"type": "boolean", "default": false, "description": "动作后返回增量快照 delta（url/added/removed，有界）"}}, "approve": {{"type": ["boolean", "string"], "enum": [true, false, "gui"], "description": "确认执行危险动作（true 或 \"gui\"）", "default": false}}, {SPACE_PROP}}}, "required": ["target"], "additionalProperties": false"#
            )),
        }),
        json!({
            "name": "drag",
            "description": "拖拽：把鼠标从 from 元素按下、拖到 to 元素后松开（dragAndDrop）",
            "inputSchema": schema(&format!(
                r#""type": "object", "properties": {{"from": {{"type": "string"}}, "to": {{"type": "string"}}, "diff": {{"type": "boolean", "default": false}}, {SPACE_PROP}}}, "required": ["from", "to"], "additionalProperties": false"#
            )),
        }),
        json!({
            "name": "select",
            "description": "对 <select> 选中一个 option（按 value 或可见文本匹配，触发 input/change）",
            "inputSchema": schema(&format!(
                r#""type": "object", "properties": {{"target": {{"type": "string"}}, "value": {{"type": ["string", "number"], "description": "option 的 value 或可见文本"}}, "diff": {{"type": "boolean", "default": false}}, "delta": {{"type": "boolean", "default": false, "description": "动作后返回增量快照 delta（url/added/removed，有界）"}}, {SPACE_PROP}}}, "required": ["target", "value"], "additionalProperties": false"#
            )),
        }),
        json!({
            "name": "upload",
            "description": "给 <input type=file> 设文件（setInputFiles，CDP DOM.setFileInputFiles）",
            "inputSchema": schema(&format!(
                r#""type": "object", "properties": {{"target": {{"type": "string"}}, "files": {{"type": "array", "items": {{"type": "string"}}, "minItems": 1, "description": "文件路径；目标没 multiple 时只能给一个"}}, "diff": {{"type": "boolean", "default": false}}, {SPACE_PROP}}}, "required": ["target", "files"], "additionalProperties": false"#
            )),
        }),
        json!({
            "name": "dialog",
            "description": "处理 JS 对话框（alert/confirm/prompt）：accept 或 dismiss；没有对话框开着时报错",
            "inputSchema": schema(&format!(
                r#""type": "object", "properties": {{"action": {{"type": "string", "enum": ["accept", "dismiss"]}}, {SPACE_PROP}}}, "required": ["action"], "additionalProperties": false"#
            )),
        }),
        json!({
            "name": "fetch",
            "description": "在页面上下文里用 fetch() 发请求（带 cookie），返回 status + 文本/JSON",
            "inputSchema": schema(&format!(
                r#""type": "object", "properties": {{"url": {{"type": "string"}}, "method": {{"type": "string", "enum": ["GET", "POST", "PUT", "PATCH", "DELETE", "HEAD"], "default": "GET"}}, "body": {{"type": "string"}}, "headers": {{"description": "\"Key: Value\" 字符串数组，或 {{Key: Value}} 对象"}}, "block_private_network": {{"type": "boolean", "default": false, "description": "SSRF 防护：拒绝内网/保留地址与本地协议，逐跳复核重定向"}}, {SPACE_PROP}}}, "required": ["url"], "additionalProperties": false"#
            )),
        }),
        json!({
            "name": "script",
            "description": "批量执行：按顺序在同一个 Space 上跑一串 op（与 CLI `script` 同形），返回每条的结果数组；遇到失败即停",
            "inputSchema": schema(&format!(
                r#""type": "object", "properties": {{"ops": {{"type": "array", "items": {{"type": "object"}}, "description": "op 对象数组，如 {{\"op\":\"open\",\"url\":\"https://…\"}}"}}, "approve": {{"type": "boolean", "description": "对里面所有 op 放行危险动作", "default": false}}, {SPACE_PROP}}}, "required": ["ops"], "additionalProperties": false"#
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
/// SEP-2640（Skills over MCP）要求的 manifest URI：`skill://<skill-path>/SKILL.md`。
/// 最后一段（`reticle`）必须等于 SKILL.md frontmatter 里的 `name`。
pub const SKILL_MANIFEST_URI: &str = "skill://reticle/SKILL.md";
/// Skills 扩展 id（`capabilities.extensions` 里的键）。
pub const SKILLS_EXTENSION_ID: &str = "io.modelcontextprotocol/skills";

pub(crate) const INSTRUCTIONS: &str = "reticle 是给 AI agent 用的浏览器外壳：open 打开页面，snapshot 拿带 ref 的紧凑结构，click/type 等动作按 ref 执行；每个 Space 是独立的内核进程与 profile。";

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
        // SEP-2640：声明 skills 扩展（值必须是 settings 对象；声明了就必须实现
        // skills/list + skills/get，且必须同时声明 resources）。
        "extensions": {SKILLS_EXTENSION_ID: {}},
    })
}

/// 给单个工具补 2026-07-28 的 `annotations` 与 `outputSchema`。
///
/// 只读口径：不动页面状态（snapshot / title / url / tabs / spaces / wait_for / screenshot）。
/// `openWorldHint`：会接触外部网络。`destructiveHint`：可能改页面或产生副作用。
pub(crate) fn annotate(mut tool: Value) -> Value {
    let name = tool
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let read_only = matches!(
        name.as_str(),
        "snapshot" | "title" | "url" | "tabs" | "spaces" | "wait_for" | "screenshot" | "read"
    );
    let open_world = matches!(
        name.as_str(),
        "open" | "fetch" | "click" | "evaluate" | "cdp_raw" | "script" | "connect"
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
            obj.insert(
                "outputSchema".to_string(),
                json!({"type": "object", "additionalProperties": true}),
            );
        }
    }
    tool
}

/// 全部工具定义（带 2026-07-28 注解）。
///
/// 档位：`core` = 经典 20；`full`（默认）= 25（+ tab/observe_query/webmcp/highlight/read）；
/// `--allow-attach` 再加 `connect`（26）。夹具开关再追加 conformance 工具。
pub fn tools(opts: &McpOptions) -> Vec<Value> {
    let mut raw = raw_tools();
    if opts.tools == ToolsTier::Full {
        raw.extend(extra_tools());
    }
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
        // 0.4.0 的旧 URI：继续可读（老宿主缓存过它），也不再新增依赖。
        json!({
            "uri": SKILL_URI,
            "name": "reticle skill (legacy)",
            "title": "reticle agent skill",
            "description": "怎么用 reticle 的 CLI / MCP 工具（与仓库 skills/reticle/SKILL.md 一致）",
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

/// 解析 SKILL.md 的 YAML frontmatter（我们只有一个 skill、字段都是标量）。
///
/// 手解析是为了不引入 serde_yaml；解析结果必须与 YAML 逐字一致（conformance 会
/// 把 `skills/list` 的 frontmatter 与 `resources/read` 拿到的 SKILL.md 解析结果深比较）。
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

/// sha256 的 64 位小写十六进制（SEP-2640 的 digest 格式）。
pub(crate) fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for byte in digest {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

/// 单个 skill 的 manifest：`uri` + `frontmatter` + `resources`（每文件恰好一次）。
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

/// `skills/list`（SEP-2640）：分页 + 可缓存结果。
pub fn skills_list_result() -> Value {
    json!({
        "skills": [skill_entry()],
        "resultType": "complete",
        "cacheScope": "public",
        "ttlMs": 60_000,
    })
}

/// `skills/get`（SEP-2640）：只认 SKILL.md 的 manifest URI，其它返回 None（调用方回 -32602）。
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

/// `server/discover` 的 result（2026-07-28 新增）。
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
        let body = json!({"ok": true, "count": tools.len(), "tools": tools});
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
            "  {:<12} {:<24} {}",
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
    println!("档位：`--tools core` 回到 20 工具；`--allow-attach` 额外注册 connect（接管已在运行的浏览器）。");
}

/// `mcp --validate`：用 jsonschema 校验每个工具的 inputSchema，并核对名字清单。
pub fn validate_tools() -> Result<u8> {
    let mut failures = 0usize;
    // 三档：core 20 / full 24 / full + --allow-attach 25。
    let tiers = [
        (ToolsTier::Core, false, TOOL_NAMES.len()),
        (
            ToolsTier::Full,
            false,
            TOOL_NAMES.len() + FULL_TOOL_NAMES.len(),
        ),
        (
            ToolsTier::Full,
            true,
            TOOL_NAMES.len() + FULL_TOOL_NAMES.len() + 1,
        ),
    ];
    for (tier, attach, want) in tiers {
        let opts = McpOptions {
            tools: tier,
            allow_attach: attach,
        };
        let names = tool_names(&opts);
        if names.len() != want {
            eprintln!(
                "[FAIL] tools={} allow_attach={attach}: 工具数量 {} != {want}",
                tier.as_str(),
                names.len()
            );
            failures += 1;
        } else {
            println!(
                "[PASS] tools={} allow_attach={attach}: {want} 个工具",
                tier.as_str()
            );
        }
    }
    let tools = tools(&McpOptions {
        tools: ToolsTier::Full,
        allow_attach: true,
    });
    for expected in TOOL_NAMES {
        if !tools.iter().any(|t| t["name"] == expected) {
            eprintln!("缺少工具: {expected}");
            failures += 1;
        }
    }
    for tool in &tools {
        let name = tool["name"].as_str().unwrap_or("?");
        let schema = &tool["inputSchema"];
        match jsonschema::validator_for(schema) {
            Ok(_) => println!("[PASS] {name}: schema 合法（draft 2020-12）"),
            Err(e) => {
                failures += 1;
                println!("[FAIL] {name}: {e}");
            }
        }
    }
    if failures == 0 {
        println!(
            "结果: {}/{} 工具 schema 通过 jsonschema 校验",
            tools.len(),
            tools.len()
        );
        Ok(0)
    } else {
        println!("结果: {failures} 处失败");
        Ok(1)
    }
}
