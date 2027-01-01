//! CLI 契约实现（`docs/spec-s0-s1.md`）。
//!
//! ```text
//! reticle --version
//! reticle serve [--port 8787] [--token <t>]
//! reticle doctor
//! reticle open <url> [--space default] [--json]
//! reticle title [--space default]
//! reticle url   [--space default]
//! reticle snapshot [--space default] [--format text|json] [--scope page|viewport] [--diff]
//! reticle click <ref|@ref|ref=N|selector|text=…|xpath=…> [--space default] [--diff]
//! reticle type <ref|selector> <text> [--space default] [--diff]
//! reticle press <Key> [--space default] [--diff]
//! reticle scroll <up|down|top|bottom|N> [--space default] [--diff]
//! reticle screenshot [--space default] [-o path.png]
//! reticle evaluate <expression>     # S1 附加：供验收脚本断言页面状态
//! reticle hover <target> | dblclick <target>
//! reticle drag <from> <to>
//! reticle select <target> <value>
//! reticle upload <target> <file>...
//! reticle dialog accept|dismiss
//! reticle fetch <url> [--method GET|POST] [--body <str>] [--header "K: V"]...
//! reticle wait-for [--selector S | --text T | --fn EXPR | --url SUBSTR] [--timeout-ms N]
//! reticle script [--file ops.json]  # 从 stdin / 文件读 op 数组，按顺序执行
//! ```

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use reticle_core::agent::{self};
use reticle_core::error::{AbError, Result};
use reticle_core::kernel::detect;
use reticle_core::paths;
use reticle_core::space::{Session, SpaceState};
mod connect;
mod cookies;
mod doctor;
mod flow;
mod flow_report;
mod gui;
mod observe;
mod profile;
mod space;
mod webmcp;
use serde_json::{json, Value};

mod style;
pub(crate) use style::*;
mod args;
mod args_cmd;
pub use args::*;
mod actions;
pub use actions::*;
mod ctx;
pub use ctx::*;
mod dispatch;
pub use dispatch::*;
mod commands;
mod commands2;
mod script_cmd;
mod serve;
pub(crate) use script_cmd::*;
mod bench;
mod engine;
pub(crate) use engine::{apply_engine_opts, engine_cmd};
mod engine_bridge;
mod misc_opts;
mod net_opts;
pub(crate) use net_opts::env_flag;
mod batch;
pub(crate) use batch::batch_cmd;
mod win_shield;
pub(crate) use engine_bridge::*;
mod mcp_cmd;
mod space_extra;
pub(crate) use space_extra::*;
mod cookies_cmd;
pub(crate) use cookies_cmd::*;

/// `network --failed` 的判定：被取消的请求（`canceled:true`）不算失败，
/// 哪怕记录里还带着 `error`（导航 / window.stop() / AbortController 都会取消）。
pub(crate) fn network_is_failed(e: &Value) -> bool {
    if e.get("canceled").and_then(Value::as_bool) == Some(true) {
        return false;
    }
    e.get("error").is_some()
        || e.get("status")
            .and_then(Value::as_u64)
            .is_some_and(|s| s >= 400)
}

#[cfg(test)]
mod network_filter_tests {
    use super::network_is_failed;
    use serde_json::json;

    #[test]
    fn canceled_request_is_not_failed_even_with_error() {
        let e = json!({"url": "http://x/slow", "error": "net::ERR_ABORTED", "canceled": true});
        assert!(!network_is_failed(&e));
    }

    #[test]
    fn real_errors_and_4xx_still_failed() {
        assert!(network_is_failed(
            &json!({"error": "net::ERR_NAME_NOT_RESOLVED"})
        ));
        assert!(network_is_failed(&json!({"status": 500})));
        assert!(network_is_failed(&json!({"status": 404})));
        assert!(!network_is_failed(&json!({"status": 200})));
    }

    #[test]
    fn canceled_false_with_error_still_failed() {
        let e = json!({"error": "net::ERR_CONNECTION_REFUSED", "canceled": false});
        assert!(network_is_failed(&e));
    }
}

// ---------------------------------------------------------------------------
// 0.7.0：flow —— 轻录放（validate / run）
// ---------------------------------------------------------------------------
