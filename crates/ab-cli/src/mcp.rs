//! MCP server（stdio，JSON-RPC 2.0）：把 12 个 agent 操作暴露给 MCP 客户端。
//!
//! 协议要点（MCP 2024-11-05 / 2025-03 的 stdio 传输）：
//! * stdin/stdout 一行一条 JSON；**stdout 只能有协议消息**，日志全部走 stderr；
//! * `initialize` → `tools/list` → `tools/call`；通知（`notifications/*`）不回包；
//! * 工具错误不返回 JSON-RPC error，而是 `result.isError = true` + 文本内容，
//!   这样客户端能把「被安全闸门拒绝」当成模型可读的观察；
//! * 每个工具都接受可选 `space` 覆盖 server 的默认 Space。
//!
//! 工具实现全部调用 [`ab_core::agent`]，与 CLI 走同一底座。

use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

use ab_core::action::Approval;
use ab_core::agent::{self, Policy};
use ab_core::error::{AbError, Result};
use ab_core::kernel::LaunchOptions;
use ab_core::snapshot::Scope;

/// 12 个工具的名字（验收按这个集合比对）。
pub const TOOL_NAMES: [&str; 12] = [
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
            "description": "点击元素（ref / CSS / role= / href=）。付款、删除、会提交表单的动作需要 approve=true",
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
            "description": "等待选择器出现或页面文本出现；超时报元素未找到",
            "inputSchema": schema(&format!(
                r#""type": "object", "properties": {{"selector": {{"type": "string"}}, "text": {{"type": "string"}}, "timeout_ms": {{"type": "integer", "minimum": 1, "default": 10000}}, {SPACE_PROP}}}, "oneOf": [{{"required": ["selector"]}}, {{"required": ["text"]}}], "additionalProperties": false"#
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
    println!("agent-browser MCP tools（{} 个）", tools.len());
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

/// `mcp --validate`：用 jsonschema 校验每个工具的 inputSchema，并核对 12 个名字。
pub fn validate_tools() -> Result<u8> {
    let tools = tools();
    let mut failures = 0usize;
    if tools.len() != TOOL_NAMES.len() {
        eprintln!("工具数量 {} != 12", tools.len());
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
        println!("结果: 12/12 工具 schema 通过 jsonschema 校验");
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
                    "serverInfo": {"name": "agent-browser", "version": ab_core::VERSION},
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
                let approval = match args.get("approve") {
                    Some(Value::Bool(true)) => Approval::Auto,
                    Some(Value::String(s)) if s.eq_ignore_ascii_case("gui") => Approval::Gui,
                    _ => Approval::Deny,
                };
                agent::click(&ctx, target, arg_bool(&args, "diff"), approval).await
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
            let target = match (arg_str(&args, "selector"), arg_str(&args, "text")) {
                (Some(sel), None) => agent::WaitTarget::Selector(sel.to_string()),
                (None, Some(text)) => agent::WaitTarget::Text(text.to_string()),
                _ => {
                    return rpc_ok(
                        id,
                        tool_error(&AbError::BadArg(
                            "wait_for 需要 selector 或 text（二选一）".to_string(),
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
