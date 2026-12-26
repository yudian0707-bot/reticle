use super::*;
use crate::cdp::CdpClient;
use crate::error::Result;
use serde_json::Value;

/// 下拉选择的结果。
#[derive(Debug, Clone)]
pub struct SelectOutcome {
    /// 选中项的 `option.value`
    pub value: String,
    /// 选中项的可见文本
    pub label: String,
    /// 选中项在 `select.options` 里的下标
    pub index: i64,
}

/// 对 `<select>` 选中一个 option（selectOption）：按 value 或可见文本匹配。
pub async fn select_option(
    client: &CdpClient,
    target: &Target,
    value: &str,
    expect_doc: Option<&str>,
) -> Result<SelectOutcome> {
    let literal = serde_json::to_string(value)?;
    let js = with_target(SELECT_JS, target, expect_doc).replace("/*VALUE*/", &literal);
    let out = client.evaluate_isolated(&js).await?;
    if out.get("ok").and_then(Value::as_bool) != Some(true) {
        return Err(to_error(&out, "select", target));
    }
    Ok(SelectOutcome {
        value: out
            .get("value")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        label: out
            .get("label")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        index: out.get("index").and_then(Value::as_i64).unwrap_or(-1),
    })
}
