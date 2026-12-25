//! Agent 操作层：CLI、serve、MCP 共用的**唯一**命令实现。
//!
//! 0.5.1 起这里只留三样东西：
//! - [`cmd`]：所有动作/读取的唯一实现（`Op` + [`cmd::exec`]），CLI `--json` 与
//!   MCP `structuredContent` 的字段一致性由「同一份代码」保证，不再靠两边对齐；
//! - [`Policy`]：域名 allowlist / 危险动作策略；
//! - [`Ctx`]：极少数仍需要「自建会话」的调用方（WebMCP 读端）。
//!
//! 历史上这里还有一套 12 个工具的重复实现（0.5.0 及以前 MCP 走的路径），
//! 它和 `cmd` 已经漂移出 5 处行为差异（iframe refs、spaces 字段、approve:gui、
//! click 的 danger 字段、重复 guard），0.5.1 全部删除，MCP 改为
//! `SessionPool` + [`cmd::exec`]（见 `reticle-cli/src/mcp.rs`）。

pub mod cmd;
pub mod policy;

use crate::error::Result;
use crate::kernel::LaunchOptions;
use crate::space::Session;

pub use policy::Policy;

/// `wait_for` 的目标：选择器出现、页面文本出现、JS 表达式为真、或 URL 包含某段。
#[derive(Debug, Clone)]
pub enum WaitTarget {
    Selector(String),
    Text(String),
    /// `--fn`：每轮求值一次这个 JS 表达式，为真即返回
    Function(String),
    /// `--url`：等 `location.href` 包含这个串
    Url(String),
}

/// 操作上下文：目标 Space + 启动参数 + 安全策略。
///
/// 只在没有会话池的场合使用（WebMCP 读端）；MCP / serve / CLI 命令都直接走
/// [`cmd::exec`] + 会话池。
#[derive(Debug, Clone)]
pub struct Ctx {
    pub space: String,
    pub launch: LaunchOptions,
    pub policy: Policy,
}

impl Ctx {
    pub fn new(space: impl Into<String>, launch: LaunchOptions, policy: Policy) -> Self {
        Self {
            space: space.into(),
            launch,
            policy,
        }
    }

    pub(crate) async fn session(&self) -> Result<Session> {
        Session::open(&self.space, &self.launch).await
    }
}
