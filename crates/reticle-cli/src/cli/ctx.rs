use super::space::*;
use super::*;
use reticle_core::action::{self};
use reticle_core::agent::Policy;
use reticle_core::error::Result;
use reticle_core::kernel::LaunchOptions;
use reticle_core::space::Session;
use serde_json::Value;

/// 渲染上下文：全局参数 + 内核启动选项。
pub(crate) struct Ctx {
    pub(crate) space: String,
    pub(crate) json: bool,
    pub(crate) launch: LaunchOptions,
    pub(crate) policy: Policy,
    pub(crate) approve: action::Approval,
    /// `--approve` 的原始值（转发给 serve 时原样带上）
    pub(crate) approve_raw: Option<String>,
    /// `--direct`：强制直连
    pub(crate) direct: bool,
    pub(crate) target_file: Option<std::path::PathBuf>,
}

impl Ctx {
    /// 输出单行 JSON。
    pub(crate) fn emit_json(&self, value: &Value) {
        match serde_json::to_string(value) {
            Ok(text) => println!("{text}"),
            Err(e) => eprintln!("序列化输出失败: {e}"),
        }
    }

    /// `--json` 时输出 JSON，否则输出人类可读文本。
    pub(crate) fn emit(&self, value: Value, human: impl AsRef<str>) {
        if self.json {
            self.emit_json(&value);
        } else {
            println!("{}", human.as_ref().trim_end());
        }
    }

    /// 打开（必要时自动拉起）Space 会话。
    pub(crate) async fn session(&self) -> Result<Session> {
        Session::open(&self.space, &self.launch).await
    }

    /// 读 UTF-8 文件参数：去 BOM、去末尾单个换行（`@file` 与 `--target-file` 共用）。
    pub(crate) fn read_utf8_arg(path: &std::path::Path) -> Result<String> {
        let bytes = std::fs::read(path).map_err(|e| {
            AbError::BadArg(format!("读不到 UTF-8 参数文件 {}: {e}", path.display()))
        })?;
        let text = String::from_utf8(bytes).map_err(|e| {
            AbError::BadArg(format!("参数文件不是 UTF-8（{}）: {e}", path.display()))
        })?;
        let text = text.strip_prefix('\u{feff}').unwrap_or(&text).to_string();
        Ok(text
            .strip_suffix("\r\n")
            .or_else(|| text.strip_suffix('\n'))
            .unwrap_or(&text)
            .to_string())
    }

    /// 值参数：`@<utf8_file>` 读文件，其余原样。
    pub(crate) fn read_arg(&self, raw: &str) -> Result<String> {
        // `@@foo` = 字面量 `@foo`（输入以 @ 开头的真实文本时用）。
        if let Some(rest) = raw.strip_prefix("@@") {
            return Ok(format!("@{rest}"));
        }
        match raw.strip_prefix('@') {
            Some(path) if !path.is_empty() => Self::read_utf8_arg(std::path::Path::new(path)),
            _ => Ok(raw.to_string()),
        }
    }

    /// 定位符参数：全局 `--target-file` 优先，其次支持 `@<file>`。
    pub(crate) fn target_arg(&self, raw: &str) -> Result<String> {
        if let Some(path) = &self.target_file {
            return Self::read_utf8_arg(path);
        }
        self.read_arg(raw)
    }

    /// `--approve` 原始值（转发给 serve）。
    pub(crate) fn approve_flag(&self) -> Option<&str> {
        self.approve_raw.as_deref()
    }
}

/// 解析全局参数并分发子命令。
/// `space reap` 的同步入口：main.rs 对 reap **不建 tokio runtime**，
/// 因为 reaper 的关闭路径自己建临时 runtime 发 `Browser.close`，在外层 runtime
/// 的 async 上下文里再嵌套 runtime 会 panic（两种姿势都实测炸过）。
/// 其余命令走 [`run`]（async，正常 runtime）。
pub fn run_reap(cli: Cli) -> Result<u8> {
    match cli.cmd {
        Command::Space {
            action: SpaceAction::Reap { once },
        } => space_reap(once, cli.json),
        _ => unreachable!("main.rs 只把 space reap 路由到这里"),
    }
}
