use crate::error::{AbError, Result};

/// 动作目标：ref 序号或定位符（CSS / `role=` / `href=` / `text=` / `xpath=`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    /// snapshot 给出的 ref 序号
    Ref(u32),
    /// CSS 选择器（也兼容 `role=` / `href=` 前缀写法）
    Selector(String),
    /// `text=可见文字`：按页面上的可见文字定位（`text="Sign in"` 带引号也收）
    Text(String),
    /// `xpath=//button[1]`：XPath 表达式定位
    XPath(String),
}

impl Target {
    /// 解析 `click <ref|selector>` 的参数。
    ///
    /// ref 的三种等价写法都收（与 `docs/ref-egolite.md` 的 `parseRef` 一致）：
    /// `@21` / `ref=21` / `21`。其余当定位符：
    /// CSS / `role=` / `href=` / `text=`（可见文字）/ `xpath=`（XPath）。
    pub fn parse(raw: &str) -> Result<Self> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err(AbError::BadArg(
                "目标不能为空：请传 ref 序号或 CSS 选择器".to_string(),
            ));
        }
        let ref_text = trimmed
            .strip_prefix('@')
            .or_else(|| trimmed.strip_prefix("ref="))
            .unwrap_or(trimmed);
        if let Ok(n) = ref_text.parse::<u32>() {
            return Ok(Target::Ref(n));
        }
        // ego 风格的两个定位前缀放在 ref 之后、CSS 之前：`text=` / `xpath=` 都不是合法
        // CSS 选择器，不会和既有写法撞车。
        if let Some(rest) = trimmed.strip_prefix("text=") {
            let payload = rest.trim();
            if payload.is_empty() {
                return Err(AbError::BadArg(
                    "text= 后面不能为空：请传页面上的可见文字，如 text=登录 或 text=\"Sign in\""
                        .to_string(),
                ));
            }
            return Ok(Target::Text(payload.to_string()));
        }
        if let Some(rest) = trimmed.strip_prefix("xpath=") {
            let payload = rest.trim();
            if payload.is_empty() {
                return Err(AbError::BadArg(
                    "xpath= 后面不能为空：请传 XPath 表达式，如 xpath=//button[1]".to_string(),
                ));
            }
            return Ok(Target::XPath(payload.to_string()));
        }
        Ok(Target::Selector(trimmed.to_string()))
    }

    /// 供日志使用的可读描述。
    pub fn describe(&self) -> String {
        match self {
            Target::Ref(n) => format!("ref={n}"),
            Target::Selector(s) => format!("selector={s}"),
            Target::Text(s) => format!("text={s}"),
            Target::XPath(s) => format!("xpath={s}"),
        }
    }
}
