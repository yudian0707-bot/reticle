use super::*;
use crate::cdp::CdpClient;
use crate::error::{AbError, Result};
use serde_json::{json, Value};

/// 往一个可输入元素里打字，返回最终值。
///
/// `expect_doc` 语义同 [`click`]。
pub async fn type_text(
    client: &CdpClient,
    target: &Target,
    text: &str,
    expect_doc: Option<&str>,
) -> Result<String> {
    let prepared = client
        .evaluate_isolated(&with_target(TYPE_PREPARE_JS, target, expect_doc))
        .await?;
    if prepared.get("ok").and_then(Value::as_bool) != Some(true) {
        return Err(to_error(&prepared, "type", target));
    }

    // 真实输入路径：IME 风格插入，会触发 input 事件。
    client
        .page_call("Input.insertText", json!({ "text": text }))
        .await?;

    let actual = read_value(client, target, expect_doc).await?;
    if actual == text {
        return Ok(actual);
    }

    // 兜底路径：原生 setter + input/change 事件（受控组件只认这个）。
    let literal = serde_json::to_string(text)?;
    let forced = client
        .evaluate_isolated(
            &with_target(TYPE_FORCE_JS, target, expect_doc).replace("/*TEXT*/", &literal),
        )
        .await?;
    if forced.get("ok").and_then(Value::as_bool) != Some(true) {
        return Err(to_error(&forced, "type", target));
    }
    let final_value = read_value(client, target, expect_doc).await?;
    if final_value != text {
        return Err(AbError::Other(format!(
            "type {}: 写入后值不一致（期望 {:?}，实际 {:?}）",
            target.describe(),
            text,
            final_value
        )));
    }
    Ok(final_value)
}

pub async fn read_value(
    client: &CdpClient,
    target: &Target,
    expect_doc: Option<&str>,
) -> Result<String> {
    let value = client
        .evaluate_isolated(&with_target(TYPE_READ_JS, target, expect_doc))
        .await?;
    Ok(value
        .get("value")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string())
}

/// 按键定义。
#[derive(Debug, Clone)]
pub struct KeySpec {
    /// CDP `key` 字段
    pub key: String,
    /// CDP `code` 字段
    pub code: String,
    /// Windows 虚拟键码
    pub vk: u32,
    /// 该键产生的文本（可打印字符、回车、空格等）
    pub text: Option<String>,
}

/// 把用户输入的键名映射成 CDP 需要的键码。
pub fn key_spec(raw: &str) -> Result<KeySpec> {
    let lower = raw.trim().to_ascii_lowercase();
    let named = match lower.as_str() {
        "enter" | "return" => Some(("Enter", "Enter", 13, Some("\r"))),
        "tab" => Some(("Tab", "Tab", 9, None)),
        "escape" | "esc" => Some(("Escape", "Escape", 27, None)),
        "backspace" => Some(("Backspace", "Backspace", 8, None)),
        "delete" | "del" => Some(("Delete", "Delete", 46, None)),
        "space" | "spacebar" => Some((" ", "Space", 32, Some(" "))),
        "arrowup" | "up" => Some(("ArrowUp", "ArrowUp", 38, None)),
        "arrowdown" | "down" => Some(("ArrowDown", "ArrowDown", 40, None)),
        "arrowleft" | "left" => Some(("ArrowLeft", "ArrowLeft", 37, None)),
        "arrowright" | "right" => Some(("ArrowRight", "ArrowRight", 39, None)),
        "home" => Some(("Home", "Home", 36, None)),
        "end" => Some(("End", "End", 35, None)),
        "pageup" => Some(("PageUp", "PageUp", 33, None)),
        "pagedown" => Some(("PageDown", "PageDown", 34, None)),
        "f1" => Some(("F1", "F1", 112, None)),
        "f2" => Some(("F2", "F2", 113, None)),
        "f3" => Some(("F3", "F3", 114, None)),
        "f4" => Some(("F4", "F4", 115, None)),
        "f5" => Some(("F5", "F5", 116, None)),
        "f6" => Some(("F6", "F6", 117, None)),
        "f7" => Some(("F7", "F7", 118, None)),
        "f8" => Some(("F8", "F8", 119, None)),
        "f9" => Some(("F9", "F9", 120, None)),
        "f10" => Some(("F10", "F10", 121, None)),
        "f11" => Some(("F11", "F11", 122, None)),
        "f12" => Some(("F12", "F12", 123, None)),
        _ => None,
    };
    if let Some((key, code, vk, text)) = named {
        return Ok(KeySpec {
            key: key.to_string(),
            code: code.to_string(),
            vk,
            text: text.map(str::to_string),
        });
    }

    let chars: Vec<char> = raw.trim().chars().collect();
    if chars.len() == 1 {
        let ch = chars[0];
        if ch.is_ascii_graphic() || ch == ' ' {
            // OEM 键有自己的虚拟键码（逗号 VK_OEM_COMMA=188，不是 ASCII 44）；
            // 带 Shift 的字符（! @ # …）映射到底层物理键的 VK 与 code。
            let (vk, code) = match ch {
                c if c.is_ascii_alphabetic() => {
                    let u = c.to_ascii_uppercase();
                    (u as u32, format!("Key{u}"))
                }
                c if c.is_ascii_digit() => (c as u32, format!("Digit{c}")),
                ' ' => (32, "Space".to_string()),
                '`' => (192, "Backquote".to_string()),
                '-' => (189, "Minus".to_string()),
                '=' => (187, "Equal".to_string()),
                '[' => (219, "BracketLeft".to_string()),
                ']' => (221, "BracketRight".to_string()),
                '\u{5c}' => (220, "Backslash".to_string()),
                ';' => (186, "Semicolon".to_string()),
                '\'' => (222, "Quote".to_string()),
                ',' => (188, "Comma".to_string()),
                '.' => (190, "Period".to_string()),
                '/' => (191, "Slash".to_string()),
                '~' => (192, "Backquote".to_string()),
                '!' => (49, "Digit1".to_string()),
                '@' => (50, "Digit2".to_string()),
                '#' => (51, "Digit3".to_string()),
                '$' => (52, "Digit4".to_string()),
                '%' => (53, "Digit5".to_string()),
                '^' => (54, "Digit6".to_string()),
                '&' => (55, "Digit7".to_string()),
                '*' => (56, "Digit8".to_string()),
                '(' => (57, "Digit9".to_string()),
                ')' => (48, "Digit0".to_string()),
                '_' => (189, "Minus".to_string()),
                '+' => (187, "Equal".to_string()),
                '{' => (219, "BracketLeft".to_string()),
                '}' => (221, "BracketRight".to_string()),
                '|' => (220, "Backslash".to_string()),
                ':' => (186, "Semicolon".to_string()),
                '"' => (222, "Quote".to_string()),
                '<' => (188, "Comma".to_string()),
                '>' => (190, "Period".to_string()),
                '?' => (191, "Slash".to_string()),
                _ => (ch as u32, String::new()),
            };
            return Ok(KeySpec {
                key: ch.to_string(),
                code,
                vk,
                text: Some(ch.to_string()),
            });
        }
    }

    Err(AbError::BadArg(format!(
        "不认识的按键: {raw}（支持 Enter/Tab/Escape/Backspace/Delete/Arrow*/Home/End/PageUp/PageDown/F1-F12 以及单个可见字符）"
    )))
}

/// S7：ref 落在子 frame 里时，把输入投递到该 frame 的上下文。
///
/// 跨进程 frame 里 `Input.insertText` 依赖「父页面焦点」，而焦点能否跨进程落到
/// 子 frame 的输入框取决于浏览器版本；这里直接在 frame 里写值并派发
/// `input`/`change` 事件，与 `TYPE_FORCE_JS` 的回退语义一致。
pub async fn type_in_frame(
    client: &CdpClient,
    frame_id: &str,
    target: &Target,
    text: &str,
) -> Result<String> {
    use crate::snapshot::frames;
    let literal = serde_json::to_string(text).unwrap_or_else(|_| "\"\"".to_string());
    let js = with_target_inline(TYPE_FRAME_JS, target, None).replace("/*TEXT*/", &literal);
    let value = frames::eval_in_frame(client, frame_id, &js).await?;
    if value.get("ok").and_then(Value::as_bool) != Some(true) {
        return Err(to_error(&value, "type", target));
    }
    Ok(value
        .get("value")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string())
}

/// 探测 `type --submit` 是否会提交高危表单（付款/删除类）。
pub async fn probe_submit_danger(
    client: &CdpClient,
    target: &Target,
    expect_doc: Option<&str>,
) -> Result<(bool, String)> {
    ensure_query_api(client).await?;
    let val = client
        .evaluate_isolated(&with_target(TYPE_SUBMIT_DANGER_JS, target, expect_doc))
        .await?;
    if val.get("ok").and_then(Value::as_bool) != Some(true) {
        return Err(to_error(&val, "type", target));
    }
    Ok((
        val.get("danger").and_then(Value::as_bool).unwrap_or(false),
        val.get("danger_reason")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
    ))
}

/// 子 frame 内的 `type --submit` 高危表单预检。
pub async fn probe_submit_danger_in_frame(
    client: &CdpClient,
    frame_id: &str,
    target: &Target,
) -> Result<(bool, String)> {
    use crate::snapshot::frames;
    let val = frames::eval_in_frame(
        client,
        frame_id,
        &with_target_inline(TYPE_SUBMIT_DANGER_JS, target, None),
    )
    .await?;
    if val.get("ok").and_then(Value::as_bool) != Some(true) {
        return Err(to_error(&val, "type", target));
    }
    Ok((
        val.get("danger").and_then(Value::as_bool).unwrap_or(false),
        val.get("danger_reason")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
    ))
}

/// 子 frame 内执行 `type --submit`（在 frame 内发 Enter + requestSubmit，不误触父页面）。
pub async fn submit_in_frame(client: &CdpClient, frame_id: &str, target: &Target) -> Result<()> {
    use crate::snapshot::frames;
    let val = frames::eval_in_frame(
        client,
        frame_id,
        &with_target_inline(FRAME_SUBMIT_JS, target, None),
    )
    .await?;
    if val.get("ok").and_then(Value::as_bool) != Some(true) {
        return Err(to_error(&val, "type", target));
    }
    Ok(())
}

/// 按下一个键（keyDown + keyUp）。
pub async fn press(client: &CdpClient, raw_key: &str) -> Result<KeySpec> {
    let spec = key_spec(raw_key)?;

    let mut down = json!({
        "type": if spec.text.is_some() { "keyDown" } else { "rawKeyDown" },
        "key": spec.key,
        "code": spec.code,
        "windowsVirtualKeyCode": spec.vk,
        "nativeVirtualKeyCode": spec.vk,
    });
    if let Some(text) = &spec.text {
        down["text"] = json!(text);
        down["unmodifiedText"] = json!(text);
    }
    client.page_call("Input.dispatchKeyEvent", down).await?;
    client
        .page_call(
            "Input.dispatchKeyEvent",
            json!({
                "type": "keyUp",
                "key": spec.key,
                "code": spec.code,
                "windowsVirtualKeyCode": spec.vk,
                "nativeVirtualKeyCode": spec.vk,
            }),
        )
        .await?;

    tracing::debug!(key = %spec.key, vk = spec.vk, "已按键");
    Ok(spec)
}

#[cfg(test)]
mod key_spec_tests {
    use super::*;

    #[test]
    fn punctuation_uses_oem_vk_codes() {
        assert_eq!(key_spec(",").unwrap().vk, 188);
        assert_eq!(key_spec(".").unwrap().vk, 190);
        assert_eq!(key_spec("/").unwrap().code, "Slash");
        assert_eq!(key_spec(";").unwrap().vk, 186);
        assert_eq!(key_spec("-").unwrap().code, "Minus");
        assert_eq!(key_spec(",").unwrap().code, "Comma");
    }

    #[test]
    fn shifted_symbols_map_to_base_key() {
        let bang = key_spec("!").unwrap();
        assert_eq!(
            (bang.vk, bang.code.as_str(), bang.text.as_deref()),
            (49, "Digit1", Some("!"))
        );
        let plus = key_spec("+").unwrap();
        assert_eq!(plus.vk, 187);
        let lt = key_spec("<").unwrap();
        assert_eq!((lt.vk, lt.code.as_str()), (188, "Comma"));
        let at = key_spec("@").unwrap();
        assert_eq!(at.vk, 50);
    }
}
