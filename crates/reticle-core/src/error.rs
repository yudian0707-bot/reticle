//! 统一错误类型。退出码遵循 `docs/spec-s0-s1.md`：
//! 1 通用错误，2 参数错误，3 内核不可用，4 元素未找到。

/// crate 内统一使用的 Result。
pub type Result<T> = std::result::Result<T, AbError>;

/// reticle 的错误集合。
#[derive(Debug, thiserror::Error)]
pub enum AbError {
    /// 命令行参数不合法（退出码 2）
    #[error("参数错误: {0}")]
    BadArg(String),
    /// 内核不可用：探测不到、启动失败、CDP 不可达（退出码 3）
    #[error("内核不可用: {0}")]
    Kernel(String),
    /// 元素未找到（退出码 4）
    #[error("元素未找到: {0}")]
    ElementNotFound(String),
    /// 安全闸门拒绝（退出码 5）：域名不在 allowlist，或危险动作未 `--approve`
    #[error("安全闸门拒绝: {0}")]
    Policy(String),
    /// attached Space 钉住的标签页已不存在（被关闭/崩溃）（退出码 1，kind=tab_gone）
    #[error("标签页已关闭: {0}")]
    TabGone(String),
    /// 标签页被锁住：被别的 attached Space 用 `--pin-tab` 占用，或渲染进程被阻塞（退出码 1，kind=tab_locked）
    #[error("标签页被锁定: {0}")]
    TabLocked(String),
    /// Chrome 144+ 远程调试授权确认框等待超时（退出码 3，kind=consent_timeout）
    #[error("远程调试授权超时: {0}")]
    Consent(String),
    /// Chrome 144+ 远程调试授权被拒绝（退出码 3，kind=consent_denied）
    #[error("远程调试授权被拒绝: {0}")]
    ConsentDenied(String),
    /// CDP 协议层错误（退出码 1）
    #[error("CDP 错误: {0}")]
    Cdp(String),
    /// 文件/进程等 IO 错误（退出码 1）
    #[error("IO 错误: {0}")]
    Io(#[from] std::io::Error),
    /// JSON 编解码错误（退出码 1）
    #[error("JSON 错误: {0}")]
    Json(#[from] serde_json::Error),
    /// 人工接管（GUI 暂停 Agent）期间动作等待超时（退出码 1，kind=paused_by_human）
    #[error("已被人工接管（暂停 Agent）: {0}")]
    Paused(String),
    /// 其他错误（退出码 1）
    #[error("{0}")]
    Other(String),
    /// 远端（常驻 serve）报回来的命令错误：保留原始 kind / 退出码 / 文案，
    /// 让 CLI 的错误输出与直连路径逐字段一致。
    #[error("{message}")]
    Remote {
        /// 原始错误类型标签
        kind: &'static str,
        /// 原始错误文案（已含前缀）
        message: String,
        /// 原始退出码
        exit: i32,
    },
}

impl AbError {
    /// 从 `kind` 标签还原远端命令错误（保留 kind / 退出码 / 文案）。
    pub fn from_kind(kind: &str, message: impl Into<String>) -> Self {
        let (kind, exit) = match kind {
            "bad_arg" => ("bad_arg", 2),
            "kernel_unavailable" => ("kernel_unavailable", 3),
            "element_not_found" => ("element_not_found", 4),
            "blocked" => ("blocked", 5),
            "tab_gone" => ("tab_gone", 1),
            "tab_locked" => ("tab_locked", 1),
            "paused_by_human" => ("paused_by_human", 1),
            "consent_timeout" => ("consent_timeout", 3),
            "consent_denied" => ("consent_denied", 3),
            "cdp" => ("cdp", 1),
            "io" => ("io", 1),
            "json" => ("json", 1),
            _ => ("error", 1),
        };
        AbError::Remote {
            kind,
            message: message.into(),
            exit,
        }
    }

    /// 该错误对应的进程退出码。
    pub fn exit_code(&self) -> i32 {
        match self {
            AbError::BadArg(_) => 2,
            AbError::Kernel(_) => 3,
            AbError::ElementNotFound(_) => 4,
            AbError::Policy(_) => 5,
            AbError::Consent(_) | AbError::ConsentDenied(_) => 3,
            AbError::Remote { exit, .. } => *exit,
            _ => 1,
        }
    }

    /// 稳定错误类型标签，供 `--json` 输出使用。
    pub fn kind(&self) -> &'static str {
        match self {
            AbError::BadArg(_) => "bad_arg",
            AbError::Kernel(_) => "kernel_unavailable",
            AbError::ElementNotFound(_) => "element_not_found",
            AbError::Policy(_) => "blocked",
            AbError::TabGone(_) => "tab_gone",
            AbError::TabLocked(_) => "tab_locked",
            AbError::Consent(_) => "consent_timeout",
            AbError::ConsentDenied(_) => "consent_denied",
            AbError::Cdp(_) => "cdp",
            AbError::Io(_) => "io",
            AbError::Json(_) => "json",
            AbError::Paused(_) => "paused_by_human",
            AbError::Other(_) => "error",
            AbError::Remote { kind, .. } => kind,
        }
    }

    /// 稳定机器错误码（0.11.0）：对过期/未知 ref 细分为 `stale_ref`（对标 agent-browser / OpenCLI），
    /// 其余与 [`kind`] 一致。
    pub fn code(&self) -> &'static str {
        match self {
            AbError::ElementNotFound(msg)
                if msg.contains("ref-stale")
                    || msg.contains("ref-unknown")
                    || msg.contains("stale_ref") =>
            {
                "stale_ref"
            }
            AbError::Remote { kind, message, .. }
                if *kind == "element_not_found"
                    && (message.contains("ref-stale")
                        || message.contains("ref-unknown")
                        || message.contains("stale_ref")) =>
            {
                "stale_ref"
            }
            _ => self.kind(),
        }
    }

    /// 用户可见的一句话：把嵌套前缀折平（`内核不可用: CDP 错误: …` → `内核不可用: …`）。
    pub fn user_message(&self) -> String {
        const PREFIXES: [&str; 9] = [
            "参数错误: ",
            "内核不可用: ",
            "元素未找到: ",
            "安全闸门拒绝: ",
            "标签页已关闭: ",
            "标签页被锁定: ",
            "CDP 错误: ",
            "IO 错误: ",
            "JSON 错误: ",
        ];
        let text = self.to_string();
        for head in PREFIXES {
            if let Some(rest) = text.strip_prefix(head) {
                let mut inner = rest;
                loop {
                    let before = inner;
                    for p in PREFIXES {
                        if let Some(r) = inner.strip_prefix(p) {
                            inner = r;
                        }
                    }
                    if inner == before {
                        break;
                    }
                }
                return format!("{head}{inner}");
            }
        }
        text
    }

    /// 「下一步建议」：按 kind 给一条可执行建议（没有就给 None）。
    pub fn advice(&self) -> Option<&'static str> {
        match self.kind() {
            "kernel_unavailable" => Some(
                "先跑 `reticle doctor` 看内核/数据目录；仍失败时 `reticle space close <name> --purge` 后重试",
            ),
            "element_not_found" => Some(
                "页面可能已变化：重新 `reticle snapshot` 拿新 ref；或先用 `reticle tabs` 确认标签页",
            ),
            "blocked" => Some(
                "确认动作安全后加 `--approve true`；或 `--approve gui` 让 GUI 里人工批准",
            ),
            "tab_gone" => Some("`reticle tabs` 看现有标签页，或重新 `open`"),
            "tab_locked" => Some("该标签页被别的 Space 钉住：换一个 target，或等它释放"),
            "consent_timeout" | "consent_denied" => Some(
                "在浏览器弹窗里点允许；长期免弹框用 `reticle profile launch <name>`",
            ),
            "paused_by_human" => Some("在 GUI 顶栏点『交还 Agent』后重试"),
            "cdp" => Some("重试一次；持续失败跑 `reticle doctor`（可能是页面已导航或内核无响应）"),
            "bad_arg" => Some("跑 `reticle --help` 或 `reticle <命令> --help` 看参数"),
            _ => None,
        }
    }

    /// 快捷构造通用错误。
    pub fn other(msg: impl Into<String>) -> Self {
        AbError::Other(msg.into())
    }

    /// 快捷构造 CDP 错误。
    pub fn cdp(msg: impl Into<String>) -> Self {
        AbError::Cdp(msg.into())
    }

    /// 快捷构造内核错误。
    pub fn kernel(msg: impl Into<String>) -> Self {
        AbError::Kernel(msg.into())
    }
}

#[cfg(test)]
mod code_tests {
    use super::AbError;

    #[test]
    fn stale_ref_gets_dedicated_machine_code() {
        let e = AbError::ElementNotFound("click ref=1 失败: ref-unknown (unknown ref @1)".into());
        assert_eq!(e.kind(), "element_not_found");
        assert_eq!(e.code(), "stale_ref");
        let e2 = AbError::ElementNotFound("找不到 #missing".into());
        assert_eq!(e2.code(), "element_not_found");
    }
}
