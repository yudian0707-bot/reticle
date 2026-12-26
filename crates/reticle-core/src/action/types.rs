use crate::error::{AbError, Result};

/// 点击结果。
#[derive(Debug, Clone)]
pub struct ClickOutcome {
    /// `mouse`（真实坐标点击）或 `dom`（DOM click 回退）
    pub mode: &'static str,
    /// 元素标签名
    pub tag: String,
    /// 元素可见名字
    pub name: String,
    /// 是否被安全闸门判定为危险动作（已 `--approve` 才会真正点下去）
    pub danger: bool,
    /// 危险原因（`danger=false` 时为空）
    pub danger_reason: String,
}

/// 危险动作的审批方式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Approval {
    /// 不审批：危险动作直接拒绝（退出码 5）
    Deny,
    /// 调用方已显式确认（CLI `--approve` / MCP `"approve": true`）
    Auto,
    /// 等 GUI 里的人点「批准/拒绝」；GUI 不在线或超时都按拒绝处理
    Gui,
}

impl Approval {
    /// `--approve` 的取值：`false` → Deny，`true` → Auto，`gui` → Gui。
    pub fn from_flag(raw: &str) -> Result<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "" | "false" | "no" | "0" => Ok(Approval::Deny),
            "true" | "yes" | "1" => Ok(Approval::Auto),
            "gui" => Ok(Approval::Gui),
            other => Err(AbError::BadArg(format!(
                "--approve 只接受 true / false / gui，收到: {other}"
            ))),
        }
    }
}
