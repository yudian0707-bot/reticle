use super::*;
use reticle_core::error::{AbError, Result};
use serde_json::{json, Value};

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

/// `full` 档在 20 工具之外追加的 6 个（0.6.0 四个 + 0.9.0 的 read + 0.10.0 的 emulate）。
pub const FULL_TOOL_NAMES: [&str; 6] = [
    "tab",
    "observe_query",
    "webmcp",
    "highlight",
    "read",
    "emulate",
];

/// 只有 `--allow-attach` 才注册（会接管用户已在运行的浏览器，安全边界必须显式打开）。
pub const ATTACH_TOOL_NAME: &str = "connect";

/// 工具档位：`core` = 0.5 的 20 个；`full` = 26 个（默认）。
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
pub(crate) fn with_observe(mut tool: Value) -> Value {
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
pub(crate) fn extra_tools() -> Vec<Value> {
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
            "name": "emulate",
            "description": "设备与媒体偏好模拟：preset（desktop/mobile/tablet/iphone/android）+ viewport/dpr/color-scheme/reduced-motion/ua/touch/reset",
            "inputSchema": schema(&format!(
                r#""type": "object", "properties": {{"device": {{"type": "string", "enum": ["desktop", "mobile", "tablet", "iphone", "android"]}}, "viewport": {{"type": "string", "description": "WxH，如 1280x720"}}, "dpr": {{"type": "number", "minimum": 0.5, "maximum": 4.0}}, "color_scheme": {{"type": "string", "enum": ["dark", "light", "no-preference"]}}, "reduced_motion": {{"type": "string", "enum": ["reduce", "no-preference"]}}, "ua": {{"type": "string"}}, "touch": {{"type": "boolean", "default": false}}, "reset": {{"type": "boolean", "default": false}}, {SPACE_PROP}}}, "additionalProperties": false"#
            )),
        }),
        json!({
            "name": "read",
            "description": "抽取页面正文为干净 Markdown（isolated world；自动挑 <article>/<main> 或最密文本容器，过滤导航/脚本/隐藏元素）",
            "inputSchema": schema(&format!(
                r#""type": "object", "properties": {{"root": {{"type": "string", "description": "可选：只抽这个 ref / CSS 选择器子树"}}, "max_chars": {{"type": "integer", "minimum": 200, "default": 12000, "description": "最多返回字符数"}}, {SPACE_PROP}}}, "additionalProperties": false"#
            )),
            "outputSchema": json!({
                "type": "object",
                "properties": {
                    "ok": {"type": "boolean"},
                    "space": {"type": "string"},
                    "title": {"type": "string"},
                    "url": {"type": "string"},
                    "markdown": {"type": "string"},
                    "content": {"type": "string"},
                    "truncated": {"type": "boolean"},
                    "total_chars": {"type": "integer"},
                    "container": {"type": "string"}
                },
                "required": ["ok", "markdown"]
            }),
        }),
        json!({
            "name": "highlight",
            "description": "高亮一个元素（调试/演示；ref 或 CSS）",
            "inputSchema": schema(&format!(
                r#""type": "object", "properties": {{"target": {{"type": "string"}}, "duration_ms": {{"type": "integer", "minimum": 50, "maximum": 10000, "default": 1200}}, {SPACE_PROP}}}, "required": ["target"], "additionalProperties": false"#
            )),
        }),
    ]
}

/// `--allow-attach` 时才注册的第 27 个工具（26 + connect）。
pub(crate) fn attach_tool() -> Value {
    json!({
        "name": ATTACH_TOOL_NAME,
        "description": "接管一个已在运行的浏览器（端口 / host:port / ws://…）；默认不注册，需 --allow-attach",
        "inputSchema": schema(&format!(
            r#""type": "object", "properties": {{"target": {{"type": "string", "description": "端口 9222 / host:port / ws://…/devtools/browser/…"}}, "auto": {{"type": "boolean", "default": false}}, "pin_tab": {{"type": "string"}}, {SPACE_PROP}}}, "additionalProperties": false"#
        )),
    })
}
