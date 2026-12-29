use super::*;
use crate::cdp::CdpClient;
use crate::error::{AbError, Result};
use serde_json::{json, Value};

/// `highlight` 的结果：高亮到了谁。
#[derive(Debug, Clone)]
pub struct HighlightOutcome {
    /// 标签名（大写）
    pub tag: String,
    /// 可见名字（截断 60 字）
    pub name: String,
    /// 元素宽度（视口 CSS 像素）
    pub width: f64,
    /// 元素高度（视口 CSS 像素）
    pub height: f64,
}

/// 高亮一个元素（CDP `Overlay.highlightNode`），**不往页面 DOM 里塞任何节点**。
///
/// 为什么不用「往页面里画一个框」：那会改动页面 DOM、留下节点、被页面脚本看到。
/// Overlay 是浏览器层的叠加层，页面 JS 看不到；高亮随 CDP 会话断开一起消失，
/// 所以这里停 `duration_ms` 再收尾（CLI 一次调用期间能看到）。
///
/// ref 仍在引擎 isolated world 里解析（`window.__ab.resolve`），拿到元素对象后
/// 转成 `backendNodeId` 交给 Overlay 域 —— 后端节点 id 与 world 无关。
pub async fn highlight(
    client: &CdpClient,
    target: &Target,
    expect_doc: Option<&str>,
    duration_ms: u64,
) -> Result<HighlightOutcome> {
    const HIGHLIGHT_PROBE_JS: &str = r#"(() => {
  'use strict';
/*TARGET*/
  if (!el.isConnected) return { ok: false, reason: 'detached', hint: '元素已从 DOM 移除，请重新执行 snapshot' };
  try { el.scrollIntoView({ block: 'center', inline: 'center' }); } catch (e) {}
  const r = el.getBoundingClientRect();
  return {
    ok: true,
    tag: String(el.tagName || ''),
    name: String(el.innerText || el.value || el.getAttribute('aria-label') || '').trim().slice(0, 60),
    w: r.width,
    h: r.height
  };
})()"#;
    // 与 UPLOAD_OBJECT_JS 一样包一层 `__inner`：解析失败时返回 null（原始值，不带 objectId），
    // 否则 resolve 片段返回的 `{ok:false}` 对象会拿到 objectId，被误当成节点去 describeNode。
    const HIGHLIGHT_OBJECT_JS: &str = r#"(() => {
  'use strict';
  const __inner = () => {
/*TARGET*/
    return el;
  };
  let got = null;
  try { got = __inner(); } catch (e) { return null; }
  if (!got || !got.tagName) return null;
  return got;
})()"#;

    let probe = client
        .evaluate_isolated(&with_target(HIGHLIGHT_PROBE_JS, target, expect_doc))
        .await?;
    if probe.get("ok").and_then(Value::as_bool) != Some(true) {
        return Err(to_error(&probe, "highlight", target));
    }

    let object_id = client
        .evaluate_isolated_object(
            &with_target(HIGHLIGHT_OBJECT_JS, target, expect_doc),
            "ab-highlight",
        )
        .await?;
    let Some(object_id) = object_id else {
        return Err(AbError::ElementNotFound(format!(
            "highlight {}: 拿不到元素句柄（元素可能已从 DOM 移除，请重新 snapshot）",
            target.describe()
        )));
    };
    let described = client
        .page_call("DOM.describeNode", json!({ "objectId": object_id }))
        .await;
    // 句柄用完就放，别把页面对象一直钉在 CDP 的 objectGroup 里。
    let _ = client
        .page_call(
            "Runtime.releaseObjectGroup",
            json!({ "objectGroup": "ab-highlight" }),
        )
        .await;
    let described = described?;
    let node_type = described
        .pointer("/node/nodeType")
        .and_then(Value::as_i64)
        .unwrap_or(0);
    let backend = described
        .pointer("/node/backendNodeId")
        .and_then(Value::as_u64);
    let Some(backend) = backend.filter(|_| node_type == 1) else {
        return Err(AbError::ElementNotFound(format!(
            "highlight {}: 解析到的不是页面元素（nodeType={node_type}）",
            target.describe()
        )));
    };

    // 上限 10s（与 MCP schema 的 maximum 对齐；直接调 CLI 的超长 duration 也夹住）。
    let duration_ms = duration_ms.min(10_000);
    client.page_call("Overlay.enable", json!({})).await?;
    // 取消（任务被 abort / 看门狗）时也要把高亮清掉，别在页面上留一个永不消失的琥珀框。
    struct OverlayCleanup(CdpClient, bool);
    impl Drop for OverlayCleanup {
        fn drop(&mut self) {
            if !self.1 {
                return;
            }
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                let client = self.0.clone();
                handle.spawn(async move {
                    let _ = client.page_call("Overlay.hideHighlight", json!({})).await;
                    let _ = client.page_call("Overlay.disable", json!({})).await;
                });
            }
        }
    }
    let mut cleanup = OverlayCleanup(client.clone(), true);
    let config = json!({
        "showInfo": true,
        "contentColor": { "r": 215, "g": 160, "b": 82, "a": 0.14 },
        "borderColor": { "r": 215, "g": 160, "b": 82, "a": 0.95 },
        "paddingColor": { "r": 215, "g": 160, "b": 82, "a": 0.06 },
    });
    let shown = client
        .page_call(
            "Overlay.highlightNode",
            json!({ "backendNodeId": backend, "highlightConfig": config }),
        )
        .await;
    let result = match shown {
        Ok(_) => {
            tokio::time::sleep(std::time::Duration::from_millis(duration_ms)).await;
            let _ = client.page_call("Overlay.hideHighlight", json!({})).await;
            Ok(())
        }
        Err(e) => Err(e),
    };
    let _ = client.page_call("Overlay.disable", json!({})).await;
    cleanup.1 = false;
    result?;

    Ok(HighlightOutcome {
        tag: probe
            .get("tag")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        name: probe
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        width: probe.get("w").and_then(Value::as_f64).unwrap_or(0.0),
        height: probe.get("h").and_then(Value::as_f64).unwrap_or(0.0),
    })
}
