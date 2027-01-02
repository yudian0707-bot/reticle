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

use base64::Engine as _;
use serde_json::{json, Value};

use reticle_core::error::Result;
mod schema;
pub(crate) use schema::*;
mod validate;
pub(crate) use validate::*;

mod tools;
pub(crate) use tools::*;
mod state;
pub(crate) use state::*;
mod stdio;
pub(crate) use stdio::*;
mod fast;
pub(crate) use fast::*;
mod rpc;
pub(crate) use rpc::*;
mod args;
pub(crate) use args::*;
mod gate;
pub(crate) use gate::*;
mod dispatch;
pub(crate) use dispatch::*;
mod tool_impl;
pub(crate) use tool_impl::*;
mod shots;
pub(crate) use shots::*;
mod http;
pub(crate) use http::*;
mod http_util;
pub(crate) use http_util::*;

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
    fn validate_tools_passes_for_all_tiers() {
        // `mcp --validate` 的同一份逻辑进 cargo test：三档数量 + 全 schema 校验。
        assert_eq!(super::validate_tools().expect("validate 不应报错"), 0);
    }

    #[test]
    fn every_tool_has_annotations_and_output_schema() {
        let slim = tools(&McpOptions::default());
        assert_eq!(slim.len(), SLIM_TOOL_NAMES.len());
        let slim_chars = serde_json::to_string(&slim).unwrap().len();
        assert!(
            slim_chars < 7_500,
            "slim tier schema should stay under 7.5k chars (v0.10 was 20,441), got {slim_chars}"
        );
        let minimal = tools(&McpOptions {
            tools: ToolsTier::Minimal,
            allow_attach: false,
        });
        assert_eq!(minimal.len(), MINIMAL_TOOL_NAMES.len());
        let min_chars = serde_json::to_string(&minimal).unwrap().len();
        assert!(
            min_chars < 2_400,
            "minimal tier schema should stay under 2.4k chars, got {min_chars}"
        );
        let full = tools(&McpOptions {
            tools: ToolsTier::Full,
            allow_attach: false,
        });
        assert_eq!(full.len(), TOOL_NAMES.len() + FULL_TOOL_NAMES.len());
        for tool in full.iter().chain(minimal.iter()) {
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
            assert!(
                tool["inputSchema"].get("$schema").is_none(),
                "{name} 不应重复携带 $schema URL"
            );
        }
    }

    #[test]
    fn read_only_flags_match_expectations() {
        let list = tools(&McpOptions {
            tools: ToolsTier::Full,
            allow_attach: false,
        });
        let get = |n: &str| {
            list.iter()
                .find(|t| t["name"] == n)
                .cloned()
                .unwrap_or_else(|| panic!("缺工具 {n}"))
        };
        assert_eq!(get("snapshot")["annotations"]["readOnlyHint"], json!(true));
        assert_eq!(get("spaces")["annotations"]["readOnlyHint"], json!(true));
        assert_eq!(get("read")["annotations"]["readOnlyHint"], json!(true));
        assert_eq!(
            get("observe_query")["annotations"]["readOnlyHint"],
            json!(true)
        );
        assert_eq!(
            get("observe_query")["annotations"]["destructiveHint"],
            json!(false)
        );
        assert_eq!(get("highlight")["annotations"]["readOnlyHint"], json!(true));
        assert_eq!(get("click")["annotations"]["readOnlyHint"], json!(false));
        assert_eq!(get("click")["annotations"]["destructiveHint"], json!(true));
        assert_eq!(get("open")["annotations"]["openWorldHint"], json!(true));
        // 只读工具不注入 observe 字段
        assert!(get("snapshot")["inputSchema"]["properties"]
            .get("observe")
            .is_none());
        assert!(get("click")["inputSchema"]["properties"]
            .get("observe")
            .is_some());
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
