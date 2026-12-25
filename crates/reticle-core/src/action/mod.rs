//! 动作层：click / type / press / scroll / screenshot。
//!
//! 约定：
//! - 元素定位优先走 ref 表（`window.__abRefs`，由 snapshot 建立），其次 CSS 选择器；
//! - 鼠标类动作走 `Input.dispatchMouseEvent` 真实坐标点击，坐标不可用时回退 DOM `el.click()`；
//! - 输入走 `Input.insertText`（触发真实 input 事件），值不一致时回退原生 setter 兜底
//!   （React 等受控组件只认原生 setter + input 事件）。

use std::path::{Path, PathBuf};

use base64::Engine as _;
use serde_json::{json, Value};

use crate::cdp::CdpClient;
use crate::error::{AbError, Result};
use crate::paths;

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

/// 把目标解析成 JS 里的 `el` 变量；解析失败直接 `return` 错误对象。
///
/// ref 走 `window.__ab.resolve()`：它绑定「document + 元素身份」，
/// 失效时返回 **stale / unknown**，我们据此报错并让调用方重新 snapshot。
/// 绝不按 role/name 去猜一个「看起来一样」的元素 —— 那是误点的来源
/// （`docs/ref-egolite.md` 2.7）。
fn resolve_snippet(target: &Target, expect_doc: Option<&str>) -> String {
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
fn locate_by_query(spec: &str, label: &str) -> String {
    let literal = serde_json::to_string(spec).unwrap_or_else(|_| "\"\"".to_string());
    format!(
        "  let el = null;\n  \
         const __spec = {literal};\n  \
         try {{ el = __abQuery(__spec); }} catch (e) {{ return {{ ok: false, reason: 'bad-selector', hint: String((e && e.message) || e) }}; }}\n  \
         if (!el) return {{ ok: false, reason: 'not-found', hint: '{label} 未匹配到元素: ' + __spec }};"
    )
}

/// `role=` / `href=` / `text=` / `xpath=` 这几种定位形式（snapshot 里 `loc=` 的简化版）。
///
/// 注入到每个动作脚本前面：
/// - `role=button[name="Sign in"]`（精确名）与 `role=button[name*="Sign"]`（片段）；
/// - `href=https://…`（属性值或绝对地址相等）；
/// - `text=登录`（按可见文字，`text="Sign in"` 带引号也收，允许只写文字的一部分）；
/// - `xpath=//button[1]`（XPath 表达式，命中元素或文本节点——文本节点取宿主元素）。
const QUERY_HELPER_JS: &str = r#"
  const __abQuery = (spec) => {
    if (!spec) return null;
    const norm = (s) => String(s == null ? '' : s).replace(/[\s\u00a0\u200b-\u200f]+/g, ' ').trim();
    const visible = (el) => {
      if (!el || !el.isConnected) return false;
      let cs = null;
      try { cs = window.getComputedStyle(el); } catch (e) { return false; }
      if (!cs || cs.display === 'none' || cs.visibility === 'hidden' || cs.visibility === 'collapse') return false;
      const r = el.getBoundingClientRect();
      return r.width >= 1 && r.height >= 1;
    };
    if (spec.slice(0, 5) === 'href=') {
      const want = spec.slice(5);
      const all = document.querySelectorAll('a[href]');
      for (const a of all) if (String(a.href) === want || String(a.getAttribute('href')) === want) return a;
      return null;
    }
    if (spec.slice(0, 5) === 'text=') {
      let want = spec.slice(5).trim();
      if (want.length > 1) {
        const q = want[0];
        if ((q === '"' || q === "'") && want[want.length - 1] === q) want = want.slice(1, -1);
      }
      const needle = norm(want);
      if (!needle) return null;
      // 命中的候选里取「文字最短」的那个 = 最内层的匹配元素（按钮里的 span 胜过外层 div）。
      const pick = (selector) => {
        let best = null;
        let bestLen = Infinity;
        for (const el of document.querySelectorAll(selector)) {
          if (!visible(el)) continue;
          const text = norm(el.innerText || el.value || el.getAttribute('aria-label') || el.getAttribute('placeholder') || '');
          if (!text || text.indexOf(needle) < 0) continue;
          if (text.length < bestLen) { best = el; bestLen = text.length; }
        }
        return best;
      };
      // 先在可交互元素里找（别点到装饰性 div），找不到再放宽到任意元素。
      return pick('a,button,input,select,textarea,label,summary,option,[role],[onclick],[contenteditable]')
        || pick('h1,h2,h3,h4,h5,h6,div,span,p,li,td,th,img,svg');
    }
    if (spec.slice(0, 6) === 'xpath=') {
      const node = document.evaluate(spec.slice(6), document, null, XPathResult.FIRST_ORDERED_NODE_TYPE, null).singleNodeValue;
      if (!node) return null;
      if (node.nodeType === 3) return node.parentElement;
      if (node.nodeType !== 1) return null;
      return node;
    }
    const m = /^role=([a-z]+)(?:\[name(\*?)=("(?:\\.|[^"\\])*")\])?$/i.exec(spec);
    if (!m) return null;
    const role = m[1].toLowerCase();
    const fuzzy = m[2] === '*';
    const want = m[3] ? JSON.parse(m[3]) : '';
    const implicit = (el) => {
      const t = el.tagName;
      if (t === 'A') return 'link';
      if (t === 'BUTTON' || t === 'SUMMARY') return 'button';
      if (t === 'SELECT') return 'combobox';
      if (t === 'TEXTAREA') return 'textbox';
      if (t === 'INPUT') {
        const ty = String(el.type || 'text').toLowerCase();
        if (ty === 'submit' || ty === 'button' || ty === 'reset') return 'button';
        if (ty === 'checkbox') return 'checkbox';
        if (ty === 'radio') return 'radio';
        return 'textbox';
      }
      return '';
    };
    const nodes = document.querySelectorAll('a[href],button,input,select,textarea,summary,[role],[onclick],[contenteditable]');
    for (const el of nodes) {
      const r = (el.getAttribute('role') || implicit(el) || '').toLowerCase();
      if (r !== role) continue;
      if (!want) return el;
      const name = norm(el.getAttribute('aria-label') || el.innerText || el.value || el.getAttribute('placeholder') || '');
      if (fuzzy ? name.indexOf(want) >= 0 : name === want) return el;
    }
    return null;
  };
"#;

/// 点击前的**一次注入**里做完所有可点性检查（对齐 ego 「click 需要 enabled + 真实 hit target」）：
///
/// 1. 解析 ref/选择器 → 元素还在（`detached` 单独报）；
/// 2. 渲染检查：`display:none` / `visibility:hidden` / 宽高 < 1 → `not-visible`；
/// 3. enabled：`disabled` / `aria-disabled=true` / 祖先 `[inert]` → 回 `disabled:true`；
/// 4. **真实命中**：`scrollIntoView` 后在 rect 内取候选点逐个 `elementFromPoint`
///    （穿透 open shadow root），命中元素本身或其后代才算可点；
/// 5. 危险动作识别（与 `--approve` 闸门配套）。
///
/// 全部在一个 `Runtime.evaluate` 往返里完成，命中点 x/y 直接就是鼠标事件要派发的坐标；
/// 找不到任何可命中点就报 `obscured`（带上挡住它的元素），**绝不退化成 DOM click 误点别的元素**。
const CLICK_PROBE_JS: &str = r#"(() => {
  'use strict';
/*TARGET*/
  if (!el.isConnected) return { ok: false, reason: 'detached', hint: '元素已从 DOM 移除，请重新执行 snapshot' };
  const tag = String(el.tagName || '');
  const type = String(el.type || '').toLowerCase();
  const name = String(el.innerText || el.value || el.getAttribute('aria-label') || '').trim().slice(0, 60);
  // 危险动作识别（与 --approve 闸门配套）：
  //   * 付款/删除类词：只看元素名字（含 value/aria-label），无条件危险；
  //   * submit/confirm/save 类词：只有「会提交表单的控件」+ 名字里带这些词才算危险。
  // 注意不要拿 `type="submit"` 参与正则 —— 否则所有登录表单都会被当成危险动作，
  // 闸门就失去意义了。
  const nameText = (name + ' ' + tag).toLowerCase();
  const highRisk = /pay|purchase|checkout|buy|delete|remove|支付|付款|购买|下单|删除|移除/i.test(nameText);
  const midRisk = /submit|send|confirm|save|提交|确认|保存|发送/i.test(name);
  const submitsForm = !!el.form && (tag === 'INPUT' ? type === 'submit' : (tag === 'BUTTON' && type === 'submit'));
  const danger = highRisk || (submitsForm && midRisk);
  const reason = highRisk ? '付款/删除类操作' : (danger ? '会提交表单' : '');

  const disabled = el.disabled === true
    || String(el.getAttribute('aria-disabled') || '').toLowerCase() === 'true'
    || (typeof el.closest === 'function' && !!el.closest('[inert]'));

  try { el.scrollIntoView({ block: 'center', inline: 'center' }); } catch (e) {}
  const r = el.getBoundingClientRect();
  const vw = window.innerWidth || 0;
  const vh = window.innerHeight || 0;

  let cs = null;
  try { cs = window.getComputedStyle(el); } catch (e) {}
  const invisible = !cs
    || cs.display === 'none'
    || cs.visibility === 'hidden'
    || cs.visibility === 'collapse'
    || r.width < 1
    || r.height < 1;
  if (invisible) {
    return {
      ok: false,
      reason: 'not-visible',
      hint: '元素不可见或无尺寸（display:none / visibility:hidden / 宽高 < 1）: ' + tag,
      tag, name, disabled, danger, danger_reason: reason
    };
  }

  const hitAt = (px, py) => {
    let h = null;
    try { h = document.elementFromPoint(px, py); } catch (e) { return null; }
    for (let i = 0; i < 8 && h && h.shadowRoot; i++) {
      let inner = null;
      try { inner = h.shadowRoot.elementFromPoint(px, py); } catch (e) { inner = null; }
      if (!inner || inner === h) break;
      h = inner;
    }
    return h;
  };
  const isHit = (h) => !!h && (h === el || el.contains(h));
  const describe = (h) => {
    if (!h) return '(视口外)';
    const t = String(h.tagName || '(unknown)').toLowerCase();
    const id = h.id ? '#' + h.id : '';
    let cls = '';
    try {
      if (typeof h.className === 'string' && h.className.trim()) {
        cls = '.' + h.className.trim().split(/\s+/).slice(0, 2).join('.');
      }
    } catch (e) {}
    return t + id + cls;
  };

  // 候选点：中心优先，再 25%/75%/10%/90% 的九宫格（大元素被固定头/浮动条盖住一角时仍可点）。
  const FRACS = [0.5, 0.25, 0.75, 0.1, 0.9];
  let px = 0;
  let py = 0;
  let found = false;
  for (let yi = 0; yi < FRACS.length && !found; yi++) {
    for (let xi = 0; xi < FRACS.length && !found; xi++) {
      const cx = r.left + r.width * FRACS[xi];
      const cy = r.top + r.height * FRACS[yi];
      if (cx < 0 || cy < 0 || cx >= vw || cy >= vh) continue;
      if (isHit(hitAt(cx, cy))) { px = cx; py = cy; found = true; }
    }
  }
  if (!found) {
    const cx = Math.max(0, Math.min(vw - 1, r.left + r.width / 2));
    const cy = Math.max(0, Math.min(vh - 1, r.top + r.height / 2));
    const blocker = hitAt(cx, cy);
    const inView = r.right > 0 && r.bottom > 0 && r.left < vw && r.top < vh;
    return {
      ok: false,
      reason: 'obscured',
      hint: inView
        ? ('没有可命中的点：中心被 ' + describe(blocker) + ' 盖住或拦截（换个可点区域/关掉遮挡后重试）')
        : '元素整体在视口外（滚动后仍不可见）',
      blocked_by: describe(blocker),
      tag, name, disabled, danger, danger_reason: reason
    };
  }
  return {
    ok: true,
    x: px,
    y: py,
    w: r.width,
    h: r.height,
    tag: tag,
    name: name,
    disabled: disabled,
    danger: danger,
    danger_reason: reason
  };
})()"#;

const TYPE_PREPARE_JS: &str = r#"(() => {
  'use strict';
/*TARGET*/
  if (!el.isConnected) return { ok: false, reason: 'detached', hint: '元素已从 DOM 移除，请重新执行 snapshot' };
  const tag = String(el.tagName || '');
  const editable = el.isContentEditable === true || tag === 'INPUT' || tag === 'TEXTAREA';
  if (!editable) return { ok: false, reason: 'not-editable', hint: '元素不可输入: ' + tag };
  try { el.scrollIntoView({ block: 'center' }); } catch (e) {}
  try { el.focus(); } catch (e) {}
  if (el.isContentEditable) {
    el.textContent = '';
  } else {
    const proto = tag === 'TEXTAREA' ? HTMLTextAreaElement.prototype : HTMLInputElement.prototype;
    const desc = Object.getOwnPropertyDescriptor(proto, 'value');
    if (desc && desc.set) { desc.set.call(el, ''); } else { el.value = ''; }
    el.dispatchEvent(new Event('input', { bubbles: true }));
  }
  return { ok: true, tag: tag };
})()"#;

const TYPE_READ_JS: &str = r#"(() => {
  'use strict';
/*TARGET*/
  const actual = el.isContentEditable === true
    ? String(el.textContent || '')
    : String(el.value === undefined || el.value === null ? '' : el.value);
  return { ok: true, value: actual };
})()"#;

const TYPE_FORCE_JS: &str = r#"(() => {
  'use strict';
/*TARGET*/
  const tag = String(el.tagName || '');
  const text = /*TEXT*/;
  try { el.focus(); } catch (e) {}
  if (el.isContentEditable) {
    el.textContent = text;
    el.dispatchEvent(new InputEvent('input', { bubbles: true, data: text }));
  } else {
    const proto = tag === 'TEXTAREA' ? HTMLTextAreaElement.prototype : HTMLInputElement.prototype;
    const desc = Object.getOwnPropertyDescriptor(proto, 'value');
    if (desc && desc.set) { desc.set.call(el, text); } else { el.value = text; }
    el.dispatchEvent(new Event('input', { bubbles: true }));
    el.dispatchEvent(new Event('change', { bubbles: true }));
  }
  return { ok: true, value: text };
})()"#;

const SCROLL_JS: &str = r#"(() => {
  'use strict';
  const el = document.scrollingElement || document.documentElement;
  const before = Number(window.scrollY || (el && el.scrollTop) || 0);
  const viewport = Number(window.innerHeight || 0);
  const full = Number((el && el.scrollHeight) || 0);
  const max = Math.max(0, full - viewport);
  const mode = /*MODE*/;
  const amount = /*AMOUNT*/;
  let target = before;
  if (mode === 'top') target = 0;
  else if (mode === 'bottom') target = max;
  else if (mode === 'down' || mode === 'by') target = Math.min(max, before + amount);
  else if (mode === 'up') target = Math.max(0, before - amount);
  window.scrollTo(0, target);
  const after = Number(window.scrollY || (el && el.scrollTop) || 0);
  return { ok: true, before: before, after: after, max: max, viewport: viewport };
})()"#;

fn with_target(template: &str, target: &Target, expect_doc: Option<&str>) -> String {
    // 0.6.0：目标解析搬进 isolated world 的 `window.__ab.resolveTarget`，
    // 单次动作只传 spec（~100B），不再每次重发 13KB 的 QUERY_HELPER_JS。
    let spec = match target {
        Target::Ref(n) => serde_json::to_string(&n.to_string()).unwrap_or_else(|_| "\"\"".into()),
        Target::Selector(s) => serde_json::to_string(s).unwrap_or_else(|_| "\"\"".into()),
        Target::Text(t) => {
            serde_json::to_string(&format!("text={t}")).unwrap_or_else(|_| "\"\"".into())
        }
        Target::XPath(x) => {
            serde_json::to_string(&format!("xpath={x}")).unwrap_or_else(|_| "\"\"".into())
        }
    };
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

/// 子 frame 用：把 13KB 查询助手内联进去（frame 里不一定有最新引擎，且这里不是热路径）。
fn with_target_inline(template: &str, target: &Target, expect_doc: Option<&str>) -> String {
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
fn with_two_targets(template: &str, from: &Target, to: &Target) -> String {
    template
        .replace("/*HELPER*/", QUERY_HELPER_JS)
        .replace("/*TARGET_FROM*/", &resolve_snippet(from, None))
        .replace("/*TARGET_TO*/", &resolve_snippet(to, None))
}

/// 把 JS 返回的 `{ok:false,reason,hint}` 转成对应退出码的错误。
fn to_error(value: &Value, action: &str, target: &Target) -> AbError {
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

/// 点击结果。
#[derive(Debug, Clone)]
pub struct ClickOutcome {
    /// `mouse`（真实坐标点击）或 `dom`（DOM click 回退）
    pub mode: &'static str,
    /// 元素标签名
    pub tag: String,
    /// 元素可见名字
    pub name: String,
    /// 是否被安全闸门判定为危险动作（已 `--approve` 才会真正点下去）
    pub danger: bool,
    /// 危险原因（`danger=false` 时为空）
    pub danger_reason: String,
}

/// 危险动作的审批方式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Approval {
    /// 不审批：危险动作直接拒绝（退出码 5）
    Deny,
    /// 调用方已显式确认（CLI `--approve` / MCP `"approve": true`）
    Auto,
    /// 等 GUI 里的人点「批准/拒绝」；GUI 不在线或超时都按拒绝处理
    Gui,
}

impl Approval {
    /// `--approve` 的取值：`false` → Deny，`true` → Auto，`gui` → Gui。
    pub fn from_flag(raw: &str) -> Result<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "" | "false" | "no" | "0" => Ok(Approval::Deny),
            "true" | "yes" | "1" => Ok(Approval::Auto),
            "gui" => Ok(Approval::Gui),
            other => Err(AbError::BadArg(format!(
                "--approve 只接受 true / false / gui，收到: {other}"
            ))),
        }
    }
}

/// 点击一个元素。
///
/// `expect_doc`：最近一次快照所属的文档身份（`Snapshot::doc_id`）。传了它，
/// 引擎会先校验 ref 是不是**当前文档**发出的，跨文档的旧 ref 一律判 stale。
/// S7：ref 落在子 frame 里时，把点击投递到该 frame 的上下文。
///
/// 为什么不复用真实鼠标点击：跨进程 frame 的鼠标坐标要把 iframe 在父文档里的
/// 位置和 frame 内的位置叠加，还要处理缩放/滚动，跨版本不稳；这里用 frame 内的
/// DOM click（`el.click()`），语义与 `mode:"dom"` 的回退路径一致。
/// 安全闸门（危险动作）在点击之前拦，规则与主 frame 完全相同。
pub async fn click_in_frame(
    client: &CdpClient,
    frame_id: &str,
    target: &Target,
    approval: Approval,
    space: &str,
) -> Result<ClickOutcome> {
    use crate::snapshot::frames;
    let probe = frames::eval_in_frame(
        client,
        frame_id,
        &with_target_inline(CLICK_PROBE_JS, target, None),
    )
    .await?;
    if probe.get("ok").and_then(Value::as_bool) != Some(true) {
        return Err(to_error(&probe, "click", target));
    }
    if probe.get("disabled").and_then(Value::as_bool) == Some(true) {
        return Err(AbError::Other(format!(
            "click {}: 元素处于 disabled 状态",
            target.describe()
        )));
    }
    let (danger, danger_reason) = danger_gate(&probe, target, approval, space, "CLICK").await?;
    let clicked = frames::eval_in_frame(
        client,
        frame_id,
        &with_target_inline(FRAME_CLICK_JS, target, None),
    )
    .await?;
    if clicked.get("ok").and_then(Value::as_bool) != Some(true) {
        return Err(to_error(&clicked, "click", target));
    }
    Ok(ClickOutcome {
        mode: "frame",
        tag: clicked
            .get("tag")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        name: clicked
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        danger,
        danger_reason,
    })
}

/// frame 内点击（与主 frame 的 probe 同一套检查，但落点用 DOM click，不需要坐标）。
const FRAME_CLICK_JS: &str = r#"(() => {
  'use strict';
/*TARGET*/
  if (!el.isConnected) return { ok: false, reason: 'detached', hint: '元素已从 DOM 移除，请重新执行 snapshot' };
  try { el.scrollIntoView({ block: 'center', inline: 'center' }); } catch (e) {}
  const tag = String(el.tagName || '');
  const name = String(el.innerText || el.value || el.getAttribute('aria-label') || '').trim().slice(0, 60);
  try { if (el.focus) el.focus(); } catch (e) {}
  try { el.click(); } catch (e) { return { ok: false, reason: 'click-failed', hint: String((e && e.message) || e) }; }
  return { ok: true, tag, name };
})()"#;

pub async fn click(
    client: &CdpClient,
    target: &Target,
    expect_doc: Option<&str>,
    approval: Approval,
    space: &str,
) -> Result<ClickOutcome> {
    // 引擎在 isolated world：探针（解析 ref / 读 __ab）必须去那个 world 里跑。
    let probe = client
        .evaluate_isolated(&with_target(CLICK_PROBE_JS, target, expect_doc))
        .await?;
    if probe.get("ok").and_then(Value::as_bool) != Some(true) {
        return Err(to_error(&probe, "click", target));
    }
    if probe.get("disabled").and_then(Value::as_bool) == Some(true) {
        return Err(AbError::Other(format!(
            "click {}: 元素处于 disabled 状态",
            target.describe()
        )));
    }
    // 安全闸门：危险动作（付款/删除、会提交表单的 submit/confirm/save）默认拒绝。
    // 必须在真正派发鼠标事件之前拦，否则「拒绝」已经点了。
    let (danger, danger_reason) = danger_gate(&probe, target, approval, space, "CLICK").await?;

    let x = probe.get("x").and_then(Value::as_f64).unwrap_or(0.0);
    let y = probe.get("y").and_then(Value::as_f64).unwrap_or(0.0);
    let w = probe.get("w").and_then(Value::as_f64).unwrap_or(0.0);
    let h = probe.get("h").and_then(Value::as_f64).unwrap_or(0.0);
    let tag = probe
        .get("tag")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let name = probe
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();

    let before_url = client.current_url().await.unwrap_or_default();
    let _ = (w, h);

    // probe 已经给出一个真实命中点（`elementFromPoint` 命中的是元素本身或其后代），
    // 不再有「坐标退化 → DOM click 回退」：那条路会在遮挡时点到别的元素。
    // 真实鼠标事件序列：move → press → release
    dispatch_mouse(client, "mouseMoved", x, y, 0).await?;
    dispatch_mouse(client, "mousePressed", x, y, 1).await?;
    dispatch_mouse(client, "mouseReleased", x, y, 1).await?;
    settle(client, &before_url).await;
    Ok(ClickOutcome {
        mode: "mouse",
        tag,
        name,
        danger,
        danger_reason,
    })
}

/// 只做「危险动作」判定，**不点击**（MCP 的 MRTR 第一轮用）。
///
/// 与 [`click`] 共用同一份探针：元素不可见 / 被遮挡 / 不存在时照样报错（语义与点击一致），
/// 省得「审批问了一个点不了的元素」。返回 `(danger, danger_reason)`。
pub async fn probe_danger(
    client: &CdpClient,
    target: &Target,
    expect_doc: Option<&str>,
) -> Result<(bool, String)> {
    let probe = client
        .evaluate_isolated(&with_target(CLICK_PROBE_JS, target, expect_doc))
        .await?;
    if probe.get("ok").and_then(Value::as_bool) != Some(true) {
        return Err(to_error(&probe, "click", target));
    }
    Ok((
        probe
            .get("danger")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        probe
            .get("danger_reason")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
    ))
}

/// 子 frame 里的危险预检（`ref` 属于 iframe/OOPIF 时用）。
///
/// 语义与 [`probe_danger`] 一致，只是 probe 在那个 frame 的 isolated world 里跑：
/// 主世界的 `with_target` 找不到子 frame 的 ref，预检会误报「元素未找到」，
/// 进而让 MCP 的 MRTR 第一轮直接失败。
pub async fn probe_danger_in_frame(
    client: &CdpClient,
    frame_id: &str,
    target: &Target,
) -> Result<(bool, String)> {
    use crate::snapshot::frames;
    let probe = frames::eval_in_frame(
        client,
        frame_id,
        &with_target_inline(CLICK_PROBE_JS, target, None),
    )
    .await?;
    if probe.get("ok").and_then(Value::as_bool) != Some(true) {
        return Err(to_error(&probe, "click", target));
    }
    Ok((
        probe
            .get("danger")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        probe
            .get("danger_reason")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
    ))
}

/// 危险动作闸门：probe 已经带了 `danger` / `danger_reason`，这里按 `approval` 决定
/// 放行 / 拒绝（退出码 5）/ 交 GUI 审批（60 s 超时按拒绝）。返回 `(danger, 原因)`。
///
/// 抽出来给 click / frame 内 click / dblclick 共用：三处的判定与文案必须一致，
/// 各写一遍迟早漂移。
async fn danger_gate(
    probe: &Value,
    target: &Target,
    approval: Approval,
    space: &str,
    label: &str,
) -> Result<(bool, String)> {
    let danger = probe
        .get("danger")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let danger_reason = probe
        .get("danger_reason")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let reason = if danger_reason.is_empty() {
        "危险动作".to_string()
    } else {
        danger_reason.clone()
    };
    if danger {
        match approval {
            Approval::Auto => {}
            Approval::Deny => {
                return Err(AbError::Policy(format!(
                    "{}（{}）；确认要执行请加 --approve（MCP: \"approve\": true），或用 --approve gui 交给 GUI 审批",
                    target.describe(),
                    reason
                )))
            }
            Approval::Gui => {
                tracing::info!(target = %target.describe(), label, "gui-approval-wait");
                crate::control::request_approval(
                    space,
                    &target.describe(),
                    &reason,
                    std::time::Duration::from_secs(60),
                )
                .await?;
                tracing::info!(target = %target.describe(), label, "gui-approval-granted");
            }
        }
    }
    Ok((danger, danger_reason))
}

/// 派发一次鼠标事件。
///
/// 注意：`button` 是「哪个键」，`buttons` 是「按下状态位掩码」——
/// `mouseReleased` 必须是 `button:"left" + buttons:0`。写成 `button:"none"` 时
/// Chrome 会当成「没有键被释放」，页面收不到 `mouseup`/`click`（踩过的坑）。
///
/// `click_count`：`mouseMoved` 传 0；单击的 press/release 传 1；双击的第二次
/// press/release 传 2（浏览器据此才认成 `dblclick`）。
async fn dispatch_mouse(
    client: &CdpClient,
    kind: &str,
    x: f64,
    y: f64,
    click_count: i64,
) -> Result<()> {
    let (button, buttons) = match kind {
        "mousePressed" => ("left", 1),
        "mouseReleased" => ("left", 0),
        _ => ("none", 0),
    };
    let params = json!({
        "type": kind,
        "x": x,
        "y": y,
        "button": button,
        "buttons": buttons,
        "clickCount": click_count,
        "modifiers": 0,
        "pointerType": "mouse",
    });
    client.page_call("Input.dispatchMouseEvent", params).await?;
    Ok(())
}

/// 拖拽过程中的一次「按住移动」：`buttons=1` 表示左键还按着，浏览器才会把它
/// 当成拖拽而不是普通移动（HTML5 的 dragstart/dragover 就靠这条）。
async fn dispatch_drag_move(client: &CdpClient, x: f64, y: f64) -> Result<()> {
    client
        .page_call(
            "Input.dispatchMouseEvent",
            json!({
                "type": "mouseMoved",
                "x": x,
                "y": y,
                "button": "none",
                "buttons": 1,
                "clickCount": 0,
                "modifiers": 0,
                "pointerType": "mouse",
            }),
        )
        .await?;
    Ok(())
}

/// 动作后给页面一个渲染帧跑完处理器；若发生了跳转则等页面就绪。
///
/// 之前是固定 `sleep(150ms)` + 一次 `current_url()`（实测 click p50 157ms 里 95% 是
/// 这段空等）。现在改成一次页面内求值：等一帧 `requestAnimationFrame` 再让一个
/// 宏任务收尾（`setTimeout 0`），顺手把 `location.href` 与 `readyState` 带回来。
///
/// - 没跳转：一次 Runtime.evaluate 往返（约一帧）就返回；
/// - 跳转了：执行上下文被销毁 → evaluate 报错 → 交给 `wait_ready` 等新页面。
///
/// 后台节流导致 rAF 不触发时用 120ms 的定时器兜底（最坏不比旧实现慢）。
async fn settle(client: &CdpClient, before_url: &str) {
    const SETTLE_PROBE_JS: &str = r#"new Promise((resolve) => {
      let done = false;
      const finish = () => {
        if (done) return;
        done = true;
        resolve({ href: String(location.href || ''), ready: String(document.readyState || '') });
      };
      requestAnimationFrame(() => setTimeout(finish, 0));
      setTimeout(finish, 120);
    })"#;
    match client.evaluate_isolated(SETTLE_PROBE_JS).await {
        Ok(v) => {
            let href = v.get("href").and_then(Value::as_str).unwrap_or_default();
            let ready = v.get("ready").and_then(Value::as_str).unwrap_or_default();
            if href != before_url || ready != "complete" {
                let _ = client.wait_ready().await;
            }
        }
        // 执行上下文被销毁（多半是跳转了）或求值失败 → 等新页面就绪。
        Err(_) => {
            let _ = client.wait_ready().await;
        }
    }
}

/// 元素中心的视口坐标（hover / dblclick 用）。
#[derive(Debug, Clone)]
pub struct PointOutcome {
    /// 视口坐标 x
    pub x: f64,
    /// 视口坐标 y
    pub y: f64,
    /// 元素标签名
    pub tag: String,
    /// 元素可见名字
    pub name: String,
}

fn probe_point(probe: &Value) -> PointOutcome {
    PointOutcome {
        x: probe.get("x").and_then(Value::as_f64).unwrap_or(0.0),
        y: probe.get("y").and_then(Value::as_f64).unwrap_or(0.0),
        tag: probe
            .get("tag")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        name: probe
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
    }
}

/// 把鼠标移到元素中心（只派发 `mouseMoved`，不按下、不点击）。
///
/// 用与 [`click`] 同一份 probe：元素不可见 / 在视口外 / 被遮挡时如实报错，而不是
/// 「移到一个其实不在那儿的位置」。`disabled` 不拦 —— 禁用元素也能 hover。
pub async fn hover(
    client: &CdpClient,
    target: &Target,
    expect_doc: Option<&str>,
) -> Result<PointOutcome> {
    // 引擎在 isolated world：探针（解析 ref / 读 __ab）必须去那个 world 里跑。
    let probe = client
        .evaluate_isolated(&with_target(CLICK_PROBE_JS, target, expect_doc))
        .await?;
    if probe.get("ok").and_then(Value::as_bool) != Some(true) {
        return Err(to_error(&probe, "hover", target));
    }
    let point = probe_point(&probe);
    dispatch_mouse(client, "mouseMoved", point.x, point.y, 0).await?;
    // 给 mouseover / hover 菜单的处理器一点时间跑（不改变「不点击」的语义）。
    tokio::time::sleep(std::time::Duration::from_millis(80)).await;
    Ok(point)
}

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
    const HIGHLIGHT_OBJECT_JS: &str = r#"(() => {
  'use strict';
/*TARGET*/
  return el;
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

    client.page_call("Overlay.enable", json!({})).await?;
    let config = json!({
        "showInfo": false,
        "contentColor": { "r": 111, "g": 168, "b": 220, "a": 0.35 },
        "borderColor": { "r": 255, "g": 140, "b": 0, "a": 0.9 },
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

/// 双击一个元素。
///
/// 事件序列：move → press(1)/release(1) → press(2)/release(2)。第二次的
/// `clickCount=2` 是浏览器认成 `dblclick` 的依据；漏了它页面只会收到两次单击。
/// 危险动作闸门与 [`click`] 完全相同（双击「付款」也是付款）。
pub async fn dblclick(
    client: &CdpClient,
    target: &Target,
    expect_doc: Option<&str>,
    approval: Approval,
    space: &str,
) -> Result<ClickOutcome> {
    // 引擎在 isolated world：探针（解析 ref / 读 __ab）必须去那个 world 里跑。
    let probe = client
        .evaluate_isolated(&with_target(CLICK_PROBE_JS, target, expect_doc))
        .await?;
    if probe.get("ok").and_then(Value::as_bool) != Some(true) {
        return Err(to_error(&probe, "dblclick", target));
    }
    if probe.get("disabled").and_then(Value::as_bool) == Some(true) {
        return Err(AbError::Other(format!(
            "dblclick {}: 元素处于 disabled 状态",
            target.describe()
        )));
    }
    let (danger, danger_reason) = danger_gate(&probe, target, approval, space, "DBLCLICK").await?;
    let point = probe_point(&probe);
    let before_url = client.current_url().await.unwrap_or_default();
    dispatch_mouse(client, "mouseMoved", point.x, point.y, 0).await?;
    dispatch_mouse(client, "mousePressed", point.x, point.y, 1).await?;
    dispatch_mouse(client, "mouseReleased", point.x, point.y, 1).await?;
    dispatch_mouse(client, "mousePressed", point.x, point.y, 2).await?;
    dispatch_mouse(client, "mouseReleased", point.x, point.y, 2).await?;
    settle(client, &before_url).await;
    Ok(ClickOutcome {
        mode: "mouse",
        tag: point.tag,
        name: point.name,
        danger,
        danger_reason,
    })
}

/// 拖拽结果（起点 → 终点，视口坐标）。
#[derive(Debug, Clone)]
pub struct DragOutcome {
    /// 起点 x
    pub from_x: f64,
    /// 起点 y
    pub from_y: f64,
    /// 终点 x
    pub to_x: f64,
    /// 终点 y
    pub to_y: f64,
    /// 起点元素标签
    pub from_tag: String,
    /// 起点元素名字
    pub from_name: String,
    /// 终点元素标签
    pub to_tag: String,
    /// 终点元素名字
    pub to_name: String,
    /// 中间派发了多少次「按住移动」
    pub steps: usize,
}

/// 按住期间派发几次移动：至少 2 次，浏览器才会把 pressed 之后的移动认成拖拽
/// （HTML5 的 dragstart / dragover 靠的就是连续的 buttons=1 移动）。
const DRAG_STEPS: usize = 6;

/// 从 `from` 元素拖到 `to` 元素（dragAndDrop）。
///
/// 事件序列：move(起点) → press → N 次「按住移动」（线性插值，buttons=1）→ release(终点)。
/// 两个元素的坐标在**同一次注入**里算：两次独立注入各自 `scrollIntoView` 会把对方的
/// 坐标算错（第二次滚动让第一个元素挪了位置）。
pub async fn drag(client: &CdpClient, from: &Target, to: &Target) -> Result<DragOutcome> {
    let probe = client
        .evaluate_isolated(&with_two_targets(DRAG_PROBE_JS, from, to))
        .await?;
    if probe.get("ok").and_then(Value::as_bool) != Some(true) {
        let which = probe
            .get("target")
            .and_then(Value::as_str)
            .unwrap_or("from");
        let t = if which == "to" { to } else { from };
        return Err(to_error(&probe, &format!("drag({which})"), t));
    }
    let point_of = |key: &str, field: &str| {
        probe
            .get(key)
            .and_then(|v| v.get(field))
            .and_then(Value::as_f64)
            .unwrap_or(0.0)
    };
    let text_of = |key: &str, field: &str| {
        probe
            .get(key)
            .and_then(|v| v.get(field))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string()
    };
    let (from_x, from_y) = (point_of("from", "x"), point_of("from", "y"));
    let (to_x, to_y) = (point_of("to", "x"), point_of("to", "y"));
    let before_url = client.current_url().await.unwrap_or_default();

    dispatch_mouse(client, "mouseMoved", from_x, from_y, 0).await?;
    dispatch_mouse(client, "mousePressed", from_x, from_y, 1).await?;
    for step in 1..=DRAG_STEPS {
        let t = step as f64 / DRAG_STEPS as f64;
        let x = from_x + (to_x - from_x) * t;
        let y = from_y + (to_y - from_y) * t;
        dispatch_drag_move(client, x, y).await?;
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    dispatch_mouse(client, "mouseReleased", to_x, to_y, 1).await?;
    settle(client, &before_url).await;

    Ok(DragOutcome {
        from_x,
        from_y,
        to_x,
        to_y,
        from_tag: text_of("from", "tag"),
        from_name: text_of("from", "name"),
        to_tag: text_of("to", "tag"),
        to_name: text_of("to", "name"),
        steps: DRAG_STEPS,
    })
}

/// 拖拽探针：一次注入里解析 from / to 两个目标并给出视口坐标。
const DRAG_PROBE_JS: &str = r#"(() => {
  'use strict';
/*HELPER*/
  const __resFrom = () => {
/*TARGET_FROM*/
    return el;
  };
  const __resTo = () => {
/*TARGET_TO*/
    return el;
  };
  // 解析失败 / 不在文档里 / 不可见 → 返回错误对象，调用方原样返回给 Rust。
  const bad = (which, el) => {
    if (!el || !el.tagName) {
      return { ok: false, target: which, reason: 'not-found', hint: '拖拽目标没解析到元素' };
    }
    if (!el.isConnected) {
      return { ok: false, target: which, reason: 'detached', hint: '元素已从 DOM 移除，请重新执行 snapshot' };
    }
    let cs = null;
    try { cs = window.getComputedStyle(el); } catch (e) {}
    const r = el.getBoundingClientRect();
    if (!cs || cs.display === 'none' || cs.visibility === 'hidden' || cs.visibility === 'collapse' || r.width < 1 || r.height < 1) {
      return { ok: false, target: which, reason: 'not-visible', hint: '元素不可见或无尺寸: ' + String(el.tagName || '') };
    }
    return null;
  };
  const a = __resFrom();
  // 解析片段自己的错误对象不带 target，这里补上，Rust 才能说清是哪个目标没找到。
  if (a && a.ok === false) { a.target = 'from'; return a; }
  const errA = bad('from', a);
  if (errA) return errA;
  const b = __resTo();
  if (b && b.ok === false) { b.target = 'to'; return b; }
  const errB = bad('to', b);
  if (errB) return errB;
  // 先把起点滚到视口中央；终点不在视口里时再滚它 —— 两个都看得见才拖得动。
  try { a.scrollIntoView({ block: 'center', inline: 'center' }); } catch (e) {}
  const vw = window.innerWidth || 0;
  const vh = window.innerHeight || 0;
  let rb = b.getBoundingClientRect();
  const bInView = rb.left >= 0 && rb.top >= 0 && rb.right <= vw && rb.bottom <= vh;
  if (!bInView) {
    try { b.scrollIntoView({ block: 'center', inline: 'center' }); } catch (e) {}
    rb = b.getBoundingClientRect();
  }
  const ra = a.getBoundingClientRect();
  const clamp = (v, max) => Math.max(0, Math.min(max - 1, v));
  const info = (el, r) => ({
    x: clamp(r.left + r.width / 2, vw),
    y: clamp(r.top + r.height / 2, vh),
    tag: String(el.tagName || ''),
    name: String(el.innerText || el.value || el.getAttribute('aria-label') || '').trim().slice(0, 60)
  });
  return { ok: true, from: info(a, ra), to: info(b, rb) };
})()"#;

/// 下拉选择的 JS：按 value 或可见文本选中 option，并派发 input / change 事件。
///
/// React 等受控组件认「原生 setter + change」，直接写 `el.value` 不一定触发渲染，
/// 所以这里走 `HTMLSelectElement.prototype` 的 setter（与 `TYPE_FORCE_JS` 同一套路）。
const SELECT_JS: &str = r#"(() => {
  'use strict';
/*TARGET*/
  if (!el.isConnected) return { ok: false, reason: 'detached', hint: '元素已从 DOM 移除，请重新执行 snapshot' };
  const tag = String(el.tagName || '');
  if (tag !== 'SELECT') {
    return { ok: false, reason: 'not-select', hint: '目标不是 <select>: ' + tag };
  }
  const norm = (s) => String(s == null ? '' : s).replace(/[\s\u00a0]+/g, ' ').trim();
  const want = /*VALUE*/;
  const needle = norm(want);
  const options = Array.prototype.slice.call(el.options || []);
  // 匹配优先级：value 精确 → 可见文本/标签精确 → 文本片段（唯一命中才算，多个命中要人说清）
  let hit = null;
  for (const o of options) if (o.value === want) { hit = o; break; }
  if (!hit) for (const o of options) if (norm(o.label) === needle || norm(o.text) === needle) { hit = o; break; }
  if (!hit) {
    const fuzzy = options.filter((o) => norm(o.label).indexOf(needle) >= 0 || norm(o.text).indexOf(needle) >= 0);
    if (fuzzy.length === 1) hit = fuzzy[0];
    else if (fuzzy.length > 1) {
      return { ok: false, reason: 'option-ambiguous', hint: '有 ' + fuzzy.length + ' 个 option 都包含 "' + want + '"，请写完整文本或直接用 value' };
    }
  }
  if (!hit) return { ok: false, reason: 'option-not-found', hint: '<select> 里没有匹配的 option: ' + want };
  try {
    const desc = Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype, 'value');
    if (desc && desc.set) { desc.set.call(el, hit.value); } else { el.value = hit.value; }
    el.dispatchEvent(new Event('input', { bubbles: true }));
    el.dispatchEvent(new Event('change', { bubbles: true }));
  } catch (e) {
    return { ok: false, reason: 'select-failed', hint: String((e && e.message) || e) };
  }
  return { ok: true, value: String(el.value), label: String(hit.label || hit.text || ''), index: hit.index };
})()"#;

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

/// `<input type=file>` 的探针：确认目标真的是文件输入框，并回报 multiple / disabled。
const UPLOAD_PROBE_JS: &str = r#"(() => {
  'use strict';
/*TARGET*/
  if (!el.isConnected) return { ok: false, reason: 'detached', hint: '元素已从 DOM 移除，请重新执行 snapshot' };
  const tag = String(el.tagName || '');
  const type = String(el.type || '').toLowerCase();
  if (tag !== 'INPUT' || type !== 'file') {
    return { ok: false, reason: 'not-file-input', hint: '目标不是 <input type="file">: ' + tag + (type ? '[type=' + type + ']' : '') };
  }
  return { ok: true, tag: tag, multiple: !!el.multiple, disabled: !!el.disabled };
})()"#;

/// 取元素句柄（objectId）的 JS：`DOM.setFileInputFiles` 要的是**节点**不是值。
///
/// 包一层 `__inner` 是为了让解析失败时返回 `null`（原始值，不产生 objectId）——
/// 直接把 resolve 片段里的 `{ok:false}` 对象返回来会带上 objectId，会被误当成节点。
const UPLOAD_OBJECT_JS: &str = r#"(() => {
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

/// 回读 `input.files`：CDP 说成功了也要以页面为准，不谎报上传结果。
const UPLOAD_READ_JS: &str = r#"(() => {
  'use strict';
/*TARGET*/
  const files = el.files || [];
  const names = [];
  for (let i = 0; i < files.length; i++) names.push(String(files[i].name || ''));
  return { ok: true, count: files.length, names: names };
})()"#;

/// 文件上传的结果（按 `input.files` 回读）。
#[derive(Debug, Clone)]
pub struct UploadOutcome {
    /// `input.files.length`
    pub count: usize,
    /// 实际挂上的文件名
    pub names: Vec<String>,
    /// 目标是否带 `multiple`
    pub multiple: bool,
}

/// 给 `<input type=file>` 设文件（setInputFiles，走 CDP `DOM.setFileInputFiles`）。
///
/// 路径先转绝对路径：CDP 里的相对路径按**内核进程**的 cwd 解析，不是 CLI 的 cwd。
pub async fn upload(
    client: &CdpClient,
    target: &Target,
    files: &[PathBuf],
    expect_doc: Option<&str>,
) -> Result<UploadOutcome> {
    if files.is_empty() {
        return Err(AbError::BadArg(
            "upload 至少需要一个文件（例：upload 21 ./logo.png）".to_string(),
        ));
    }
    let mut wanted: Vec<String> = Vec::with_capacity(files.len());
    for f in files {
        let path = std::path::absolute(f).unwrap_or_else(|_| f.clone());
        if !path.exists() {
            return Err(AbError::BadArg(format!(
                "upload: 文件不存在: {}",
                path.display()
            )));
        }
        wanted.push(path.display().to_string());
    }

    let probe = client
        .evaluate_isolated(&with_target(UPLOAD_PROBE_JS, target, expect_doc))
        .await?;
    if probe.get("ok").and_then(Value::as_bool) != Some(true) {
        return Err(to_error(&probe, "upload", target));
    }
    let multiple = probe
        .get("multiple")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if !multiple && wanted.len() > 1 {
        return Err(AbError::BadArg(format!(
            "upload {}: 目标 <input type=file> 没有 multiple，只能传 1 个文件（收到 {} 个）",
            target.describe(),
            wanted.len()
        )));
    }

    let object_id = client
        .evaluate_isolated_object(
            &with_target(UPLOAD_OBJECT_JS, target, expect_doc),
            "ab-upload",
        )
        .await?;
    let Some(object_id) = object_id else {
        return Err(AbError::ElementNotFound(format!(
            "upload {}: 拿不到元素句柄（元素可能已从 DOM 移除，请重新 snapshot）",
            target.describe()
        )));
    };

    let result = client
        .page_call(
            "DOM.setFileInputFiles",
            json!({ "files": wanted, "objectId": object_id }),
        )
        .await;
    // 句柄用完就放，别把页面对象一直钉在 CDP 的 objectGroup 里。
    let _ = client
        .page_call(
            "Runtime.releaseObjectGroup",
            json!({ "objectGroup": "ab-upload" }),
        )
        .await;
    result?;

    let read = client
        .evaluate_isolated(&with_target(UPLOAD_READ_JS, target, expect_doc))
        .await?;
    if read.get("ok").and_then(Value::as_bool) != Some(true) {
        return Err(to_error(&read, "upload", target));
    }
    let count = read.get("count").and_then(Value::as_u64).unwrap_or(0) as usize;
    let names: Vec<String> = read
        .get("names")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    if count == 0 {
        return Err(AbError::Other(format!(
            "upload {}: DOM.setFileInputFiles 之后 input.files 仍为空（页面可能立刻清空了它）",
            target.describe()
        )));
    }
    Ok(UploadOutcome {
        count,
        names,
        multiple,
    })
}

/// 处理 JS 对话框（`alert` / `confirm` / `prompt`），用**已经连着**的页面会话。
///
/// 只发 `Page.handleJavaScriptDialog {accept}`：浏览器只把弹框交给「早就 enable 过
/// Page 的会话」，所以这条函数只在会话已经建好（常驻 serve 的缓存会话）时可用 ——
/// 弹框开着时新建会话会卡在 `Page.enable` 上，见 [`crate::space::DialogChannel`]。
/// 没有对话框开着时内核回 `No dialog is showing`：翻成一条说人话的错误（退出码 1）。
pub async fn dialog(client: &CdpClient, accept: bool) -> Result<()> {
    let verb = if accept { "接受" } else { "取消" };
    match client
        .page_call("Page.handleJavaScriptDialog", json!({ "accept": accept }))
        .await
    {
        Ok(_) => Ok(()),
        Err(e) => {
            let text = e.to_string().to_lowercase();
            if text.contains("no dialog") || text.contains("not showing") {
                Err(AbError::Other(format!(
                    "当前没有打开的 JS 对话框，无法{verb}（对话框得由页面自己触发：alert / confirm / prompt；\
                     内核在调试会话全部断开时也会自动撤销它）"
                )))
            } else {
                Err(e)
            }
        }
    }
}

/// `fetch <url>` 的结果：状态码 + 正文（JSON 能解析就同时给结构，文本超长会截断）。
#[derive(Debug, Clone)]
pub struct FetchOutcome {
    /// HTTP 状态码
    pub status: i64,
    /// `response.ok`（2xx）
    pub status_ok: bool,
    /// 最终 URL（跟随重定向之后）
    pub url: String,
    /// 响应 `Content-Type`
    pub content_type: String,
    /// 能解析成 JSON 就是 JSON，否则 null
    pub json: Value,
    /// 正文文本（超 `FETCH_MAX_TEXT` 截断）
    pub text: String,
    /// 正文是否被截断
    pub truncated: bool,
}

/// 回传正文的上限（字符数）：接口/页面可能吐几百 KB，整段塞进 CLI 输出没意义。
const FETCH_MAX_TEXT: usize = 100_000;

/// 把 `--header "K: V"` 解析成 (名, 值)；格式不对直接报参数错（退出码 2）。
pub fn parse_headers(raw: &[String]) -> Result<Vec<(String, String)>> {
    let mut out = Vec::with_capacity(raw.len());
    for item in raw {
        let (name, value) = item.split_once(':').ok_or_else(|| {
            AbError::BadArg(format!(
                "--header 需要 \"Key: Value\" 形式（冒号分隔），收到: {item}"
            ))
        })?;
        let name = name.trim();
        if name.is_empty() {
            return Err(AbError::BadArg(format!(
                "--header 的头名字不能为空: {item}"
            )));
        }
        out.push((name.to_string(), value.trim().to_string()));
    }
    Ok(out)
}

/// 页面上下文里的 fetch：带 `credentials: 'include'`（带 cookie），跨域仍受页面自身的
/// CORS 约束 —— 这是「用页面身份发请求」，不是绕过浏览器。
const FETCH_JS: &str = r#"(async () => {
  let res = null;
  try { res = await fetch(/*URL*/, /*INIT*/); } catch (e) {
    return { ok: false, reason: 'fetch-failed', hint: String((e && e.message) || e) };
  }
  let text = '';
  try { text = await res.text(); } catch (e) { text = ''; }
  let parsed = null;
  try { parsed = JSON.parse(text); } catch (e) { parsed = null; }
  return {
    ok: true,
    status: res.status,
    status_ok: !!res.ok,
    url: String(res.url || ''),
    content_type: String((res.headers && res.headers.get && res.headers.get('content-type')) || ''),
    json: parsed,
    text: text
  };
})()"#;

/// 在页面上下文里用 `fetch()` 发一次请求。
pub async fn fetch(
    client: &CdpClient,
    url: &str,
    method: &str,
    body: Option<&str>,
    headers: &[String],
) -> Result<FetchOutcome> {
    let pairs = parse_headers(headers)?;
    let mut init = json!({
        "method": method.trim().to_ascii_uppercase(),
        "credentials": "include",
        "redirect": "follow",
    });
    if !pairs.is_empty() {
        let mut map = serde_json::Map::new();
        for (name, value) in pairs {
            map.insert(name, json!(value));
        }
        init["headers"] = Value::Object(map);
    }
    if let Some(body) = body {
        init["body"] = json!(body);
    }
    let url_lit = serde_json::to_string(url)?;
    let init_lit = serde_json::to_string(&init)?;
    let js = FETCH_JS
        .replace("/*URL*/", &url_lit)
        .replace("/*INIT*/", &init_lit);
    let value = client.evaluate(&js).await?;
    if value.get("ok").and_then(Value::as_bool) != Some(true) {
        let hint = value.get("hint").and_then(Value::as_str).unwrap_or("");
        return Err(AbError::Other(format!(
            "fetch {url} 失败（页面上下文里的 fetch 抛错）: {hint}"
        )));
    }
    let full = value
        .get("text")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let truncated = full.chars().count() > FETCH_MAX_TEXT;
    let text = if truncated {
        full.chars().take(FETCH_MAX_TEXT).collect()
    } else {
        full
    };
    Ok(FetchOutcome {
        status: value.get("status").and_then(Value::as_i64).unwrap_or(0),
        status_ok: value
            .get("status_ok")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        url: value
            .get("url")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        content_type: value
            .get("content_type")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        json: value.get("json").cloned().unwrap_or(Value::Null),
        text,
        truncated,
    })
}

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

async fn read_value(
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
fn key_spec(raw: &str) -> Result<KeySpec> {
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
            let upper = ch.to_ascii_uppercase();
            let vk = upper as u32;
            let code = if ch.is_ascii_alphabetic() {
                format!("Key{upper}")
            } else if ch.is_ascii_digit() {
                format!("Digit{ch}")
            } else {
                String::new()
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

/// frame 内输入（写值 + input/change 事件）。
const TYPE_FRAME_JS: &str = r#"(() => {
  'use strict';
/*TARGET*/
  if (!el.isConnected) return { ok: false, reason: 'detached', hint: '元素已从 DOM 移除，请重新执行 snapshot' };
  const value = /*TEXT*/;
  try { if (el.focus) el.focus(); } catch (e) {}
  try {
    if ('value' in el) el.value = value;
    else el.textContent = value;
    el.dispatchEvent(new Event('input', { bubbles: true }));
    el.dispatchEvent(new Event('change', { bubbles: true }));
  } catch (e) {
    return { ok: false, reason: 'type-failed', hint: String((e && e.message) || e) };
  }
  return { ok: true, value: String(('value' in el) ? el.value : (el.textContent || '')) };
})()"#;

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

/// 滚动方向。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrollSpec {
    /// 向上滚一屏（0.8 视口）
    Up,
    /// 向下滚一屏（0.8 视口）
    Down,
    /// 回到顶部
    Top,
    /// 到底部
    Bottom,
    /// 按像素滚动（正数向下）
    By(i64),
}

impl ScrollSpec {
    /// 解析 `scroll <up|down|top|bottom|N>`。
    pub fn parse(raw: &str) -> Result<Self> {
        let trimmed = raw.trim();
        match trimmed.to_ascii_lowercase().as_str() {
            "up" => Ok(ScrollSpec::Up),
            "down" => Ok(ScrollSpec::Down),
            "top" => Ok(ScrollSpec::Top),
            "bottom" => Ok(ScrollSpec::Bottom),
            _ => {
                let n: i64 = trimmed.parse().map_err(|_| {
                    AbError::BadArg(format!(
                        "scroll 的参数必须是 up/down/top/bottom 或整数像素，收到: {trimmed}"
                    ))
                })?;
                Ok(ScrollSpec::By(n))
            }
        }
    }

    fn mode(self) -> &'static str {
        match self {
            ScrollSpec::Up => "up",
            ScrollSpec::Down => "down",
            ScrollSpec::Top => "top",
            ScrollSpec::Bottom => "bottom",
            ScrollSpec::By(_) => "by",
        }
    }

    fn amount(self, viewport: f64) -> i64 {
        match self {
            ScrollSpec::By(n) => n.abs(),
            _ => ((viewport * 0.8) as i64).max(200),
        }
    }
}

/// 滚动结果。
#[derive(Debug, Clone)]
pub struct ScrollOutcome {
    /// 滚动前位置
    pub before: f64,
    /// 滚动后位置
    pub after: f64,
    /// 可滚动上限
    pub max: f64,
    /// 是否使用了鼠标滚轮回退
    pub via_wheel: bool,
}

/// 滚动页面。
pub async fn scroll(client: &CdpClient, spec: ScrollSpec) -> Result<ScrollOutcome> {
    // 0.6.0：一次求值搞定（之前是「读 viewport → 滚 → 再读 scrollY」三次往返）。
    // viewport 由 JS 自己读；只有回退到滚轮事件的分支才需要补读一次 scrollY。
    let amount_expr = match spec {
        ScrollSpec::By(n) => n.to_string(),
        // 与 ScrollSpec::amount() 同口径：视口 80%，至少 200px。
        _ => "Math.max(200, Math.round(viewport * 0.8))".to_string(),
    };
    let js = SCROLL_JS
        .replace("/*MODE*/", &format!("{:?}", spec.mode()))
        .replace("/*AMOUNT*/", &amount_expr);
    let value = client.evaluate_isolated(&js).await?;
    let before = value.get("before").and_then(Value::as_f64).unwrap_or(0.0);
    let after = value.get("after").and_then(Value::as_f64).unwrap_or(0.0);
    let max = value.get("max").and_then(Value::as_f64).unwrap_or(0.0);
    let viewport = value
        .get("viewport")
        .and_then(Value::as_f64)
        .unwrap_or(900.0);

    // 文档本身滚不动（例如滚动发生在内部容器里）时，回退到鼠标滚轮。
    let mut via_wheel = false;
    if (after - before).abs() < 1.0 && matches!(spec, ScrollSpec::Up | ScrollSpec::Down) {
        let delta = match spec {
            ScrollSpec::Down => spec.amount(viewport),
            _ => -spec.amount(viewport),
        };
        let cx = 100.0_f64;
        let cy = (viewport / 2.0).max(10.0);
        client
            .page_call(
                "Input.dispatchMouseEvent",
                json!({
                    "type": "mouseWheel",
                    "x": cx,
                    "y": cy,
                    "deltaX": 0,
                    "deltaY": delta,
                    "pointerType": "mouse",
                }),
            )
            .await?;
        tokio::time::sleep(std::time::Duration::from_millis(120)).await;
        via_wheel = true;
    }

    let final_pos = if via_wheel {
        client
            .evaluate_isolated("Number(window.scrollY || (document.scrollingElement && document.scrollingElement.scrollTop) || 0)")
            .await
            .ok()
            .and_then(|v| v.as_f64())
            .unwrap_or(after)
    } else {
        after
    };

    Ok(ScrollOutcome {
        before,
        after: final_pos,
        max,
        via_wheel,
    })
}

/// 截屏并落盘 PNG，返回绝对路径。
pub async fn screenshot(client: &CdpClient, out: Option<&Path>, label: &str) -> Result<PathBuf> {
    // 让受控 tab 处于前台，避免后台 tab 截出空白帧。
    let _ = client.page_call("Page.bringToFront", Value::Null).await;
    let result = client
        .page_call(
            "Page.captureScreenshot",
            json!({
                "format": "png",
                "fromSurface": true,
                "captureBeyondViewport": false,
            }),
        )
        .await?;
    let data = crate::cdp::protocol::parse_screenshot(&result)?;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(data.as_bytes())
        .map_err(|e| AbError::Other(format!("截图 base64 解码失败: {e}")))?;

    let path = match out {
        Some(p) => std::path::absolute(p)?,
        None => {
            paths::ensure_dir(&paths::screenshots_dir())?;
            paths::screenshots_dir().join(format!(
                "{}-{}.png",
                paths::sanitize(label),
                paths::now_ms()
            ))
        }
    };
    if let Some(parent) = path.parent() {
        paths::ensure_dir(parent)?;
    }
    std::fs::write(&path, &bytes)?;
    tracing::info!(path = %path.display(), bytes = bytes.len(), "截图已落盘");
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn target_keeps_ref_and_css_forms() {
        assert_eq!(Target::parse("21").unwrap(), Target::Ref(21));
        assert_eq!(Target::parse(" @7 ").unwrap(), Target::Ref(7));
        assert_eq!(Target::parse("ref=1000").unwrap(), Target::Ref(1000));
        assert_eq!(
            Target::parse("#login").unwrap(),
            Target::Selector("#login".to_string())
        );
        assert_eq!(
            Target::parse("role=button[name=\"Sign in\"]").unwrap(),
            Target::Selector("role=button[name=\"Sign in\"]".to_string())
        );
        assert_eq!(
            Target::parse("href=https://a.example/x").unwrap(),
            Target::Selector("href=https://a.example/x".to_string())
        );
    }

    #[test]
    fn target_supports_text_and_xpath() {
        assert_eq!(
            Target::parse("text=登录").unwrap(),
            Target::Text("登录".to_string())
        );
        assert_eq!(
            Target::parse("text=\"Sign in\"").unwrap(),
            Target::Text("\"Sign in\"".to_string())
        );
        assert_eq!(
            Target::parse("xpath=//button[1]").unwrap(),
            Target::XPath("//button[1]".to_string())
        );
        // 前缀后面是空的 → 参数错误（退出码 2），不能悄悄变成「找空字符串」
        assert!(matches!(Target::parse("text="), Err(AbError::BadArg(_))));
        assert!(matches!(Target::parse("xpath=  "), Err(AbError::BadArg(_))));
        assert!(matches!(Target::parse("   "), Err(AbError::BadArg(_))));
    }

    #[test]
    fn text_and_xpath_go_through_query_helper() {
        // 生成的探针必须走 __abQuery（整串 spec 带上），而不是 document.querySelector
        let js = resolve_snippet(&Target::Text("登录".to_string()), None);
        assert!(js.contains("__abQuery"), "{js}");
        assert!(js.contains("text=登录"), "{js}");
        assert!(!js.contains("document.querySelector("), "{js}");
        let js = resolve_snippet(&Target::XPath("//div/a".to_string()), None);
        assert!(js.contains("__abQuery"), "{js}");
        assert!(js.contains("xpath=//div/a"), "{js}");
        // CSS 那条路不变
        let js = resolve_snippet(&Target::Selector("#a".to_string()), None);
        assert!(js.contains("document.querySelector(__spec)"), "{js}");
    }

    #[test]
    fn drag_template_gets_both_targets_and_one_helper() {
        let js = with_two_targets(
            DRAG_PROBE_JS,
            &Target::Selector("#a".to_string()),
            &Target::Text("目标".to_string()),
        );
        assert!(js.contains("#a"), "{js}");
        assert!(js.contains("text=目标"), "{js}");
        // 助手只能注入一份：两份 `const __abQuery` 会让整段脚本 SyntaxError
        assert_eq!(js.matches("const __abQuery = (spec)").count(), 1);
        assert!(!js.contains("/*TARGET_FROM*/"));
        assert!(!js.contains("/*TARGET_TO*/"));
    }

    #[test]
    fn headers_parse_and_reject() {
        let parsed = parse_headers(&[
            "X-A: 1".to_string(),
            "Content-Type: application/json".to_string(),
        ])
        .unwrap();
        assert_eq!(
            parsed,
            vec![
                ("X-A".to_string(), "1".to_string()),
                ("Content-Type".to_string(), "application/json".to_string()),
            ]
        );
        assert!(matches!(
            parse_headers(&["oops".to_string()]),
            Err(AbError::BadArg(_))
        ));
        assert!(matches!(
            parse_headers(&[": v".to_string()]),
            Err(AbError::BadArg(_))
        ));
    }
}
