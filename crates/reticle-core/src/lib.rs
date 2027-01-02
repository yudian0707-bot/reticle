//! reticle 内核层。
//!
//! 分层（对应 PLAN.md 的 L0-L3）：
//! - [`kernel`]：受控内核（Chrome/Edge）探测、端口分配、独立 user-data-dir 启动、崩溃重启
//! - [`cdp`]：自写 CDP 客户端（tokio-tungstenite + serde_json，id 关联 + sessionId）
//! - [`control`]：GUI 与 agent 之间的审批通道（文件目录，跨进程）
//! - [`space`]：Space 生命周期与进程信息落盘（CLI 退出后浏览器继续存活）
//! - [`snapshot`]：注入脚本 + ref 表 + 紧凑文本（S1 为简版，S2 扩展）
//! - [`action`]：click / type / press / scroll / wait
//! - [`stability`]：页面稳定判定（DOM 静默）+ 「可能不是最终形态」的显式告知

pub mod action;
pub mod agent;
pub mod attach;
pub mod cdp;
pub mod control;
#[cfg(feature = "cookies")]
pub mod cookie;
pub mod diff;
pub mod error;
pub mod events;
pub mod flow;
pub mod kernel;
pub mod lock;
pub mod logging;
pub mod net;
pub mod observe;
pub mod paths;
pub mod pause;
pub mod platform;
pub mod proc;
pub mod profile;
pub mod reaper;
pub mod snapshot;
pub mod space;
pub mod stability;
pub mod url;
pub mod watchdog;
pub mod webmcp;

pub use error::{AbError, Result};

/// 与 `Cargo.toml` 保持一致的版本号。
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
