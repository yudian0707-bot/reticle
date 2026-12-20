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
pub fn tools() -> Vec<Value> {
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
            "initialize" => rpc_ok(
                id,
                json!({
                    "protocolVersion": "2024-11-05",
                    "capabilities": {"tools": {}},
                    "serverInfo": {"name": "reticle", "version": reticle_core::VERSION},
                }),
            ),
            "ping" => rpc_ok(id, json!({})),
            "tools/list" => rpc_ok(id, json!({"tools": tools()})),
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

fn rpc_ok(id: Value, result: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "result": result})
}

fn rpc_error(id: Value, code: i64, message: String) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}

fn tool_error(err: &AbError) -> Value {
    let body = json!({
        "ok": false,
        "error": err.to_string(),
        "kind": err.kind(),
        "exit_code": err.exit_code(),
    });
    json!({"content": [{"type": "text", "text": serde_json::to_string(&body).unwrap_or_default()}], "isError": true})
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
                agent::click(&ctx, target, arg_bool(&args, "diff"), approval_of(&args)).await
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
                agent::exec_op(
                    &ctx,
                    CmdOp::DblClick {
                        target: target.to_string(),
                        diff: arg_bool(&args, "diff"),
                    },
                    approval_of(&args),
                )
                .await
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
            rpc_ok(id, json!({"content": content, "isError": false}))
        }
        Err(e) => rpc_ok(id, tool_error(&e)),
    }
}
