//! 声明式断言原语（flow 2.0）：文本 / URL / 选择器。
//!
//! 全部走 isolated world，不往页面 DOM 里塞节点；ref 解析复用 `window.__ab.resolve`，
//! CSS 选择器走 `document.querySelector`。元素不存在返回 `ElementNotFound`（退出码 4），
//! 断言不通过返回 `AbError::Other`（退出码 1）。

use super::*;
use serde_json::Value;

fn spec_of(target: Option<&Target>) -> String {
    match target {
        None => "null".to_string(),
        Some(t) => target_spec(t),
    }
}

/// 取目标（或整个 body）的可见文本；元素不存在是 ElementNotFound。
pub async fn text_of(client: &CdpClient, target: Option<&Target>) -> Result<String> {
    let spec = spec_of(target);
    let js = format!(
        r#"(() => {{
  const spec = {spec};
  let el = null;
  if (spec === null) {{
    el = document.body || document.documentElement;
  }} else if (/^[0-9]+$/.test(String(spec).trim())) {{
    const r = (window.__ab && window.__ab.resolve)
      ? window.__ab.resolve(Number(String(spec).trim()), null)
      : {{ ok: false, hint: '页面里没有 __ab（先 snapshot）' }};
    if (!r.ok) return {{ ok: false, reason: r.hint || r.reason || 'ref 解析失败' }};
    el = r.el;
  }} else {{
    try {{ el = document.querySelector(String(spec)); }}
    catch (e) {{ return {{ ok: false, reason: '选择器语法错误: ' + e.message }}; }}
  }}
  if (!el) return {{ ok: false, reason: '元素未找到' }};
  const text = String(el.innerText || el.textContent || '').trim();
  return {{ ok: true, text }};
}})()"#
    );
    let value = client.evaluate_isolated(&js).await?;
    if value.get("ok").and_then(Value::as_bool) != Some(true) {
        return Err(AbError::ElementNotFound(
            value
                .get("reason")
                .and_then(Value::as_str)
                .unwrap_or("目标元素不可用")
                .to_string(),
        ));
    }
    Ok(value
        .get("text")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string())
}

/// 当前 URL（只读，不导航）。
pub async fn current_url(client: &CdpClient) -> Result<String> {
    client.current_url().await
}

/// 用页面里的 RegExp 测当前 URL（避免为一条断言引 regex 依赖）。
pub async fn url_regex_matches(client: &CdpClient, pattern: &str) -> Result<bool> {
    let pat = serde_json::to_string(pattern).unwrap_or_else(|_| "\"\"".to_string());
    let js = format!(
        r#"(() => {{ try {{ return {{ ok: true, matched: new RegExp({pat}).test(location.href) }}; }} catch (e) {{ return {{ ok: false, reason: '正则语法错误: ' + e.message }}; }} }})()"#
    );
    let value = client.evaluate_isolated(&js).await?;
    if value.get("ok").and_then(Value::as_bool) != Some(true) {
        return Err(AbError::BadArg(
            value
                .get("reason")
                .and_then(Value::as_str)
                .unwrap_or("URL 正则不合法")
                .to_string(),
        ));
    }
    Ok(value
        .get("matched")
        .and_then(Value::as_bool)
        .unwrap_or(false))
}

/// 选择器状态：`exists` / `visible` / `count`（count 命中数等于 `want`）。
/// 返回 (是否满足, 证据说明)。
pub async fn selector_state(
    client: &CdpClient,
    target: &Target,
    state: &str,
    want: Option<u64>,
) -> Result<(bool, String)> {
    let spec = spec_of(Some(target));
    let js = format!(
        r#"(() => {{
  const spec = {spec};
  let el = null;
  if (/^[0-9]+$/.test(String(spec).trim())) {{
    const r = (window.__ab && window.__ab.resolve)
      ? window.__ab.resolve(Number(String(spec).trim()), null)
      : {{ ok: false, hint: '页面里没有 __ab（先 snapshot）' }};
    if (!r.ok) return {{ ok: false, reason: r.hint || r.reason || 'ref 解析失败' }};
    el = r.el;
  }} else {{
    try {{ el = document.querySelector(String(spec)); }}
    catch (e) {{ return {{ ok: false, reason: '选择器语法错误: ' + e.message }}; }}
  }}
  const all = (() => {{
    if (/^[0-9]+$/.test(String(spec).trim())) return el ? 1 : 0;
    try {{ return document.querySelectorAll(String(spec)).length; }} catch (e) {{ return 0; }}
  }})();
  let visible = false;
  if (el) {{
    const r = el.getBoundingClientRect();
    const cs = getComputedStyle(el);
    visible = r.width > 0 && r.height > 0 && cs.visibility !== 'hidden' && cs.display !== 'none';
  }}
  return {{ ok: true, found: !!el, visible, count: all }};
}})()"#
    );
    let value = client.evaluate_isolated(&js).await?;
    if value.get("ok").and_then(Value::as_bool) != Some(true) {
        return Err(AbError::BadArg(
            value
                .get("reason")
                .and_then(Value::as_str)
                .unwrap_or("选择器状态查询失败")
                .to_string(),
        ));
    }
    let found = value.get("found").and_then(Value::as_bool).unwrap_or(false);
    let visible = value
        .get("visible")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let count = value.get("count").and_then(Value::as_u64).unwrap_or(0);
    let (pass, detail) = match state {
        "exists" => (found, format!("found={found}")),
        "visible" => (visible, format!("visible={visible}")),
        "count" => {
            let need = want.unwrap_or(1);
            (count == need, format!("count={count} (期望 {need})"))
        }
        other => {
            return Err(AbError::BadArg(format!(
                "未知 assert-selector state: {other}（exists|visible|count）"
            )))
        }
    };
    Ok((pass, detail))
}

/// 断言结果的人类可读摘要。
pub fn describe(pass: bool, detail: &str) -> String {
    if pass {
        format!("断言通过（{detail}）")
    } else {
        format!("断言失败（{detail}）")
    }
}

/// 断言失败的统一错误体：kind=assertion，退出码 1。
pub fn failure(message: String) -> AbError {
    AbError::Other(message)
}
