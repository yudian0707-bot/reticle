//! 目标解析 / 点击探针 / 录制描述（0.7.0 从 `action/mod.rs` 拆出）。
//!
//! 这些函数都只依赖注入脚本里的 `window.__ab`；常量（JS 模板）留在 `mod.rs`，
//! 子模块通过 `super::` 访问（Rust 的可见性允许子模块读祖先的私有项）。

use super::*;

/// 把目标解析成 JS 里的 `el` 变量；解析失败直接 `return` 错误对象。
///
/// ref 走 `window.__ab.resolve()`：它绑定「document + 元素身份」，
/// 失效时返回 **stale / unknown**，我们据此报错并让调用方重新 snapshot。
/// 绝不按 role/name 去猜一个「看起来一样」的元素 —— 那是误点的来源
/// （`docs/ref-egolite.md` 2.7）。
pub(crate) fn resolve_snippet(target: &Target, expect_doc: Option<&str>) -> String {
    match target {
        // `@21` / `ref=21` / `21` 三种写法都接受（seq 见 ref-egolite 的 parseRef）
        Target::Ref(n) => {
            let expect = match expect_doc {
                Some(doc) => format!(
                    "{{ docId: {} }}",
                    serde_json::to_string(doc).unwrap_or_else(|_| "null".to_string())
                ),
                None => "null".to_string(),
            };
            format!(
            "  let el = null;\n  \
             const __api = window.__ab;\n  \
             if (__api && __api.resolve) {{\n    \
             const __r = __api.resolve({n}, {expect});\n    \
             if (__r && __r.ok) el = __r.el;\n    \
             else return {{ ok: false, reason: 'ref-' + (__r ? __r.reason : 'unknown'), hint: (__r && __r.hint) || '请重新执行 snapshot' }};\n  \
             }} else {{\n    \
             const __reg = window.__abRefs;\n    \
             if (__reg && __reg.has({n})) el = __reg.get({n});\n    \
             if (!el) return {{ ok: false, reason: 'ref-stale', hint: 'stale ref @{n}；页面里还没有 S2 引擎，请重新执行 snapshot' }};\n  \
             }}"
            )
        }
        Target::Selector(sel) => {
            let literal = serde_json::to_string(sel).unwrap_or_else(|_| "\"\"".to_string());
            format!(
                "  let el = null;\n  \
                 const __spec = {literal};\n  \
                 if (__spec.slice(0, 5) === 'role=' || __spec.slice(0, 5) === 'href=' || __spec.slice(0, 5) === 'text=' || __spec.slice(0, 6) === 'xpath=') {{\n    \
                 try {{ el = __abQuery(__spec); }} catch (e) {{ return {{ ok: false, reason: 'bad-selector', hint: String((e && e.message) || e) }}; }}\n  \
                 }} else {{\n    \
                 try {{ el = document.querySelector(__spec); }} catch (e) {{ \
                 return {{ ok: false, reason: 'bad-selector', hint: String((e && e.message) || e) }}; }}\n  \
                 }}\n  \
                 if (!el) return {{ ok: false, reason: 'not-found', hint: '选择器未匹配到元素: ' + __spec }};"
            )
        }
        // `text=登录`：把整个 `text=…` 交给 __abQuery（引号/空白处理都在里面）。
        Target::Text(text) => locate_by_query(&format!("text={text}"), "text="),
        // `xpath=//button[1]`
        Target::XPath(expr) => locate_by_query(&format!("xpath={expr}"), "xpath="),
    }
}

/// `text=` / `xpath=` 这类「整串交给 `__abQuery`」的定位片段。
///
/// `label` 只用于没命中时的提示（`text=` / `xpath=`），XPath 语法错由 `try` 兜成
/// `bad-selector`（退出码 2），不做静默吞掉。
pub(crate) fn locate_by_query(spec: &str, label: &str) -> String {
    let literal = serde_json::to_string(spec).unwrap_or_else(|_| "\"\"".to_string());
    format!(
        "  let el = null;\n  \
         const __spec = {literal};\n  \
         try {{ el = __abQuery(__spec); }} catch (e) {{ return {{ ok: false, reason: 'bad-selector', hint: String((e && e.message) || e) }}; }}\n  \
         if (!el) return {{ ok: false, reason: 'not-found', hint: '{label} 未匹配到元素: ' + __spec }};"
    )
}

pub(crate) fn with_target(template: &str, target: &Target, expect_doc: Option<&str>) -> String {
    // 0.6.0：目标解析搬进 isolated world 的 `window.__ab.resolveTarget`，
    // 单次动作只传 spec（~100B），不再每次重发 13KB 的 QUERY_HELPER_JS。
    let spec = target_spec(target);
    let expect = match expect_doc {
        Some(doc) => serde_json::to_string(&serde_json::json!({ "docId": doc }))
            .unwrap_or_else(|_| "null".into()),
        None => "null".to_string(),
    };
    let snippet = format!(
        "  let el = null;
  {{
    const __api = window.__ab;
             if (!__api || !__api.resolveTarget) return {{ ok: false, reason: 'no-query-api', hint: '查询助手未注入' }};
             const __t = __api.resolveTarget({spec}, {expect});
             if (!__t || !__t.ok) return {{ ok: false, reason: (__t && __t.reason) || 'not-found', hint: (__t && __t.hint) || '未匹配到目标' }};
             el = __t.el;
  }}"
    );
    template.replace("/*TARGET*/", &snippet)
}

/// `Target` → 交给 `window.__ab.resolveTarget` 的字符串 spec（JSON 字面量）。
pub fn target_spec(target: &Target) -> String {
    match target {
        Target::Ref(n) => serde_json::to_string(&n.to_string()).unwrap_or_else(|_| "\"\"".into()),
        Target::Selector(s) => serde_json::to_string(s).unwrap_or_else(|_| "\"\"".into()),
        Target::Text(t) => {
            serde_json::to_string(&format!("text={t}")).unwrap_or_else(|_| "\"\"".into())
        }
        Target::XPath(x) => {
            serde_json::to_string(&format!("xpath={x}")).unwrap_or_else(|_| "\"\"".into())
        }
    }
}

/// 主世界里跑点击探针：调用 `window.__ab.probeClick`（0.7.0 起探针在注入脚本里，
/// 单次 click 只发这段 ~200B 的调用，不再重发 4.4KB 探针）。
pub(crate) fn probe_call(target: &Target, expect_doc: Option<&str>) -> String {
    let spec = target_spec(target);
    let expect = match expect_doc {
        Some(doc) => serde_json::to_string(&serde_json::json!({ "docId": doc }))
            .unwrap_or_else(|_| "null".into()),
        None => "null".to_string(),
    };
    format!(
        "(() => {{ const a = window.__ab; if (!a || !a.probeClick) return {{ ok: false, reason: 'no-query-api', hint: '查询助手未注入' }}; return a.probeClick({spec}, {expect}); }})()"
    )
}

/// 录制用：把一个目标翻译成稳定候选链（`data-testid` > `#id` > role+name > `text=` > …）。
pub async fn describe_targets(
    client: &CdpClient,
    target: &Target,
    expect_doc: Option<&str>,
) -> Result<Vec<String>> {
    let spec = target_spec(target);
    let expect = match expect_doc {
        Some(doc) => serde_json::to_string(&serde_json::json!({ "docId": doc }))
            .unwrap_or_else(|_| "null".into()),
        None => "null".to_string(),
    };
    let js = format!(
        "JSON.stringify((window.__ab && window.__ab.describeTarget) ? window.__ab.describeTarget({spec}, {expect}) : null)"
    );
    let value = client.evaluate_isolated(&js).await?;
    let parsed: Value = match value.as_str() {
        Some(text) => serde_json::from_str(text).unwrap_or(Value::Null),
        None => value,
    };
    let mut out: Vec<String> = parsed
        .get("targets")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    // 原始 spec 作为最后一档（CSS 直接可用；ref 已经失效，不放进去）。
    if !matches!(target, Target::Ref(_)) {
        let raw = match target {
            Target::Selector(s) => Some(s.clone()),
            Target::Text(t) => Some(format!("text={t}")),
            Target::XPath(x) => Some(format!("xpath={x}")),
            Target::Ref(_) => None,
        };
        if let Some(raw) = raw {
            if !out.contains(&raw) {
                out.push(raw);
            }
        }
    }
    Ok(out)
}

/// 子 frame 用：把 13KB 查询助手内联进去（frame 里不一定有最新引擎，且这里不是热路径）。
pub(crate) fn with_target_inline(
    template: &str,
    target: &Target,
    expect_doc: Option<&str>,
) -> String {
    let snippet = format!("{QUERY_HELPER_JS}{}", resolve_snippet(target, expect_doc));
    template.replace("/*TARGET*/", &snippet)
}

/// 确保页面（isolated world）里有 `window.__ab.resolveTarget`；没有就把引擎补注一次。
pub async fn ensure_query_api(client: &CdpClient) -> Result<()> {
    let has = client
        .evaluate_isolated("!!(window.__ab && window.__ab.resolveTarget)")
        .await?;
    if has.as_bool() == Some(true) {
        return Ok(());
    }
    client
        .evaluate_isolated(crate::snapshot::INJECTED_JS)
        .await?;
    Ok(())
}

/// 一次注入里解析**两个**目标（拖拽的 from / to）。
///
/// 查询助手只注入一份（`const __abQuery` 重复声明会 SyntaxError），两个 resolve 片段
/// 各自裹在箭头函数里 —— 片段里的 `return {ok:false,…}` 只会退出那层箭头函数。
pub(crate) fn with_two_targets(template: &str, from: &Target, to: &Target) -> String {
    template
        .replace("/*HELPER*/", QUERY_HELPER_JS)
        .replace("/*TARGET_FROM*/", &resolve_snippet(from, None))
        .replace("/*TARGET_TO*/", &resolve_snippet(to, None))
}

/// 把 JS 返回的 `{ok:false,reason,hint}` 转成对应退出码的错误。
pub(crate) fn to_error(value: &Value, action: &str, target: &Target) -> AbError {
    let reason = value
        .get("reason")
        .and_then(Value::as_str)
        .unwrap_or("unknown");
    let hint = value.get("hint").and_then(Value::as_str).unwrap_or("");
    let detail = format!(
        "{action} {} 失败: {reason}{}",
        target.describe(),
        if hint.is_empty() {
            String::new()
        } else {
            format!(" ({hint})")
        }
    );
    match reason {
        "ref-missing" | "ref-stale" | "ref-unknown" | "detached" | "not-found" | "obscured"
        | "not-visible" | "option-not-found" => AbError::ElementNotFound(detail),
        "bad-selector" => AbError::BadArg(detail),
        "not-editable" => AbError::BadArg(detail),
        "not-select" => AbError::BadArg(detail),
        "not-file-input" => AbError::BadArg(detail),
        "option-ambiguous" => AbError::BadArg(detail),
        _ => AbError::Other(detail),
    }
}

/// GUI Aim 模式（0.8.0）：按视口坐标取元素并返回检视信息（tag / role / name / ref / targets / rect）。
///
/// 坐标是页面 CSS 像素（GUI 已经把画布坐标按缩放换算好）。
pub async fn inspect_point(client: &CdpClient, x: f64, y: f64) -> Result<Value> {
    ensure_query_api(client).await?;
    let js = format!(
        r#"JSON.stringify((window.__ab && window.__ab.inspectAt) ? window.__ab.inspectAt({x}, {y}) : null)"#
    );
    let value = client.evaluate_isolated(&js).await?;
    let parsed: Value = match value.as_str() {
        Some(text) => serde_json::from_str(text).unwrap_or(Value::Null),
        None => value,
    };
    if parsed.is_null() {
        return Err(AbError::Other(
            "inspectAt 不可用（页面尚未注入查询引擎，或注入脚本版本过旧）".to_string(),
        ));
    }
    Ok(parsed)
}

/// GUI Aim 模式：用品牌琥珀色 Overlay 高亮坐标处的元素。
///
/// 零 DOM 注入；高亮一直保留到下一次 `highlight_point` / `clear_highlight`。
pub async fn highlight_point(client: &CdpClient, x: f64, y: f64) -> Result<()> {
    ensure_query_api(client).await?;
    let js = format!(
        r#"(() => {{ const el = (window.__ab && window.__ab.elementAtPoint) ? window.__ab.elementAtPoint({x}, {y}) : null; return el || null; }})()"#
    );
    let object_id = client.evaluate_isolated_object(&js, "ab-inspect").await?;
    let Some(object_id) = object_id else {
        return Ok(());
    };
    let described = client
        .page_call("DOM.describeNode", json!({ "objectId": object_id }))
        .await;
    // 句柄用完就放，别把页面对象钉在 CDP 的 objectGroup 里。
    let _ = client
        .page_call(
            "Runtime.releaseObjectGroup",
            json!({ "objectGroup": "ab-inspect" }),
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
        return Ok(());
    };
    client.page_call("Overlay.enable", json!({})).await?;
    let config = json!({
        "showInfo": false,
        "contentColor": { "r": 215, "g": 160, "b": 82, "a": 0.16 },
        "borderColor": { "r": 215, "g": 160, "b": 82, "a": 0.95 },
        "paddingColor": { "r": 215, "g": 160, "b": 82, "a": 0.08 },
    });
    client
        .page_call(
            "Overlay.highlightNode",
            json!({ "backendNodeId": backend, "highlightConfig": config }),
        )
        .await?;
    Ok(())
}

/// 按选择器高亮（Aim 检视卡与琥珀框必须是同一个元素）。
pub async fn highlight_selector(client: &CdpClient, selector: &str) -> Result<()> {
    if selector.trim().is_empty() {
        return Err(AbError::BadArg("空选择器".to_string()));
    }
    let doc = client
        .page_call("DOM.getDocument", json!({ "depth": 0 }))
        .await?;
    let root = doc
        .pointer("/root/nodeId")
        .and_then(Value::as_u64)
        .ok_or_else(|| AbError::BadArg("DOM.getDocument 没有 root".to_string()))?;
    let found = client
        .page_call(
            "DOM.querySelector",
            json!({ "nodeId": root, "selector": selector }),
        )
        .await?;
    let node = found.get("nodeId").and_then(Value::as_u64).unwrap_or(0);
    if node == 0 {
        return Err(AbError::BadArg(format!("选择器没命中: {selector}")));
    }
    client.page_call("Overlay.enable", json!({})).await?;
    let config = json!({
        "showInfo": false,
        "contentColor": { "r": 215, "g": 160, "b": 82, "a": 0.16 },
        "borderColor": { "r": 227, "g": 179, "b": 106, "a": 0.98 },
        "paddingColor": { "r": 215, "g": 160, "b": 82, "a": 0.08 },
    });
    client
        .page_call(
            "Overlay.highlightNode",
            json!({ "nodeId": node, "highlightConfig": config }),
        )
        .await?;
    Ok(())
}

/// 清除 Aim 高亮。
pub async fn clear_highlight(client: &CdpClient) -> Result<()> {
    let _ = client.page_call("Overlay.hideHighlight", json!({})).await;
    let _ = client.page_call("Overlay.disable", json!({})).await;
    Ok(())
}
