use super::*;
use reticle_core::agent::Policy;
use reticle_core::error::Result;
use reticle_core::kernel::LaunchOptions;
use reticle_core::space::SessionPool;
use serde_json::Value;
use std::sync::Arc;

/// MCP server 的运行态：默认 Space + 安全策略 + 会话池。
///
/// serve（stdio）/ `mcp --http` 共用同一份执行路径：`SessionPool` + `cmd::exec`。
pub(crate) struct McpState {
    pub(crate) space: String,
    pub(crate) policy: Policy,
    pub(crate) pool: Arc<SessionPool>,
    pub(crate) opts: McpOptions,
}

impl McpState {
    pub(crate) fn new(
        space: String,
        launch: LaunchOptions,
        policy: Policy,
        opts: McpOptions,
    ) -> Arc<Self> {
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
pub(crate) fn id_key(id: &Value) -> String {
    match id {
        Value::String(s) => format!("s:{s}"),
        Value::Number(n) => format!("n:{n}"),
        other => format!("j:{other}"),
    }
}

pub(crate) async fn write_json(
    out: &Arc<tokio::sync::Mutex<tokio::io::Stdout>>,
    value: &Value,
) -> Result<()> {
    let mut guard = out.lock().await;
    write_line(&mut *guard, value).await
}
