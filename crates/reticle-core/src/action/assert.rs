//! 声明式断言原语（flow 2.0）：文本 / URL / 选择器。
//!
//! 全部走 isolated world，不往页面 DOM 里塞节点；目标解析统一走
//! `window.__ab.resolveTarget(spec, expectDoc)`（支持 ref / CSS / text= / xpath= / role= / href=），
//! 子 frame 里的 ref 走 `eval_in_frame` + 内联查询助手。
//!
//! 元素不存在不算参数错：`assert-selector` 返回 `found=false`（让 `--negate` 正常工作）；
//! 只有真正的语法错误（`bad-selector`）才返回 `BadArg`（退出码 2）。
//! 断言不通过返回 `AbError::Other`（退出码 1）。

use super::*;
use serde_json::Value;

fn spec_of(target: Option<&Target>) -> String {
    match target {
        None => "null".to_string(),
        Some(t) => target_spec(t),
    }
}

fn expect_json(expect_doc: Option<&str>) -> String {
    match expect_doc {
        Some(doc) => serde_json::to_string(&serde_json::json!({ "docId": doc }))
            .unwrap_or_else(|_| "null".to_string()),
        None => "null".to_string(),
    }
}

fn reason_of(value: &Value) -> String {
    value
        .get("hint")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .or_else(|| value.get("reason").and_then(Value::as_str))
        .unwrap_or("目标元素不可用")
        .to_string()
}

/// 取目标（或整个 body）的可见文本；元素不存在是 ElementNotFound。
pub async fn text_of(
    client: &CdpClient,
    target: Option<&Target>,
    expect_doc: Option<&str>,
) -> Result<String> {
    ensure_query_api(client).await?;
    let spec = spec_of(target);
    let expect = expect_json(expect_doc);
    let js = format!(
        r#"(() => {{
  const spec = {spec};
  let el = null;
  if (spec === null) {{
    el = document.body || document.documentElement;
  }} else {{
    const a = window.__ab;
    if (!a || !a.resolveTarget) return {{ ok: false, reason: 'no-query-api', hint: '查询助手未注入' }};
    const t = a.resolveTarget(spec, {expect});
    if (!t || !t.ok) return {{ ok: false, reason: (t && t.reason) || 'not-found', hint: (t && t.hint) || '' }};
    el = t.el;
  }}
  if (!el) return {{ ok: false, reason: 'not-found' }};
  const text = String(el.innerText || el.textContent || '').trim();
  return {{ ok: true, text }};
}})()"#
    );
    let value = client.evaluate_isolated(&js).await?;
    if value.get("ok").and_then(Value::as_bool) != Some(true) {
        return Err(AbError::ElementNotFound(reason_of(&value)));
    }
    Ok(value
        .get("text")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string())
}

/// 子 frame 里取文本（ref 落在 iframe/OOPIF 时用；模板内联查询助手）。
pub async fn text_of_in_frame(
    client: &CdpClient,
    frame_id: &str,
    target: &Target,
) -> Result<String> {
    use crate::snapshot::frames;
    let template = "(() => { /*TARGET*/ return { ok: true, text: String(el.innerText || el.textContent || '').trim() }; })()";
    let js = super::probes::with_target_inline(template, target, None);
    let value = frames::eval_in_frame(client, frame_id, &js).await?;
    if value.get("ok").and_then(Value::as_bool) != Some(true) {
        return Err(AbError::ElementNotFound(reason_of(&value)));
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

const STATE_JS_TAIL: &str = r#"
  const el = t.el;
  let visible = false;
  if (el) {
    const r = el.getBoundingClientRect();
    const cs = getComputedStyle(el);
    visible = r.width > 0 && r.height > 0 && cs.visibility !== 'hidden' && cs.display !== 'none';
  }
  let count = el ? 1 : 0;
  const s = String(spec);
  const plain = !/^[0-9]+$/.test(s) && !/^(text=|xpath=|role=|href=)/.test(s);
  if (plain) { try { count = document.querySelectorAll(s).length; } catch (e) {} }
  return { ok: true, found: !!el, visible, count };
})()"#;

fn selector_state_js(spec: &str, expect: &str) -> String {
    format!(
        r#"(() => {{
  const spec = {spec};
  const a = window.__ab;
  if (!a || !a.resolveTarget) return {{ ok: false, reason: 'no-query-api', hint: '查询助手未注入' }};
  const t = a.resolveTarget(spec, {expect});
  if (!t || !t.ok) {{
    const reason = (t && t.reason) || 'not-found';
    if (reason === 'bad-selector') return {{ ok: false, reason, hint: (t && t.hint) || '' }};
    return {{ ok: true, found: false, visible: false, count: 0 }};
  }}{STATE_JS_TAIL}"#
    )
}

fn interpret_state(state: &str, want: Option<u64>, value: &Value) -> Result<(bool, String)> {
    let found = value.get("found").and_then(Value::as_bool).unwrap_or(false);
    let visible = value
        .get("visible")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let count = value.get("count").and_then(Value::as_u64).unwrap_or(0);
    match state {
        "exists" => Ok((found, format!("found={found}"))),
        "visible" => Ok((visible, format!("visible={visible}"))),
        "count" => {
            let need = want.unwrap_or(1);
            Ok((count == need, format!("count={count} (期望 {need})")))
        }
        other => Err(AbError::BadArg(format!(
            "未知 assert-selector state: {other}（exists|visible|count）"
        ))),
    }
}

/// 选择器状态：`exists` / `visible` / `count`（count 命中数等于 `want`）。
/// 返回 (是否满足, 证据说明)。元素不存在 / ref 失效都返回 found=false（不是参数错）。
pub async fn selector_state(
    client: &CdpClient,
    target: &Target,
    state: &str,
    want: Option<u64>,
    expect_doc: Option<&str>,
) -> Result<(bool, String)> {
    ensure_query_api(client).await?;
    let spec = spec_of(Some(target));
    let expect = expect_json(expect_doc);
    let value = client
        .evaluate_isolated(&selector_state_js(&spec, &expect))
        .await?;
    if value.get("ok").and_then(Value::as_bool) != Some(true) {
        return Err(AbError::BadArg(reason_of(&value)));
    }
    interpret_state(state, want, &value)
}

/// 子 frame 里的选择器状态（ref 落在 iframe/OOPIF 时用）。
pub async fn selector_state_in_frame(
    client: &CdpClient,
    frame_id: &str,
    target: &Target,
    state: &str,
    want: Option<u64>,
) -> Result<(bool, String)> {
    use crate::snapshot::frames;
    let template = r#"(() => { /*TARGET*/
  let visible = false;
  if (el) {
    const r = el.getBoundingClientRect();
    const cs = getComputedStyle(el);
    visible = r.width > 0 && r.height > 0 && cs.visibility !== 'hidden' && cs.display !== 'none';
  }
  return { ok: true, found: !!el, visible, count: el ? 1 : 0 };
})()"#;
    let js = super::probes::with_target_inline(template, target, None);
    let value = frames::eval_in_frame(client, frame_id, &js).await?;
    if value.get("ok").and_then(Value::as_bool) != Some(true) {
        // frame 里的 ref 失效 / 元素不存在和主文档同语义：found=false（让 --negate 生效）；
        // 只有真正的选择器语法错才是参数错。
        if value.get("reason").and_then(Value::as_str) == Some("bad-selector") {
            return Err(AbError::BadArg(reason_of(&value)));
        }
        let empty = serde_json::json!({ "found": false, "visible": false, "count": 0 });
        return interpret_state(state, want, &empty);
    }
    interpret_state(state, want, &value)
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
