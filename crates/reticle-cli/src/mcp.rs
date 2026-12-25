//! MCP server（stdio，JSON-RPC 2.0）：把 agent 操作暴露给 MCP 客户端。
//!
//! 协议要点（MCP 2024-11-05 / 2025-03 的 stdio 传输）：
//! * stdin/stdout 一行一条 JSON；**stdout 只能有协议消息**，日志全部走 stderr；
//! * `initialize` → `tools/list` → `tools/call`；通知（`notifications/*`）不回包；
//! * 工具错误不返回 JSON-RPC error，而是 `result.isError = true` + 文本内容，
//!   这样客户端能把「被安全闸门拒绝」当成模型可读的观察；
//! * 每个工具都接受可选 `space` 覆盖 server 的默认 Space。
//!
//! 工具实现全部调用 [`reticle_core::agent`]，与 CLI 走同一底座；S9 起的新动作
//! （hover/dblclick/drag/select/upload/dialog/fetch/script）走
//! [`reticle_core::agent::exec_op`]，与 CLI 的 `--json` 逐字段相同。

use std::sync::Arc;

use axum::extract::State as AxumState;
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::Router;
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

use reticle_core::action::Approval;
use reticle_core::agent::cmd::Op as CmdOp;
use reticle_core::agent::{self, Policy};
use reticle_core::error::{AbError, Result};
use reticle_core::kernel::LaunchOptions;
use reticle_core::snapshot::Scope;

/// 全部工具的名字（验收按这个集合比对）。
pub const TOOL_NAMES: [&str; 20] = [
    "open",
    "snapshot",
    "click",
    "type",
    "press",
    "scroll",
    "wait_for",
    "screenshot",
    "evaluate",
    "tabs",
    "spaces",
    "cdp_raw",
    "hover",
    "dblclick",
    "drag",
    "select",
    "upload",
    "dialog",
    "fetch",
    "script",
];

const SPACE_PROP: &str =
    r#""space": {"type": "string", "description": "覆盖 server 默认的 Space"}"#;

fn schema(body: &str) -> Value {
    let text = format!(r#"{{"$schema": "https://json-schema.org/draft/2020-12/schema", {body}}}"#);
    serde_json::from_str(&text).expect("内置工具 schema 写错了")
}

/// 全部工具定义（`tools/list` 的返回体）。
fn raw_tools() -> Vec<Value> {
    vec![
        json!({
            "name": "open",
            "description": "打开 URL（支持裸域名；域名受 allowlist 限制）",
            "inputSchema": schema(&format!(
                r#""type": "object", "properties": {{"url": {{"type": "string", "description": "目标 URL / 域名 / 本地文件路径"}}, {SPACE_PROP}}}, "required": ["url"], "additionalProperties": false"#
            )),
        }),
        json!({
            "name": "snapshot",
            "description": "采集页面结构快照（紧凑文本或带 ref 的 JSON）",
            "inputSchema": schema(&format!(
                r#""type": "object", "properties": {{"format": {{"type": "string", "enum": ["text", "json"], "default": "text"}}, "scope": {{"type": "string", "enum": ["page", "viewport"], "default": "page"}}, "diff": {{"type": "boolean", "default": false}}, {SPACE_PROP}}}, "additionalProperties": false"#
            )),
        }),
        json!({
            "name": "click",
            "description": "点击元素（ref / CSS / role= / href= / text= / xpath=）。付款、删除、会提交表单的动作需要 approve=true",
            "inputSchema": schema(&format!(
                r#""type": "object", "properties": {{"target": {{"type": "string"}}, "diff": {{"type": "boolean", "default": false}}, "approve": {{"type": "boolean", "description": "确认执行危险动作", "default": false}}, {SPACE_PROP}}}, "required": ["target"], "additionalProperties": false"#
            )),
        }),
        json!({
            "name": "type",
            "description": "往输入框输入文本",
            "inputSchema": schema(&format!(
                r#""type": "object", "properties": {{"target": {{"type": "string"}}, "text": {{"type": "string"}}, "diff": {{"type": "boolean", "default": false}}, {SPACE_PROP}}}, "required": ["target", "text"], "additionalProperties": false"#
            )),
        }),
        json!({
            "name": "press",
            "description": "发送按键（Enter/Tab/Escape/Arrow*/F1-F12/单字符）",
            "inputSchema": schema(&format!(
                r#""type": "object", "properties": {{"key": {{"type": "string"}}, "diff": {{"type": "boolean", "default": false}}, {SPACE_PROP}}}, "required": ["key"], "additionalProperties": false"#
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
                r#""type": "object", "properties": {{"out": {{"type": "string", "description": "输出路径；省略则落到数据目录"}}, {SPACE_PROP}}}, "additionalProperties": false"#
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
                r#""type": "object", "properties": {{"target": {{"type": "string"}}, "diff": {{"type": "boolean", "default": false}}, "approve": {{"type": "boolean", "description": "确认执行危险动作", "default": false}}, {SPACE_PROP}}}, "required": ["target"], "additionalProperties": false"#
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
                r#""type": "object", "properties": {{"target": {{"type": "string"}}, "value": {{"type": ["string", "number"], "description": "option 的 value 或可见文本"}}, "diff": {{"type": "boolean", "default": false}}, {SPACE_PROP}}}, "required": ["target", "value"], "additionalProperties": false"#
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
                r#""type": "object", "properties": {{"url": {{"type": "string"}}, "method": {{"type": "string", "enum": ["GET", "POST", "PUT", "PATCH", "DELETE", "HEAD"], "default": "GET"}}, "body": {{"type": "string"}}, "headers": {{"description": "\"Key: Value\" 字符串数组，或 {{Key: Value}} 对象"}}, {SPACE_PROP}}}, "required": ["url"], "additionalProperties": false"#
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

const INSTRUCTIONS: &str = "reticle 是给 AI agent 用的浏览器外壳：open 打开页面，snapshot 拿带 ref 的紧凑结构，click/type 等动作按 ref 执行；每个 Space 是独立的内核进程与 profile。";

/// skill 正文（编译期嵌入，跟着仓库走）。
const SKILL_TEXT: &str = include_str!("../../../skills/reticle/SKILL.md");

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
fn annotate(mut tool: Value) -> Value {
    let name = tool
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let read_only = matches!(
        name.as_str(),
        "snapshot" | "title" | "url" | "tabs" | "spaces" | "wait_for" | "screenshot"
    );
    let open_world = matches!(
        name.as_str(),
        "open" | "fetch" | "click" | "evaluate" | "cdp_raw" | "script"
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
        obj.insert(
            "outputSchema".to_string(),
            json!({"type": "object", "additionalProperties": true}),
        );
    }
    tool
}

/// 全部工具定义（带 2026-07-28 注解）。
pub fn tools() -> Vec<Value> {
    let mut out: Vec<Value> = raw_tools().into_iter().map(annotate).collect();
    // conformance 夹具默认不注册（生产工具表仍是 20 个）。
    if crate::mcp_mrtr::fixtures_enabled() {
        out.extend(crate::mcp_mrtr::fixture_tools());
    }
    out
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
fn skill_frontmatter() -> Value {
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
fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for byte in digest {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

/// 单个 skill 的 manifest：`uri` + `frontmatter` + `resources`（每文件恰好一次）。
fn skill_entry() -> Value {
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
pub fn print_tools(json_out: bool) {
    let tools = tools();
    if json_out {
        let body = json!({"ok": true, "count": tools.len(), "tools": tools});
        println!("{}", serde_json::to_string(&body).unwrap_or_default());
        return;
    }
    println!("reticle MCP tools（{} 个）", tools.len());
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
}

/// `mcp --validate`：用 jsonschema 校验每个工具的 inputSchema，并核对名字清单。
pub fn validate_tools() -> Result<u8> {
    let tools = tools();
    let mut failures = 0usize;
    if tools.len() != TOOL_NAMES.len() {
        eprintln!("工具数量 {} != {}", tools.len(), TOOL_NAMES.len());
        failures += 1;
    }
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
            TOOL_NAMES.len()
        );
        Ok(0)
    } else {
        println!("结果: {failures} 处失败");
        Ok(1)
    }
}

/// 启动 stdio MCP server，直到 stdin 关闭。
pub async fn serve(space: String, launch: LaunchOptions, policy: Policy) -> Result<u8> {
    let mut reader = BufReader::new(tokio::io::stdin());
    let mut stdout = tokio::io::stdout();
    let mut line = String::new();
    tracing::info!(space = %space, "MCP server 就绪（stdio）");

    loop {
        line.clear();
        let read = reader.read_line(&mut line).await?;
        if read == 0 {
            tracing::info!("MCP stdin 关闭，退出");
            return Ok(0);
        }
        let text = line.trim();
        if text.is_empty() {
            continue;
        }
        let request: Value = match serde_json::from_str(text) {
            Ok(v) => v,
            Err(e) => {
                let resp = rpc_error(Value::Null, -32700, format!("JSON 解析失败: {e}"));
                write_line(&mut stdout, &resp).await?;
                continue;
            }
        };
        let id = request.get("id").cloned();
        let method = request.get("method").and_then(Value::as_str).unwrap_or("");
        // 通知没有 id，不需要回包。
        let Some(id) = id else {
            continue;
        };
        let response = match method {
            "initialize" => {
                let requested = request
                    .pointer("/params/protocolVersion")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                rpc_ok(
                    id,
                    json!({
                        "protocolVersion": negotiate(requested),
                        "capabilities": capabilities(),
                        "serverInfo": {"name": "reticle", "version": reticle_core::VERSION},
                        "instructions": INSTRUCTIONS,
                        "resultType": "complete",
                    }),
                )
            }
            "server/discover" => rpc_ok(id, discover_result()),
            "ping" => rpc_ok(id, json!({"resultType": "complete"})),
            "tools/list" => rpc_ok(
                id,
                json!({
                    "tools": tools(),
                    "resultType": "complete",
                    "cacheScope": "public",
                    "ttlMs": 60_000,
                }),
            ),
            "resources/list" => rpc_ok(
                id,
                json!({
                    "resources": resources(),
                    "resultType": "complete",
                    "cacheScope": "public",
                    "ttlMs": 60_000,
                }),
            ),
            "resources/read" => {
                let uri = request
                    .pointer("/params/uri")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                match read_resource(uri) {
                    Some(result) => rpc_ok(id, result),
                    None => rpc_error(id, -32002, format!("未知 resource: {uri}")),
                }
            }
            "prompts/list" => rpc_ok(
                id,
                json!({
                    "prompts": prompts(),
                    "resultType": "complete",
                    "cacheScope": "public",
                    "ttlMs": 60_000,
                }),
            ),
            "prompts/get" => {
                let params = request.get("params").cloned().unwrap_or(Value::Null);
                match crate::mcp_mrtr::fixture_prompt_get(&params, &id) {
                    Some(response) => response,
                    None => rpc_error(
                        id,
                        -32602,
                        format!(
                            "未知 prompt: {}",
                            params
                                .get("name")
                                .and_then(Value::as_str)
                                .unwrap_or_default()
                        ),
                    ),
                }
            }
            "skills/list" => rpc_ok(id, skills_list_result()),
            "skills/get" => {
                let uri = request
                    .pointer("/params/uri")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                match skills_get_result(uri) {
                    Some(result) => rpc_ok(id, result),
                    None => rpc_error(id, -32602, format!("未知 skill: {uri}")),
                }
            }
            "resources/templates/list" => rpc_ok(
                id,
                json!({
                    "resourceTemplates": [],
                    "resultType": "complete",
                    "cacheScope": "public",
                    "ttlMs": 60_000,
                }),
            ),
            "tools/call" => call_tool(&space, &launch, &policy, request.get("params"), id).await,
            other => rpc_error(id, -32601, format!("未知方法: {other}")),
        };
        write_line(&mut stdout, &response).await?;
    }
}

async fn write_line<W: AsyncWriteExt + Unpin>(out: &mut W, value: &Value) -> Result<()> {
    let text = serde_json::to_string(value)?;
    out.write_all(text.as_bytes()).await?;
    out.write_all(b"\n").await?;
    out.flush().await?;
    Ok(())
}

pub(crate) fn rpc_ok(id: Value, result: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "result": with_server_meta(result)})
}

/// 每个 result 都带 `_meta["io.modelcontextprotocol/serverInfo"]`（规范 SHOULD）。
fn with_server_meta(mut result: Value) -> Value {
    if let Some(obj) = result.as_object_mut() {
        let meta = obj
            .entry("_meta")
            .or_insert_with(|| Value::Object(Default::default()));
        if let Some(meta) = meta.as_object_mut() {
            meta.insert(
                "io.modelcontextprotocol/serverInfo".to_string(),
                json!({"name": "reticle", "version": reticle_core::VERSION}),
            );
        }
    }
    result
}

pub(crate) fn rpc_error(id: Value, code: i64, message: String) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}

pub(crate) fn tool_error(err: &AbError) -> Value {
    let body = json!({
        "ok": false,
        "error": err.to_string(),
        "kind": err.kind(),
        "exit_code": err.exit_code(),
    });
    json!({
        "content": [{"type": "text", "text": serde_json::to_string(&body).unwrap_or_default()}],
        "isError": true,
        "resultType": "complete",
        "structuredContent": body,
    })
}

fn arg_str<'a>(args: &'a Value, key: &str) -> Option<&'a str> {
    args.get(key).and_then(Value::as_str)
}

fn arg_bool(args: &Value, key: &str) -> bool {
    args.get(key).and_then(Value::as_bool).unwrap_or(false)
}

/// 字符串/数字/布尔都当字符串收：option 的 value 常见 `"1"` 写成数字 `1`。
fn arg_str_loose(args: &Value, key: &str) -> Option<String> {
    match args.get(key) {
        Some(Value::String(s)) => Some(s.clone()),
        Some(Value::Number(n)) => Some(n.to_string()),
        Some(Value::Bool(b)) => Some(b.to_string()),
        _ => None,
    }
}

/// 字符串数组参数：接受单个字符串、字符串数组，或 `{键: 值}` 对象（转成 `"键: 值"`）。
///
/// 对象这一支是给 `fetch` 的 `headers` 用的 —— 模型更愿意写 `{"X-A": "1"}`。
fn arg_str_list(args: &Value, key: &str) -> Vec<String> {
    match args.get(key) {
        Some(Value::String(s)) => vec![s.clone()],
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_string)
            .collect(),
        Some(Value::Object(map)) => map
            .iter()
            .map(|(k, v)| {
                format!(
                    "{k}: {}",
                    match v {
                        Value::String(s) => s.clone(),
                        other => other.to_string(),
                    }
                )
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// `approve` 参数：`true` → 直接放行，`"gui"` → 交 GUI 审批，其余 → 拒绝。
fn approval_of(args: &Value) -> Approval {
    match args.get("approve") {
        Some(Value::Bool(true)) => Approval::Auto,
        Some(Value::String(s)) if s.eq_ignore_ascii_case("gui") => Approval::Gui,
        _ => Approval::Deny,
    }
}

/// click / dblclick 的审批闸门（MRTR）结果。
enum Gated {
    /// 这一轮不执行动作：直接把这条完整的 JSON-RPC 响应发出去
    /// （第一轮 `input_required`，或审批被拒的 blocked 结果）。
    Respond(Value),
    /// 放行：调用方用 `Approval::Auto` 真正执行。
    Execute,
}

/// 危险动作的 MRTR 闸门。
///
/// - 不危险：直接放行（不用审批）；
/// - 第一轮（没有 `inputResponses`）：客户端声明了 elicitation 就回 `input_required`
///   + HMAC `requestState`；没声明就按「未批准」回 blocked（退出码 5，不发它不支持的请求）；
/// - 第二轮：必须原样回显 `requestState`，验签 + 有效期 + 动作一致；`approve:true` 才放行。
async fn gate_action(
    id: &Value,
    params: &Value,
    tool: &str,
    target: &str,
    ctx: &agent::Ctx,
) -> Result<Gated> {
    let (danger, reason) = agent::click_danger(ctx, target).await?;
    if !danger {
        return Ok(Gated::Execute);
    }
    if let Some(responses) = params.get("inputResponses") {
        let Some(state) = params.get("requestState").and_then(Value::as_str) else {
            return Ok(Gated::Respond(rpc_error(
                id.clone(),
                -32602,
                "缺少 requestState（审批状态必须原样回显）".to_string(),
            )));
        };
        if let Err(e) = crate::mcp_mrtr::verify_click_state(state, tool, target) {
            return Ok(Gated::Respond(rpc_error(
                id.clone(),
                -32602,
                format!("requestState 校验失败: {e}"),
            )));
        }
        if crate::mcp_mrtr::approval_accepted(responses, "approval") {
            return Ok(Gated::Execute);
        }
        let denied =
            crate::mcp_mrtr::approval_denied(&format!("{tool} {target} 未获批准（{reason}）"));
        return Ok(Gated::Respond(rpc_ok(id.clone(), denied)));
    }
    let caps = crate::mcp_mrtr::client_capabilities(params);
    if !crate::mcp_mrtr::has_capability(&caps, "elicitation") {
        // 客户端不会 elicitation：不发它不支持的请求，退回「未批准」语义。
        let denied =
            crate::mcp_mrtr::approval_denied(&format!("{tool} {target} 需要批准（{reason}）"));
        return Ok(Gated::Respond(rpc_ok(id.clone(), denied)));
    }
    let state = match crate::mcp_mrtr::new_click_state(tool, target) {
        Ok(state) => state,
        Err(e) => {
            return Ok(Gated::Respond(rpc_error(
                id.clone(),
                -32603,
                format!("生成 requestState 失败: {e}"),
            )))
        }
    };
    let message = format!("reticle: {tool} {target} 需要批准（{reason}）");
    let result = crate::mcp_mrtr::input_required_with_state(
        &json!({"approval": crate::mcp_mrtr::approval_request(&message)}),
        &state,
    );
    Ok(Gated::Respond(rpc_ok(id.clone(), result)))
}

async fn call_tool(
    default_space: &str,
    launch: &LaunchOptions,
    policy: &Policy,
    params: Option<&Value>,
    id: Value,
) -> Value {
    let Some(params) = params else {
        return rpc_error(id, -32602, "tools/call 缺少 params".to_string());
    };
    let name = params.get("name").and_then(Value::as_str).unwrap_or("");
    let args = params
        .get("arguments")
        .cloned()
        .unwrap_or_else(|| json!({}));
    if !args.is_object() {
        return rpc_error(id, -32602, "arguments 必须是 JSON 对象".to_string());
    }
    // 官方 conformance 夹具（默认不注册；只有 RETICLE_MCP_TEST_FIXTURES=1 才走到）
    if crate::mcp_mrtr::fixtures_enabled() {
        if let Some(response) = crate::mcp_mrtr::fixture_call(name, params, &id) {
            return response;
        }
    }
    let space = arg_str(&args, "space").unwrap_or(default_space).to_string();
    let ctx = agent::Ctx::new(space, launch.clone(), policy.clone());

    let result: Result<Value> = match name {
        "open" => match arg_str(&args, "url") {
            Some(url) => agent::open(&ctx, url).await,
            None => Err(AbError::BadArg("open 缺少 url".to_string())),
        },
        "snapshot" => {
            let format = arg_str(&args, "format").unwrap_or("text");
            let scope = match Scope::parse(arg_str(&args, "scope").unwrap_or("page")) {
                Ok(scope) => scope,
                Err(e) => return rpc_ok(id, tool_error(&e)),
            };
            match agent::snapshot(&ctx, scope, arg_bool(&args, "diff")).await {
                Ok(out) => {
                    if format.eq_ignore_ascii_case("json") {
                        // 与 CLI `snapshot --format json` 返回同一个对象（逐字段一致）。
                        Ok(out.json)
                    } else {
                        Ok(
                            json!({"ok": true, "space": ctx.space, "text": out.text, "url": out.url}),
                        )
                    }
                }
                Err(e) => Err(e),
            }
        }
        "click" => match arg_str(&args, "target") {
            Some(target) => {
                let diff = arg_bool(&args, "diff");
                let approval = approval_of(&args);
                // Auto 与 Gui 都直接交给 cmd 层：Gui 会去等 GUI 审批弹窗（Approval::Gui），
                // 只有 Deny 才走 MRTR/拒绝闸门（v0.5.0 审计漂移 #3：Gui 曾被当成拒绝）。
                if approval != Approval::Deny {
                    agent::click(&ctx, target, diff, approval).await
                } else {
                    match gate_action(&id, params, "click", target, &ctx).await {
                        Ok(Gated::Execute) => {
                            agent::click(&ctx, target, diff, Approval::Auto).await
                        }
                        Ok(Gated::Respond(response)) => return response,
                        Err(e) => Err(e),
                    }
                }
            }
            None => Err(AbError::BadArg("click 缺少 target".to_string())),
        },
        "type" => match (arg_str(&args, "target"), arg_str(&args, "text")) {
            (Some(target), Some(text)) => {
                agent::type_text(&ctx, target, text, arg_bool(&args, "diff")).await
            }
            _ => Err(AbError::BadArg("type 需要 target 与 text".to_string())),
        },
        "press" => match arg_str(&args, "key") {
            Some(key) => agent::press(&ctx, key, arg_bool(&args, "diff")).await,
            None => Err(AbError::BadArg("press 缺少 key".to_string())),
        },
        "scroll" => match arg_str(&args, "direction") {
            Some(direction) => agent::scroll(&ctx, direction, arg_bool(&args, "diff")).await,
            None => Err(AbError::BadArg("scroll 缺少 direction".to_string())),
        },
        "wait_for" => {
            let fn_expr = arg_str(&args, "fn").or_else(|| arg_str(&args, "fn_expr"));
            let target = match (
                arg_str(&args, "selector"),
                arg_str(&args, "text"),
                fn_expr,
                arg_str(&args, "url"),
            ) {
                (Some(sel), None, None, None) => agent::WaitTarget::Selector(sel.to_string()),
                (None, Some(text), None, None) => agent::WaitTarget::Text(text.to_string()),
                (None, None, Some(expr), None) => agent::WaitTarget::Function(expr.to_string()),
                (None, None, None, Some(substr)) => agent::WaitTarget::Url(substr.to_string()),
                _ => {
                    return rpc_ok(
                        id,
                        tool_error(&AbError::BadArg(
                            "wait_for 需要 selector / text / fn / url 四选一".to_string(),
                        )),
                    )
                }
            };
            let timeout = args
                .get("timeout_ms")
                .and_then(Value::as_u64)
                .unwrap_or(10_000);
            agent::wait_for(&ctx, &target, std::time::Duration::from_millis(timeout)).await
        }
        "screenshot" => {
            let out = arg_str(&args, "out").map(std::path::PathBuf::from);
            match agent::screenshot(&ctx, out.as_deref()).await {
                Ok(shot) => Ok(json!({
                    "ok": true,
                    "space": ctx.space,
                    "path": shot.path.display().to_string(),
                    "bytes": shot.bytes,
                    "_image": shot.base64,
                })),
                Err(e) => Err(e),
            }
        }
        "evaluate" => match arg_str(&args, "expression") {
            Some(expression) => agent::evaluate(&ctx, expression).await,
            None => Err(AbError::BadArg("evaluate 缺少 expression".to_string())),
        },
        "tabs" => agent::tabs(&ctx).await,
        "spaces" => agent::spaces(&ctx).await,
        "cdp_raw" => match arg_str(&args, "method") {
            Some(method) => {
                let page = !matches!(arg_str(&args, "session"), Some("browser"));
                let params = args.get("params").cloned().unwrap_or_else(|| json!({}));
                agent::cdp_raw(&ctx, method, params, page).await
            }
            None => Err(AbError::BadArg("cdp_raw 缺少 method".to_string())),
        },
        // S9：新动作与 script 都走 exec_op —— 与 CLI `--json` 逐字段同形。
        "hover" => match arg_str(&args, "target") {
            Some(target) => {
                agent::exec_op(
                    &ctx,
                    CmdOp::Hover {
                        target: target.to_string(),
                        diff: arg_bool(&args, "diff"),
                    },
                    Approval::Deny,
                )
                .await
            }
            None => Err(AbError::BadArg("hover 缺少 target".to_string())),
        },
        "dblclick" => match arg_str(&args, "target") {
            Some(target) => {
                let approval = approval_of(&args);
                if approval != Approval::Deny {
                    agent::exec_op(
                        &ctx,
                        CmdOp::DblClick {
                            target: target.to_string(),
                            diff: arg_bool(&args, "diff"),
                        },
                        approval,
                    )
                    .await
                } else {
                    let diff = arg_bool(&args, "diff");
                    match gate_action(&id, params, "dblclick", target, &ctx).await {
                        Ok(Gated::Execute) => {
                            agent::exec_op(
                                &ctx,
                                CmdOp::DblClick {
                                    target: target.to_string(),
                                    diff,
                                },
                                Approval::Auto,
                            )
                            .await
                        }
                        Ok(Gated::Respond(response)) => return response,
                        Err(e) => Err(e),
                    }
                }
            }
            None => Err(AbError::BadArg("dblclick 缺少 target".to_string())),
        },
        "drag" => match (arg_str(&args, "from"), arg_str(&args, "to")) {
            (Some(from), Some(to)) => {
                agent::exec_op(
                    &ctx,
                    CmdOp::Drag {
                        from: from.to_string(),
                        to: to.to_string(),
                        diff: arg_bool(&args, "diff"),
                    },
                    Approval::Deny,
                )
                .await
            }
            _ => Err(AbError::BadArg("drag 需要 from 与 to".to_string())),
        },
        "select" => match (arg_str(&args, "target"), arg_str_loose(&args, "value")) {
            (Some(target), Some(value)) => {
                agent::exec_op(
                    &ctx,
                    CmdOp::Select {
                        target: target.to_string(),
                        value,
                        diff: arg_bool(&args, "diff"),
                    },
                    Approval::Deny,
                )
                .await
            }
            _ => Err(AbError::BadArg("select 需要 target 与 value".to_string())),
        },
        "upload" => match arg_str(&args, "target") {
            Some(target) => {
                let files = arg_str_list(&args, "files");
                if files.is_empty() {
                    Err(AbError::BadArg(
                        "upload 需要 files（文件路径数组，至少一个）".to_string(),
                    ))
                } else {
                    agent::exec_op(
                        &ctx,
                        CmdOp::Upload {
                            target: target.to_string(),
                            files,
                            diff: arg_bool(&args, "diff"),
                        },
                        Approval::Deny,
                    )
                    .await
                }
            }
            None => Err(AbError::BadArg("upload 缺少 target".to_string())),
        },
        "dialog" => match arg_str(&args, "action") {
            Some(action) => {
                agent::exec_op(
                    &ctx,
                    CmdOp::Dialog {
                        action: action.to_string(),
                    },
                    Approval::Deny,
                )
                .await
            }
            None => Err(AbError::BadArg(
                "dialog 缺少 action（accept / dismiss）".to_string(),
            )),
        },
        "fetch" => match arg_str(&args, "url") {
            Some(url) => {
                agent::exec_op(
                    &ctx,
                    CmdOp::Fetch {
                        url: url.to_string(),
                        method: arg_str(&args, "method").unwrap_or("GET").to_string(),
                        body: arg_str_loose(&args, "body"),
                        headers: arg_str_list(&args, "headers"),
                    },
                    Approval::Deny,
                )
                .await
            }
            None => Err(AbError::BadArg("fetch 缺少 url".to_string())),
        },
        "script" => match args.get("ops") {
            Some(Value::Array(_)) | Some(Value::Object(_)) => {
                // 单个 op 对象也收（省一层方括号），与 CLI 的解析口径一致。
                let items: Vec<Value> = match args.get("ops") {
                    Some(Value::Array(items)) => items.clone(),
                    Some(other) => vec![other.clone()],
                    None => Vec::new(),
                };
                let mut ops: Vec<CmdOp> = Vec::with_capacity(items.len());
                let mut failure: Option<AbError> = None;
                for (index, item) in items.into_iter().enumerate() {
                    match serde_json::from_value::<CmdOp>(item) {
                        Ok(op) => ops.push(op),
                        Err(e) => {
                            failure = Some(AbError::BadArg(format!(
                                "script 第 {} 条 op 解析失败: {e}",
                                index + 1
                            )));
                            break;
                        }
                    }
                }
                match failure {
                    Some(e) => Err(e),
                    // script 的 approve 对里面每条 op 都生效（MCP 里没有别的地方能逐条批准）。
                    None => agent::exec_op(&ctx, CmdOp::Script { ops }, approval_of(&args)).await,
                }
            }
            _ => Err(AbError::BadArg(
                "script 需要 ops：op 对象数组（形如 [{\"op\":\"title\"}]）".to_string(),
            )),
        },
        other => Err(AbError::BadArg(format!("未知工具: {other}"))),
    };

    match result {
        Ok(mut value) => {
            // 截图：把 base64 从文本 JSON 里摘出来，单独作为 image 内容返回。
            let image = value
                .as_object_mut()
                .and_then(|obj| obj.remove("_image"))
                .and_then(|v| v.as_str().map(str::to_string));
            let text = serde_json::to_string(&value).unwrap_or_default();
            let mut content = vec![json!({"type": "text", "text": text})];
            if let Some(data) = image {
                content.push(json!({"type": "image", "data": data, "mimeType": "image/png"}));
            }
            rpc_ok(
                id,
                json!({
                    "content": content,
                    "isError": false,
                    "resultType": "complete",
                    "structuredContent": value,
                }),
            )
        }
        Err(e) => rpc_ok(id, tool_error(&e)),
    }
}

// ---------------------------------------------------------------------------
// Streamable HTTP 传输（2026-07-28）
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct HttpState {
    space: String,
    launch: LaunchOptions,
    policy: Policy,
    token: Option<String>,
}

/// `reticle mcp --http --port <p> [--token <t>]`
///
/// 2026-07-28 的 Streamable HTTP：单端点 `POST /mcp`、无会话、无批量、
/// 无 GET 流；旧版的 GET/DELETE 一律 405。
pub async fn serve_http(
    space: String,
    launch: LaunchOptions,
    policy: Policy,
    port: u16,
    token: Option<String>,
) -> Result<u8> {
    let state = Arc::new(HttpState {
        space,
        launch,
        policy,
        token,
    });
    let app = Router::new()
        .route(
            "/mcp",
            post(http_mcp)
                .get(http_not_allowed)
                .delete(http_not_allowed),
        )
        .with_state(state);
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", port))
        .await
        .map_err(|e| AbError::Kernel(format!("MCP HTTP 绑定 127.0.0.1:{port} 失败: {e}")))?;
    eprintln!("reticle mcp (streamable http) · http://127.0.0.1:{port}/mcp");
    tracing::info!(port, "MCP HTTP server 就绪（POST /mcp）");
    axum::serve(listener, app)
        .await
        .map_err(|e| AbError::other(format!("MCP HTTP 服务退出: {e}")))?;
    Ok(0)
}

async fn http_not_allowed() -> Response {
    (
        StatusCode::METHOD_NOT_ALLOWED,
        [(header::ALLOW, "POST")],
        "MCP endpoint accepts POST only (GET/DELETE streams and sessions were removed in 2026-07-28)\n",
    )
        .into_response()
}

async fn http_mcp(
    AxumState(st): AxumState<Arc<HttpState>>,
    headers: HeaderMap,
    body: String,
) -> Response {
    // Origin 校验：防 DNS rebinding（只允许本机来源）。
    if let Some(origin) = headers.get(header::ORIGIN).and_then(|v| v.to_str().ok()) {
        if !origin_allowed(origin) {
            return (StatusCode::FORBIDDEN, "invalid Origin\n").into_response();
        }
    }
    if let Some(want) = &st.token {
        let got = headers
            .get(header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.strip_prefix("Bearer "))
            .map(str::trim);
        if got != Some(want.as_str()) {
            return (
                StatusCode::UNAUTHORIZED,
                "missing or invalid bearer token\n",
            )
                .into_response();
        }
    }

    let request: Value = match serde_json::from_str(&body) {
        Ok(v) => v,
        Err(e) => {
            return json_error(
                StatusCode::BAD_REQUEST,
                Value::Null,
                -32700,
                format!("JSON 解析失败: {e}"),
            )
        }
    };
    if !request.is_object() {
        return json_error(
            StatusCode::BAD_REQUEST,
            Value::Null,
            -32600,
            "请求必须是 JSON-RPC 对象（2026-07-28 不支持批量）".to_string(),
        );
    }
    let id = request.get("id").cloned().unwrap_or(Value::Null);
    let method = request
        .get("method")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let is_request = request.get("id").is_some();

    // HTTP 端点只讲 2026-07-28：initialize / ping 已从协议里移除 → 404 -32601。
    // （stdin/stdout 仍保留 initialize/ping，老客户端走 stdio。）
    if method == "initialize" || method == "ping" {
        return json_error(
            StatusCode::NOT_FOUND,
            id,
            -32601,
            format!("方法已移除: {method}"),
        );
    }

    // `_meta` 两个必填字段：protocolVersion + clientCapabilities。
    let requested = request
        .pointer("/params/_meta/io.modelcontextprotocol~1protocolVersion")
        .and_then(Value::as_str)
        .map(str::to_string);
    let has_caps = request
        .pointer("/params/_meta/io.modelcontextprotocol~1clientCapabilities")
        .is_some();
    let Some(requested) = requested else {
        return json_error(
            StatusCode::BAD_REQUEST,
            id,
            -32602,
            "缺少 params._meta.io.modelcontextprotocol/protocolVersion".to_string(),
        );
    };
    if !has_caps {
        return json_error(
            StatusCode::BAD_REQUEST,
            id,
            -32602,
            "缺少 params._meta.io.modelcontextprotocol/clientCapabilities".to_string(),
        );
    }
    // 镜像头校验先于版本判断：头/体不一致优先报 -32020。
    if let Some(resp) = validate_headers(&headers, &request) {
        return resp;
    }
    if !SUPPORTED_VERSIONS.contains(&requested.as_str()) {
        return version_error(id, &requested);
    }

    // 通知：202 + 空 body。
    if !is_request {
        return StatusCode::ACCEPTED.into_response();
    }

    let response = match method.as_str() {
        "server/discover" => rpc_ok(id, discover_result()),
        "tools/list" => rpc_ok(
            id,
            json!({
                "tools": tools(),
                "resultType": "complete",
                "cacheScope": "public",
                "ttlMs": 60_000,
            }),
        ),
        "resources/list" => rpc_ok(
            id,
            json!({
                "resources": resources(),
                "resultType": "complete",
                "cacheScope": "public",
                "ttlMs": 60_000,
            }),
        ),
        "resources/read" => {
            let uri = request
                .pointer("/params/uri")
                .and_then(Value::as_str)
                .unwrap_or_default();
            match read_resource(uri) {
                Some(result) => rpc_ok(id, result),
                None => rpc_error(id, -32002, format!("未知 resource: {uri}")),
            }
        }
        "prompts/list" => rpc_ok(
            id,
            json!({
                "prompts": prompts(),
                "resultType": "complete",
                "cacheScope": "public",
                "ttlMs": 60_000,
            }),
        ),
        "prompts/get" => {
            let params = request.get("params").cloned().unwrap_or(Value::Null);
            match crate::mcp_mrtr::fixture_prompt_get(&params, &id) {
                Some(response) => return json_ok(response),
                None => {
                    return json_error(
                        StatusCode::BAD_REQUEST,
                        id,
                        -32602,
                        "未知 prompt".to_string(),
                    )
                }
            }
        }
        "skills/list" => rpc_ok(id, skills_list_result()),
        "skills/get" => {
            let uri = request
                .pointer("/params/uri")
                .and_then(Value::as_str)
                .unwrap_or_default();
            match skills_get_result(uri) {
                Some(result) => rpc_ok(id, result),
                None => {
                    return json_error(
                        StatusCode::BAD_REQUEST,
                        id,
                        -32602,
                        format!("未知 skill: {uri}"),
                    )
                }
            }
        }
        "resources/templates/list" => rpc_ok(
            id,
            json!({
                "resourceTemplates": [],
                "resultType": "complete",
                "cacheScope": "public",
                "ttlMs": 60_000,
            }),
        ),
        "tools/call" => {
            call_tool(&st.space, &st.launch, &st.policy, request.get("params"), id).await
        }
        other => {
            return json_error(
                StatusCode::NOT_FOUND,
                id,
                -32601,
                format!("未知方法: {other}"),
            )
        }
    };
    json_ok(response)
}

/// 2026-07-28 的镜像头校验：MCP-Protocol-Version / Mcp-Method / Mcp-Name 必须与 body 一致。
///
/// 只对声明 `2026-07-28` 的请求强制（老版本客户端没有这些头）。
fn validate_headers(headers: &HeaderMap, request: &Value) -> Option<Response> {
    let version = request
        .pointer("/params/_meta/io.modelcontextprotocol~1protocolVersion")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let latest = version == PROTOCOL_LATEST;
    let id = request.get("id").cloned().unwrap_or(Value::Null);
    let method = request
        .get("method")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let hv = |name: &str| headers.get(name).and_then(|v| v.to_str().ok());

    // 头存在就必须与 body 一致；只有 2026-07-28 才强制要求头存在。
    match hv("mcp-protocol-version") {
        Some(proto) if proto != version => {
            return Some(header_mismatch(
                id,
                "MCP-Protocol-Version header 与 body 不一致",
            ))
        }
        Some(_) => {}
        None if latest => return Some(header_mismatch(id, "缺少 MCP-Protocol-Version header")),
        None => {}
    }
    match hv("mcp-method") {
        Some(m) if m != method => {
            return Some(header_mismatch(id, "Mcp-Method header 与 body 不一致"))
        }
        Some(_) => {}
        None if latest => return Some(header_mismatch(id, "缺少 Mcp-Method header")),
        None => {}
    }
    if matches!(method, "tools/call" | "resources/read" | "prompts/get") {
        let want = request
            .pointer("/params/name")
            .or_else(|| request.pointer("/params/uri"))
            .and_then(Value::as_str)
            .unwrap_or_default();
        match hv("mcp-name") {
            Some(name) if name != want => {
                return Some(header_mismatch(id, "Mcp-Name header 与 body 不一致"))
            }
            Some(_) => {}
            None if latest => return Some(header_mismatch(id, "缺少 Mcp-Name header")),
            None => {}
        }
    }
    None
}

fn origin_allowed(origin: &str) -> bool {
    let origin = origin.trim_end_matches('/');
    origin.starts_with("http://127.0.0.1")
        || origin.starts_with("http://localhost")
        || origin.starts_with("http://[::1]")
}

fn json_ok(value: Value) -> Response {
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "application/json")],
        value.to_string(),
    )
        .into_response()
}

fn json_error(status: StatusCode, id: Value, code: i64, message: String) -> Response {
    let body = rpc_error(id, code, message);
    (
        status,
        [(header::CONTENT_TYPE, "application/json")],
        body.to_string(),
    )
        .into_response()
}

fn header_mismatch(id: Value, message: &str) -> Response {
    json_error(
        StatusCode::BAD_REQUEST,
        id,
        -32020,
        format!("Header mismatch: {message}"),
    )
}

fn version_error(id: Value, requested: &str) -> Response {
    let body = json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {
            "code": -32022,
            "message": "UnsupportedProtocolVersion",
            "data": {"requested": requested, "supported": SUPPORTED_VERSIONS},
        }
    });
    (
        StatusCode::BAD_REQUEST,
        [(header::CONTENT_TYPE, "application/json")],
        body.to_string(),
    )
        .into_response()
}

#[cfg(test)]
mod protocol_tests {
    use super::*;

    #[test]
    fn negotiate_picks_requested_when_supported_else_latest() {
        assert_eq!(negotiate("2026-07-28"), "2026-07-28");
        assert_eq!(negotiate("2025-11-25"), "2025-11-25");
        assert_eq!(negotiate("2024-11-05"), "2024-11-05");
        assert_eq!(negotiate("1999-01-01"), PROTOCOL_LATEST);
        assert_eq!(negotiate(""), PROTOCOL_LATEST);
    }

    #[test]
    fn every_tool_has_annotations_and_output_schema() {
        let list = tools();
        assert_eq!(list.len(), TOOL_NAMES.len());
        for tool in &list {
            let name = tool["name"].as_str().unwrap_or("?");
            assert!(
                tool["annotations"]["readOnlyHint"].is_boolean(),
                "{name} 缺 readOnlyHint"
            );
            assert!(
                tool["annotations"]["destructiveHint"].is_boolean(),
                "{name} 缺 destructiveHint"
            );
            assert!(tool.get("outputSchema").is_some(), "{name} 缺 outputSchema");
            assert!(
                tool["inputSchema"].is_object(),
                "{name} inputSchema 不是对象"
            );
        }
    }

    #[test]
    fn read_only_flags_match_expectations() {
        let list = tools();
        let get = |n: &str| {
            list.iter()
                .find(|t| t["name"] == n)
                .cloned()
                .unwrap_or_else(|| panic!("缺工具 {n}"))
        };
        assert_eq!(get("snapshot")["annotations"]["readOnlyHint"], json!(true));
        assert_eq!(get("spaces")["annotations"]["readOnlyHint"], json!(true));
        assert_eq!(get("click")["annotations"]["readOnlyHint"], json!(false));
        assert_eq!(get("click")["annotations"]["destructiveHint"], json!(true));
        assert_eq!(get("open")["annotations"]["openWorldHint"], json!(true));
    }

    #[test]
    fn resources_expose_the_skill() {
        // SEP-2640 的 skill:// manifest + 0.4.0 的旧 URI 各一条。
        assert_eq!(resources().len(), 2);
        for uri in [SKILL_URI, SKILL_MANIFEST_URI] {
            let read = read_resource(uri).expect("skill resource 应该能读");
            assert_eq!(read["resultType"], json!("complete"));
            assert_eq!(read["contents"][0]["mimeType"], json!("text/markdown"));
            assert!(read["contents"][0]["text"]
                .as_str()
                .unwrap_or_default()
                .contains("reticle"));
        }
        assert!(read_resource("reticle://nope").is_none());
    }

    #[test]
    fn skills_list_and_get_follow_sep2640() {
        let list = skills_list_result();
        assert_eq!(list["resultType"], json!("complete"));
        assert!(list["ttlMs"].as_u64().unwrap_or(0) > 0);
        let skill = &list["skills"][0];
        assert_eq!(skill["uri"], json!(SKILL_MANIFEST_URI));
        assert_eq!(skill["frontmatter"]["name"], json!("reticle"));
        let digest = skill["resources"][0]["digest"].as_str().unwrap_or_default();
        assert!(digest.starts_with("sha256:"), "{digest}");
        assert_eq!(digest.len(), "sha256:".len() + 64);
        assert_eq!(
            skill["resources"][0]["size"].as_u64().unwrap_or(0),
            SKILL_TEXT.len() as u64
        );

        let got = skills_get_result(SKILL_MANIFEST_URI).expect("manifest 应该能 get");
        assert_eq!(got["skill"]["uri"], json!(SKILL_MANIFEST_URI));
        assert!(got.get("nextCursor").is_none());
        assert!(skills_get_result("skill://nope/SKILL.md").is_none());
    }

    #[test]
    fn discover_result_carries_versions_and_capabilities() {
        let d = discover_result();
        assert_eq!(d["resultType"], json!("complete"));
        assert_eq!(d["supportedVersions"][0], json!(PROTOCOL_LATEST));
        assert!(d["capabilities"]["tools"].is_object());
        assert!(d["capabilities"]["resources"].is_object());
        assert!(d["ttlMs"].as_u64().unwrap_or(0) > 0);
        assert_eq!(d["cacheScope"], json!("public"));
    }
}
