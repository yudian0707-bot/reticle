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

    /// 定位符参数：全局 `--target-file` 优先，其次 `@<ref>`（纯 ASCII 数字 = ref 透传，
    /// 不作 `@file` 读取），其余 `@<file>` 读 UTF-8 文件。
    pub(crate) fn target_arg(&self, raw: &str) -> Result<String> {
        if let Some(path) = &self.target_file {
            return Self::read_utf8_arg(path);
        }
        if is_ref_arg(raw) {
            return Ok(raw.to_string());
        }
        self.read_arg(raw)
    }

    /// 轻量克隆（auto 回退 Chromium 重试时改 launch 用）。
    pub(crate) fn shallow_clone(&self) -> Ctx {
        Ctx {
            space: self.space.clone(),
            json: self.json,
            launch: self.launch.clone(),
            policy: self.policy.clone(),
            approve: self.approve,
            approve_raw: self.approve_raw.clone(),
            direct: self.direct,
            target_file: self.target_file.clone(),
        }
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

impl Ctx {
    /// 目标参数：优先位置参数；缺省时回落到全局 `--target-file`（type/select/upload 可省 target）。
    pub(crate) fn target_or_file(&self, pos: Option<&str>) -> Result<String> {
        match pos {
            Some(raw) if !raw.is_empty() => self.target_arg(raw),
            _ => match &self.target_file {
                Some(path) => Self::read_utf8_arg(path),
                None => Err(AbError::BadArg(
                    "缺少 <TARGET>：请提供位置参数，或用 --target-file（目标不能为空）".to_string(),
                )),
            },
        }
    }
}

/// `@21` / `@1000`：`@` 后全是 ASCII 数字的 ref 写法（`@file` 读取必须让路）。
pub(crate) fn is_ref_arg(raw: &str) -> bool {
    match raw.strip_prefix('@') {
        Some(rest) => !rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit()),
        None => false,
    }
}

#[cfg(test)]
mod ref_arg_tests {
    use super::is_ref_arg;

    #[test]
    fn ref_args_pass_through() {
        assert!(is_ref_arg("@21"));
        assert!(is_ref_arg("@1000"));
        // `@@21` 是转义后的字面量文本，不走 ref 通道
        assert!(!is_ref_arg("@@21"));
        assert!(!is_ref_arg("@"));
        assert!(!is_ref_arg("@notes.txt"));
        assert!(!is_ref_arg("@21a"));
        assert!(!is_ref_arg("21"));
        assert!(!is_ref_arg(""));
    }
}
