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

use std::collections::HashMap;
use std::sync::Arc;

use axum::extract::State as AxumState;
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::Router;
use base64::Engine as _;
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

use reticle_core::action::Approval;
use reticle_core::agent::cmd;
use reticle_core::agent::cmd::Op as CmdOp;
use reticle_core::agent::Policy;
use reticle_core::error::{AbError, Result};
use reticle_core::kernel::LaunchOptions;
use reticle_core::space::SessionPool;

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

/// `full` 档在 20 工具之外追加的 4 个（0.6.0）。
pub const FULL_TOOL_NAMES: [&str; 4] = ["tab", "observe_query", "webmcp", "highlight"];
/// 只有 `--allow-attach` 才注册（会接管用户已在运行的浏览器，安全边界必须显式打开）。
pub const ATTACH_TOOL_NAME: &str = "connect";

/// 工具档位：`core` = 0.5 的 20 个；`full` = 24 个（默认）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ToolsTier {
    Core,
    #[default]
    Full,
}

impl ToolsTier {
    pub fn parse(raw: &str) -> Result<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "core" => Ok(Self::Core),
            "full" | "" => Ok(Self::Full),
            other => Err(AbError::BadArg(format!(
                "--tools 只支持 core 或 full，收到: {other}"
            ))),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Core => "core",
            Self::Full => "full",
        }
    }
}

/// MCP server 的工具表 / 安全边界选项。
#[derive(Debug, Clone, Copy, Default)]
pub struct McpOptions {
    pub tools: ToolsTier,
    pub allow_attach: bool,
}

/// 给每个工具 schema 补一个可选 `observe` 参数（动作后附观测摘要）。
fn with_observe(mut tool: Value) -> Value {
    if let Some(props) = tool.pointer_mut("/inputSchema/properties") {
        if let Some(obj) = props.as_object_mut() {
            obj.insert(
                "observe".to_string(),
                json!({
                    "type": "boolean",
                    "default": false,
                    "description": "动作后附 observe 摘要（network_failed / console_errors / page_errors）"
                }),
            );
        }
    }
    tool
}

/// `full` / `--allow-attach` 追加的工具定义。
fn extra_tools() -> Vec<Value> {
    vec![
        json!({
            "name": "tab",
            "description": "多标签页：list / new [url] / switch <序号|targetId|url片段> / close [targetId]（`tabs` 仍在，等价 list）",
            "inputSchema": schema(&format!(
                r#""type": "object", "properties": {{"action": {{"type": "string", "enum": ["list", "new", "switch", "close"], "default": "list"}}, "target": {{"type": "string"}}, "url": {{"type": "string"}}, {SPACE_PROP}}}, "additionalProperties": false"#
            )),
        }),
        json!({
            "name": "observe_query",
            "description": "观测事件合一查询：network / console / errors（可只看失败、可清空）",
            "inputSchema": schema(&format!(
                r#""type": "object", "properties": {{"kind": {{"type": "string", "enum": ["network", "console", "errors"], "default": "network"}}, "failed_only": {{"type": "boolean", "default": false}}, "level": {{"type": "string"}}, "limit": {{"type": "integer", "minimum": 1, "default": 50}}, "clear": {{"type": "boolean", "default": false}}, {SPACE_PROP}}}, "additionalProperties": false"#
            )),
        }),
        json!({
            "name": "webmcp",
            "description": "WebMCP：list 页面注册的工具，或 invoke 其中一个（危险词需 approve）",
            "inputSchema": schema(&format!(
                r#""type": "object", "properties": {{"action": {{"type": "string", "enum": ["list", "invoke"], "default": "list"}}, "name": {{"type": "string"}}, "args": {{"type": "object", "default": {{}}}}, "allow_cross_origin": {{"type": "boolean", "default": false}}, "approve": {{"type": "boolean", "default": false}}, {SPACE_PROP}}}, "additionalProperties": false"#
            )),
        }),
        json!({
            "name": "highlight",
            "description": "高亮一个元素（调试/演示；ref 或 CSS）",
            "inputSchema": schema(&format!(
                r#""type": "object", "properties": {{"target": {{"type": "string"}}, "duration_ms": {{"type": "integer", "minimum": 50, "default": 1200}}, {SPACE_PROP}}}, "required": ["target"], "additionalProperties": false"#
            )),
        }),
    ]
}

/// `--allow-attach` 时才注册的第 25 个工具。
fn attach_tool() -> Value {
    json!({
        "name": ATTACH_TOOL_NAME,
        "description": "接管一个已在运行的浏览器（端口 / host:port / ws://…）；默认不注册，需 --allow-attach",
        "inputSchema": schema(&format!(
            r#""type": "object", "properties": {{"target": {{"type": "string", "description": "端口 9222 / host:port / ws://…/devtools/browser/…"}}, "auto": {{"type": "boolean", "default": false}}, "pin_tab": {{"type": "string"}}, {SPACE_PROP}}}, "additionalProperties": false"#
        )),
    })
}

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
        "snapshot"
            | "title"
            | "url"
            | "tabs"
            | "spaces"
            | "wait_for"
            | "screenshot"
            | "observe_query"
            | "webmcp"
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
        obj.insert(
            "outputSchema".to_string(),
            json!({"type": "object", "additionalProperties": true}),
        );
    }
    tool
}

/// 全部工具定义（带 2026-07-28 注解）。
///
/// 档位：`core` = 经典 20；`full`（默认）= 24（+ tab/observe_query/webmcp/highlight）；
/// `--allow-attach` 再加 `connect`（25）。夹具开关再追加 conformance 工具。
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

/// MCP server 的运行态：默认 Space + 安全策略 + 会话池。
///
/// serve（stdio）/ `mcp --http` 共用同一份执行路径：`SessionPool` + `cmd::exec`。
pub(crate) struct McpState {
    space: String,
    policy: Policy,
    pool: Arc<SessionPool>,
    opts: McpOptions,
}

impl McpState {
    fn new(space: String, launch: LaunchOptions, policy: Policy, opts: McpOptions) -> Arc<Self> {
        let pool = SessionPool::new(launch);
        pool.spawn_sweeper();
        Arc::new(Self {
            space,
            policy,
            pool,
            opts,
        })
    }
}

/// JSON-RPC id → 稳定字符串键（数字/字符串都能被 `notifications/cancelled` 对上）。
fn id_key(id: &Value) -> String {
    match id {
        Value::String(s) => format!("s:{s}"),
        Value::Number(n) => format!("n:{n}"),
        other => format!("j:{other}"),
    }
}

async fn write_json(out: &Arc<tokio::sync::Mutex<tokio::io::Stdout>>, value: &Value) -> Result<()> {
    let mut guard = out.lock().await;
    write_line(&mut *guard, value).await
}

/// 启动 stdio MCP server，直到 stdin 关闭。
///
/// 并发模型：每个带 id 的请求 `tokio::spawn` 一个任务，响应经同一把 stdout 锁
/// 串行写出；`notifications/cancelled` 会 abort 对应任务并回 `-32800`。
pub async fn serve(
    space: String,
    launch: LaunchOptions,
    policy: Policy,
    opts: McpOptions,
) -> Result<u8> {
    let state = McpState::new(space, launch, policy, opts);
    tracing::info!(space = %state.space, "MCP server 就绪（stdio）");
    let out: Arc<tokio::sync::Mutex<tokio::io::Stdout>> =
        Arc::new(tokio::sync::Mutex::new(tokio::io::stdout()));
    let inflight: Arc<tokio::sync::Mutex<HashMap<String, tokio::task::AbortHandle>>> =
        Arc::new(tokio::sync::Mutex::new(HashMap::new()));
    let mut reader = BufReader::new(tokio::io::stdin());
    let mut line = String::new();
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
                write_json(
                    &out,
                    &rpc_error(Value::Null, -32700, format!("JSON 解析失败: {e}")),
                )
                .await?;
                continue;
            }
        };
        let method = request
            .get("method")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();

        // 通知：cancelled 要能中止在途请求（其它通知静默）。
        let Some(id) = request.get("id").cloned() else {
            if method == "notifications/cancelled" {
                if let Some(rid) = request.pointer("/params/requestId").cloned() {
                    let handle = inflight.lock().await.remove(&id_key(&rid));
                    if let Some(handle) = handle {
                        handle.abort();
                        write_json(
                            &out,
                            &rpc_error(rid, -32800, "request cancelled".to_string()),
                        )
                        .await?;
                    }
                }
            }
            continue;
        };

        // 不需要会话的快方法：就地返回。
        if let Some(response) = fast_response(&state, &method, &request, &id) {
            write_json(&out, &response).await?;
            continue;
        }

        // tools/call：并发执行；同 Space 的互斥由 SessionPool 的会话锁保证。
        let st = state.clone();
        let out2 = out.clone();
        let inflight2 = inflight.clone();
        let params = request.get("params").cloned();
        let key = id_key(&id);
        let handle = tokio::spawn(async move {
            let response = call_tool(&st, params.as_ref(), id.clone()).await;
            let _ = write_json(&out2, &response).await;
            inflight2.lock().await.remove(&id_key(&id));
        });
        inflight.lock().await.insert(key, handle.abort_handle());
    }
}

/// 不碰浏览器的协议方法（initialize / 列表 / 资源 / skills）。
fn fast_response(st: &McpState, method: &str, request: &Value, id: &Value) -> Option<Value> {
    // tools/call 要走会话池（异步 + 可取消），不在这里就地处理。
    if method == "tools/call" {
        return None;
    }
    let id = id.clone();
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
                "tools": tools(&st.opts),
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
        other => rpc_error(id, -32601, format!("未知方法: {other}")),
    };
    Some(response)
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
/// 语义与 0.5.0 一致：危险动作 + 客户端声明 `elicitation` → 第一轮 `input_required`；
/// 带 `inputResponses` + 原样 `requestState` 且校验通过 → 执行；否则 blocked。
/// 与旧实现的区别：危险预检走**会话池里已有的那条连接**，不再为一次预检新开会话。
async fn gate_action(
    st: &McpState,
    space: &str,
    id: &Value,
    params: &Value,
    tool: &str,
    target: &str,
) -> Result<Gated> {
    let entry = st.pool.get(space).await?;
    let (danger, reason) = {
        let guard = entry.sess.lock().await;
        cmd::danger_of(&guard, target).await?
    };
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

/// MCP `tools/call`：全部工具经 `SessionPool` + `cmd::exec` 执行。
async fn call_tool(st: &McpState, params: Option<&Value>, id: Value) -> Value {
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
    let space = arg_str(&args, "space").unwrap_or(&st.space).to_string();
    let policy = st.policy.clone();
    let approval = approval_of(&args);
    let since = reticle_core::events::now_ms();
    let want_observe = arg_bool(&args, "observe");

    // click / dblclick：Deny 时先过 MRTR/危险闸门；Auto/Gui 直接交给 cmd 层。
    let mut effective = approval;
    if matches!(name, "click" | "dblclick") && approval == Approval::Deny {
        let Some(target) = arg_str(&args, "target") else {
            return rpc_ok(
                id,
                tool_error(&AbError::BadArg(format!("{name} 缺少 target"))),
            );
        };
        match gate_action(st, &space, &id, params, name, target).await {
            Ok(Gated::Execute) => effective = Approval::Auto,
            Ok(Gated::Respond(response)) => return response,
            Err(e) => return rpc_ok(id, tool_error(&e)),
        }
    }

    let result: Result<Value> = match name {
        // 全机 Space 概览：不需要目标 Space 存活，也不该占一条会话。
        "spaces" => Ok(reticle_core::space::spaces_overview().await),
        "tab" => tab_tool(st, &space, &policy, effective, &args).await,
        "observe_query" => observe_query_tool(&space, &args),
        "webmcp" => webmcp_tool(st, &space, &args).await,
        "connect" => connect_tool(st, &space, &args).await,
        "snapshot" => snapshot_tool(st, &space, &policy, effective, &args).await,
        "screenshot" => screenshot_tool(st, &space, &args).await,
        _ => match op_from_tool(name, &args) {
            Ok(Some(op)) => st
                .pool
                .exec(&space, &policy, effective, op)
                .await
                .map(|reply| reply.json),
            Ok(None) => Err(AbError::BadArg(format!("未知工具: {name}"))),
            Err(e) => Err(e),
        },
    };

    match result {
        Ok(mut value) => {
            if want_observe {
                if let Some(obj) = value.as_object_mut() {
                    obj.insert("observe".to_string(), observe_summary(&space, since));
                }
            }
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

/// `tab` 工具：统一走 `Op::Tab`（与 CLI 同一份实现）。
async fn tab_tool(
    st: &McpState,
    space: &str,
    policy: &Policy,
    approval: Approval,
    args: &Value,
) -> Result<Value> {
    let op = CmdOp::Tab {
        action: arg_str(args, "action").unwrap_or("list").to_string(),
        target: arg_str(args, "target").map(str::to_string),
        url: arg_str(args, "url").map(str::to_string),
    };
    st.pool
        .exec(space, policy, approval, op)
        .await
        .map(|reply| reply.json)
}

/// `observe_query`：network / console / errors 三合一。
fn observe_query_tool(space: &str, args: &Value) -> Result<Value> {
    let kind = arg_str(args, "kind").unwrap_or("network").to_string();
    let wanted = match kind.as_str() {
        "network" => Some("network"),
        "console" => Some("console"),
        "errors" | "error" => Some("error"),
        _ => None,
    };
    if wanted.is_none() {
        return Err(AbError::BadArg(format!(
            "observe_query 的 kind 只支持 network / console / errors，收到: {kind}"
        )));
    }
    let limit = args.get("limit").and_then(Value::as_u64).unwrap_or(50) as usize;
    let failed_only = arg_bool(args, "failed_only");
    let level = arg_str(args, "level");
    let clear = arg_bool(args, "clear");
    let events = reticle_core::events::read(space, wanted, reticle_core::events::CAP)
        .map_err(|e| AbError::other(format!("读取事件失败: {e}")))?;
    let mut items: Vec<Value> = events
        .into_iter()
        .filter(|e| {
            if failed_only && kind == "network" {
                e.get("error").is_some()
                    || e.get("status")
                        .and_then(Value::as_u64)
                        .is_some_and(|s| s >= 400)
            } else {
                true
            }
        })
        .filter(|e| match level {
            Some(want) => e.get("level").and_then(Value::as_str) == Some(want),
            None => true,
        })
        .collect();
    let total = items.len();
    if items.len() > limit {
        items = items.split_off(items.len() - limit);
    }
    if clear {
        let _ = reticle_core::events::clear(space);
    }
    Ok(json!({
        "ok": true,
        "space": space,
        "kind": kind,
        "count": items.len(),
        "total": total,
        "cleared": clear,
        "events": items,
    }))
}

/// `webmcp`：list / invoke（与 CLI `webmcp` 同一份实现；invoke 走危险词闸门）。
async fn webmcp_tool(st: &McpState, space: &str, args: &Value) -> Result<Value> {
    let ctx = reticle_core::agent::Ctx::new(
        space.to_string(),
        st.pool.launch().clone(),
        st.policy.clone(),
    );
    match arg_str(args, "action").unwrap_or("list") {
        "list" => reticle_core::webmcp::list(&ctx).await,
        "invoke" => {
            let name = arg_str(args, "name")
                .ok_or_else(|| AbError::BadArg("webmcp invoke 需要 name".to_string()))?;
            let payload = args.get("args").cloned().unwrap_or_else(|| json!({}));
            let allow_cross = arg_bool(args, "allow_cross_origin");
            let approval = if arg_bool(args, "approve") {
                Approval::Auto
            } else {
                Approval::Deny
            };
            reticle_core::webmcp::invoke(&ctx, name, &payload, allow_cross, approval).await
        }
        other => Err(AbError::BadArg(format!(
            "webmcp 的 action 只支持 list / invoke，收到: {other}"
        ))),
    }
}

/// `connect`：接管已运行的浏览器（只有 `--allow-attach` 时才会注册到这个表里）。
async fn connect_tool(st: &McpState, space: &str, args: &Value) -> Result<Value> {
    if !st.opts.allow_attach {
        return Err(AbError::Policy(
            "connect 未启用：启动 MCP 时加 --allow-attach 才会注册这个工具".to_string(),
        ));
    }
    let spec = if arg_bool(args, "auto") {
        reticle_core::attach::AttachSpec::Auto {
            user_data_dir: None,
        }
    } else {
        let target = arg_str(args, "target").ok_or_else(|| {
            AbError::BadArg("connect 需要 target（端口 9222 / host:port / ws://…）".to_string())
        })?;
        reticle_core::attach::AttachSpec::Explicit(target.to_string())
    };
    let opts = reticle_core::attach::AttachOptions {
        pin_tab: arg_str(args, "pin_tab").map(str::to_string),
        consent_timeout: None,
    };
    let report = reticle_core::attach::attach_space(space, &spec, &opts).await?;
    Ok(report.to_json())
}

/// `observe: true` 时附带的观测摘要（自本次调用开始计数）。
fn observe_summary(space: &str, since_ms: u64) -> Value {
    let events =
        reticle_core::events::read(space, None, reticle_core::events::CAP).unwrap_or_default();
    let mut network_failed = 0u64;
    let mut console_errors = 0u64;
    let mut page_errors = 0u64;
    for e in &events {
        if e.get("ts").and_then(Value::as_u64).unwrap_or(0) < since_ms {
            continue;
        }
        match e.get("kind").and_then(Value::as_str).unwrap_or("") {
            "network" => {
                if e.get("error").is_some()
                    || e.get("status")
                        .and_then(Value::as_u64)
                        .is_some_and(|s| s >= 400)
                {
                    network_failed += 1;
                }
            }
            "console" => {
                if e.get("level").and_then(Value::as_str) == Some("error") {
                    console_errors += 1;
                }
            }
            "error" => page_errors += 1,
            _ => {}
        }
    }
    json!({
        "since_ms": since_ms,
        "network_failed": network_failed,
        "console_errors": console_errors,
        "page_errors": page_errors,
    })
}

/// 取一个必填字符串参数。
fn req_str(args: &Value, key: &str, tool: &str) -> Result<String> {
    arg_str(args, key)
        .map(str::to_string)
        .ok_or_else(|| AbError::BadArg(format!("{tool} 缺少 {key}")))
}

/// 工具名 → `cmd::Op`。`None` = 不是 op 型工具（spaces / screenshot 单独处理）。
fn op_from_tool(name: &str, args: &Value) -> Result<Option<CmdOp>> {
    let diff = arg_bool(args, "diff");
    let op = match name {
        "open" => CmdOp::Open {
            url: req_str(args, "url", "open")?,
        },
        "snapshot" => CmdOp::Snapshot {
            format: arg_str(args, "format").unwrap_or("text").to_string(),
            scope: arg_str(args, "scope").unwrap_or("page").to_string(),
            diff,
            raw_clickable: arg_bool(args, "raw_clickable"),
            root: arg_str(args, "root").map(str::to_string),
            no_closed_shadow: arg_bool(args, "no_closed_shadow"),
        },
        "click" => CmdOp::Click {
            target: req_str(args, "target", "click")?,
            diff,
        },
        "type" => CmdOp::Type {
            target: req_str(args, "target", "type")?,
            text: req_str(args, "text", "type")?,
            diff,
        },
        "press" => CmdOp::Press {
            key: req_str(args, "key", "press")?,
            diff,
        },
        "scroll" => CmdOp::Scroll {
            direction: arg_str(args, "direction").unwrap_or("down").to_string(),
            diff,
        },
        "wait_for" => CmdOp::WaitFor {
            selector: arg_str(args, "selector").map(str::to_string),
            text: arg_str(args, "text").map(str::to_string),
            fn_expr: arg_str(args, "fn")
                .or_else(|| arg_str(args, "fn_expr"))
                .map(str::to_string),
            url: arg_str(args, "url").map(str::to_string),
            timeout_ms: args
                .get("timeout_ms")
                .and_then(Value::as_u64)
                .unwrap_or(10_000),
        },
        "evaluate" => CmdOp::Evaluate {
            expression: req_str(args, "expression", "evaluate")?,
        },
        "tabs" => CmdOp::Tabs,
        "cdp_raw" => CmdOp::CdpRaw {
            method: req_str(args, "method", "cdp_raw")?,
            params: args.get("params").cloned().unwrap_or_else(|| json!({})),
            browser: matches!(arg_str(args, "session"), Some("browser")),
        },
        "highlight" => CmdOp::Highlight {
            target: req_str(args, "target", "highlight")?,
            duration_ms: args
                .get("duration_ms")
                .and_then(Value::as_u64)
                .unwrap_or(1200),
        },
        "hover" => CmdOp::Hover {
            target: req_str(args, "target", "hover")?,
            diff,
        },
        "dblclick" => CmdOp::DblClick {
            target: req_str(args, "target", "dblclick")?,
            diff,
        },
        "drag" => CmdOp::Drag {
            from: req_str(args, "from", "drag")?,
            to: req_str(args, "to", "drag")?,
            diff,
        },
        "select" => CmdOp::Select {
            target: req_str(args, "target", "select")?,
            value: arg_str_loose(args, "value")
                .ok_or_else(|| AbError::BadArg("select 缺少 value".to_string()))?,
            diff,
        },
        "upload" => {
            let mut files = arg_str_list(args, "files");
            if files.is_empty() {
                files = arg_str_list(args, "file");
            }
            CmdOp::Upload {
                target: req_str(args, "target", "upload")?,
                files,
                diff,
            }
        }
        "dialog" => CmdOp::Dialog {
            action: arg_str(args, "action").unwrap_or("accept").to_string(),
        },
        "fetch" => CmdOp::Fetch {
            url: req_str(args, "url", "fetch")?,
            method: arg_str(args, "method").unwrap_or("GET").to_string(),
            body: arg_str_loose(args, "body"),
            headers: arg_str_list(args, "headers"),
        },
        "script" => {
            let items: Vec<Value> = match args.get("ops") {
                Some(Value::Array(items)) => items.clone(),
                Some(other) => vec![other.clone()],
                None => Vec::new(),
            };
            if items.is_empty() {
                return Err(AbError::BadArg(
                    "script 需要 ops：op 对象数组（形如 [{\"op\":\"title\"}]）".to_string(),
                ));
            }
            let mut ops: Vec<CmdOp> = Vec::with_capacity(items.len());
            for (index, item) in items.into_iter().enumerate() {
                match serde_json::from_value::<CmdOp>(item) {
                    Ok(op) => ops.push(op),
                    Err(e) => {
                        return Err(AbError::BadArg(format!(
                            "script 第 {} 条 op 解析失败: {e}",
                            index + 1
                        )))
                    }
                }
            }
            CmdOp::Script { ops }
        }
        _ => return Ok(None),
    };
    Ok(Some(op))
}

/// `snapshot` 工具：与 CLI `--json` / 文本两种形态保持一致。
///
/// `format=json` → 直接回快照 JSON；`format=text`（默认）→ `{ok, space, text, url}`
/// （文本在 `Reply.raw` 里，不在 `Reply.json`）。
async fn snapshot_tool(
    st: &McpState,
    space: &str,
    policy: &Policy,
    approval: Approval,
    args: &Value,
) -> Result<Value> {
    let format = arg_str(args, "format").unwrap_or("text").to_string();
    let op = CmdOp::Snapshot {
        format: format.clone(),
        scope: arg_str(args, "scope").unwrap_or("page").to_string(),
        diff: arg_bool(args, "diff"),
        raw_clickable: arg_bool(args, "raw_clickable"),
        root: arg_str(args, "root").map(str::to_string),
        no_closed_shadow: arg_bool(args, "no_closed_shadow"),
    };
    let reply = st.pool.exec(space, policy, approval, op).await?;
    if format.eq_ignore_ascii_case("json") {
        return Ok(reply.json);
    }
    let url = reply.json.get("url").cloned().unwrap_or(Value::Null);
    Ok(json!({
        "ok": true,
        "space": space,
        "text": reply.raw.unwrap_or_default(),
        "url": url,
    }))
}

/// `screenshot` 工具：走同一条会话池连接，再把 PNG 读成 base64 塞进 `_image`。
async fn screenshot_tool(st: &McpState, space: &str, args: &Value) -> Result<Value> {
    let op = CmdOp::Screenshot {
        out: arg_str(args, "out").map(str::to_string),
    };
    let reply = st.pool.exec(space, &st.policy, Approval::Deny, op).await?;
    let path = reply
        .json
        .get("path")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let encoded = std::fs::read(&path)
        .ok()
        .map(|bytes| base64::engine::general_purpose::STANDARD.encode(bytes));
    let mut value = reply.json.clone();
    if let (Some(obj), Some(data)) = (value.as_object_mut(), encoded) {
        obj.insert("_image".to_string(), json!(data));
    }
    Ok(value)
}

// ---------------------------------------------------------------------------
// Streamable HTTP 传输（2026-07-28）
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct HttpState {
    /// 与 stdio 共用同一份运行态（默认 Space + policy + 会话池）。
    mcp: Arc<McpState>,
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
    opts: McpOptions,
) -> Result<u8> {
    let state = Arc::new(HttpState {
        mcp: McpState::new(space, launch, policy, opts),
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
                "tools": tools(&st.mcp.opts),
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
        "tools/call" => call_tool(&st.mcp, request.get("params"), id).await,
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
        let list = tools(&McpOptions::default());
        assert_eq!(list.len(), TOOL_NAMES.len() + FULL_TOOL_NAMES.len());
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
        let list = tools(&McpOptions::default());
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
