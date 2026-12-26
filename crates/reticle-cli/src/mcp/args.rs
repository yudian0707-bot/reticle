use reticle_core::action::Approval;
use serde_json::Value;

pub(crate) fn arg_str<'a>(args: &'a Value, key: &str) -> Option<&'a str> {
    args.get(key).and_then(Value::as_str)
}

pub(crate) fn arg_bool(args: &Value, key: &str) -> bool {
    args.get(key).and_then(Value::as_bool).unwrap_or(false)
}

/// 字符串/数字/布尔都当字符串收：option 的 value 常见 `"1"` 写成数字 `1`。
pub(crate) fn arg_str_loose(args: &Value, key: &str) -> Option<String> {
    match args.get(key) {
        Some(Value::String(s)) => Some(s.clone()),
        Some(Value::Number(n)) => Some(n.to_string()),
        Some(Value::Bool(b)) => Some(b.to_string()),
        _ => None,
    }
}

/// 字符串数组参数：接受单个字符串、字符串数组，或 `{键: 值}` 对象（转成 `"键: 值"`）。
///
/// 对象这一支是给 `fetch` 的 `headers` 用的 —— 模型更愿意写 `{"X-A": "1"}`。
pub(crate) fn arg_str_list(args: &Value, key: &str) -> Vec<String> {
    match args.get(key) {
        Some(Value::String(s)) => vec![s.clone()],
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_string)
            .collect(),
        Some(Value::Object(map)) => map
            .iter()
            .map(|(k, v)| {
                format!(
                    "{k}: {}",
                    match v {
                        Value::String(s) => s.clone(),
                        other => other.to_string(),
                    }
                )
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// `approve` 参数：`true` → 直接放行，`"gui"` → 交 GUI 审批，其余 → 拒绝。
pub(crate) fn approval_of(args: &Value) -> Approval {
    match args.get("approve") {
        Some(Value::Bool(true)) => Approval::Auto,
        Some(Value::String(s)) if s.eq_ignore_ascii_case("gui") => Approval::Gui,
        _ => Approval::Deny,
    }
}
