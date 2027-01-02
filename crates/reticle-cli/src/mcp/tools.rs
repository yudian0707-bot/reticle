use super::*;
use reticle_core::error::{AbError, Result};
use serde_json::{json, Value};

/// `minimal` 档的 3 个工具（<550 tokens，节省 >90% context）。
pub const MINIMAL_TOOL_NAMES: [&str; 3] = ["run", "snapshot", "read"];

/// `slim` 档（0.11.0 默认）的 12 个精简工具（~1,500 tokens，较 0.10 降 ~70%）。
pub const SLIM_TOOL_NAMES: [&str; 12] = [
    "open",
    "snapshot",
    "read",
    "click",
    "type",
    "press",
    "scroll",
    "wait_for",
    "screenshot",
    "evaluate",
    "tab",
    "script",
];

/// `core` 档：0.5 经典的 20 个工具。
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

/// `full` 档在 20 工具之外追加的 6 个（0.6.0 四个 + 0.9.0 的 read + 0.10.0 的 emulate）。
pub const FULL_TOOL_NAMES: [&str; 6] = [
    "tab",
    "observe_query",
    "webmcp",
    "highlight",
    "read",
    "emulate",
];

/// 只有 `--allow-attach` 才注册（接管用户已在运行的浏览器，安全边界必须显式打开）。
pub const ATTACH_TOOL_NAME: &str = "connect";

/// 工具档位：`minimal`(3) | `slim`(12, 默认) | `core`(20) | `full`(26)。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ToolsTier {
    Minimal,
    #[default]
    Slim,
    Core,
    Full,
}

impl ToolsTier {
    pub fn parse(raw: &str) -> Result<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "minimal" | "min" => Ok(Self::Minimal),
            "slim" | "" => Ok(Self::Slim),
            "core" => Ok(Self::Core),
            "full" => Ok(Self::Full),
            other => Err(AbError::BadArg(format!(
                "--tools 只支持 minimal | slim | core | full，收到: {other}"
            ))),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Minimal => "minimal",
            Self::Slim => "slim",
            Self::Core => "core",
            Self::Full => "full",
        }
    }

    /// 检查当前档位（+ `--allow-attach`）是否允许调用 `name`。
    pub fn allows(self, name: &str, allow_attach: bool) -> bool {
        if name == ATTACH_TOOL_NAME {
            return allow_attach;
        }
        match self {
            Self::Minimal => MINIMAL_TOOL_NAMES.contains(&name),
            Self::Slim => SLIM_TOOL_NAMES.contains(&name),
            Self::Core => TOOL_NAMES.contains(&name),
            Self::Full => TOOL_NAMES.contains(&name) || FULL_TOOL_NAMES.contains(&name),
        }
    }
}

/// MCP server 的工具表 / 安全边界选项。
#[derive(Debug, Clone, Copy, Default)]
pub struct McpOptions {
    pub tools: ToolsTier,
    pub allow_attach: bool,
}

/// 只给动作型工具补可选 `observe` 参数（只读/查询工具不浪费 schema token）。
pub(crate) fn with_observe(mut tool: Value) -> Value {
    let name = tool.get("name").and_then(Value::as_str).unwrap_or_default();
    let skip = matches!(
        name,
        "snapshot"
            | "read"
            | "screenshot"
            | "tabs"
            | "spaces"
            | "wait_for"
            | "observe_query"
            | "highlight"
            | "emulate"
            | "connect"
    );
    if skip {
        return tool;
    }
    if let Some(props) = tool.pointer_mut("/inputSchema/properties") {
        if let Some(obj) = props.as_object_mut() {
            obj.insert(
                "observe".to_string(),
                json!({"type": "boolean", "default": false}),
            );
        }
    }
    tool
}

/// `minimal` 档的通用动作入口工具（单 op 或 ops 批量）。
pub(crate) fn run_tool_def() -> Value {
    json!({
        "name": "run",
        "description": "Execute a browser op or batch ops (open/click/dblclick/hover/type/press/scroll/select/upload/wait-for/evaluate/screenshot/tab/spaces/emulate/links/extract/fetch/dialog/back/forward/reload/pdf/assert-*)",
        "inputSchema": schema(&format!(
            r#""type":"object","properties":{{"op":{{"type":"string","description":"Op name; pass params as sibling keys or in args"}},"args":{{"type":"object"}},"ops":{{"type":"array","items":{{"type":"object"}}}},"approve":{{"type":["boolean","string"],"enum":[true,false,"gui"],"default":false}},{SPACE_PROP}}},"additionalProperties":true"#
        )),
    })
}

/// `full` / `slim` 追加的工具定义。
pub(crate) fn extra_tools() -> Vec<Value> {
    vec![
        json!({
            "name": "tab",
            "description": "Manage tabs: list, new [url], switch <target>, close [target]",
            "inputSchema": schema(&format!(
                r#""type":"object","properties":{{"action":{{"type":"string","enum":["list","new","switch","close"],"default":"list"}},"target":{{"type":"string"}},"url":{{"type":"string"}},{SPACE_PROP}}},"additionalProperties":false"#
            )),
        }),
        json!({
            "name": "observe_query",
            "description": "Query buffered network/console/error events",
            "inputSchema": schema(&format!(
                r#""type":"object","properties":{{"kind":{{"type":"string","enum":["network","console","errors"],"default":"network"}},"failed_only":{{"type":"boolean","default":false}},"level":{{"type":"string"}},"limit":{{"type":"integer","minimum":1,"default":50}},"clear":{{"type":"boolean","default":false}},{SPACE_PROP}}},"additionalProperties":false"#
            )),
        }),
        json!({
            "name": "webmcp",
            "description": "List or invoke page WebMCP tools (dangerous tools require approve)",
            "inputSchema": schema(&format!(
                r#""type":"object","properties":{{"action":{{"type":"string","enum":["list","invoke"],"default":"list"}},"name":{{"type":"string"}},"args":{{"type":"object","default":{{}}}},"allow_cross_origin":{{"type":"boolean","default":false}},"approve":{{"type":"boolean","default":false}},{SPACE_PROP}}},"additionalProperties":false"#
            )),
        }),
        json!({
            "name": "emulate",
            "description": "Emulate device preset, viewport, DPR, color scheme, UA, or touch",
            "inputSchema": schema(&format!(
                r#""type":"object","properties":{{"device":{{"type":"string","enum":["desktop","mobile","tablet","iphone","android"]}},"viewport":{{"type":"string"}},"dpr":{{"type":"number","minimum":0.5,"maximum":4.0}},"color_scheme":{{"type":"string","enum":["dark","light","no-preference"]}},"reduced_motion":{{"type":"string","enum":["reduce","no-preference"]}},"ua":{{"type":"string"}},"touch":{{"type":"boolean","default":false}},"reset":{{"type":"boolean","default":false}},{SPACE_PROP}}},"additionalProperties":false"#
            )),
        }),
        json!({
            "name": "read",
            "description": "Extract main page content as clean Markdown",
            "inputSchema": schema(&format!(
                r#""type":"object","properties":{{"root":{{"type":"string"}},"max_chars":{{"type":"integer","minimum":200,"default":12000}},{SPACE_PROP}}},"additionalProperties":false"#
            )),
        }),
        json!({
            "name": "highlight",
            "description": "Highlight an element via CDP overlay",
            "inputSchema": schema(&format!(
                r#""type":"object","properties":{{"target":{{"type":"string"}},"duration_ms":{{"type":"integer","minimum":50,"maximum":10000,"default":1200}},{SPACE_PROP}}},"required":["target"],"additionalProperties":false"#
            )),
        }),
    ]
}

/// `--allow-attach` 时注册的接管工具。
pub(crate) fn attach_tool() -> Value {
    json!({
        "name": ATTACH_TOOL_NAME,
        "description": "Attach to a running browser (port / host:port / ws://); requires --allow-attach",
        "inputSchema": schema(&format!(
            r#""type":"object","properties":{{"target":{{"type":"string"}},"auto":{{"type":"boolean","default":false}},"pin_tab":{{"type":"string"}},"tab_group":{{"type":"string"}},"tab_group_color":{{"type":"string","enum":["grey","blue","red","yellow","green","pink","purple","cyan","orange"]}},{SPACE_PROP}}},"additionalProperties":false"#
        )),
    })
}
