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

/// 动作目标：ref 序号或 CSS 选择器。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    /// snapshot 给出的 ref 序号
    Ref(u32),
    /// CSS 选择器
    Selector(String),
}

impl Target {
    /// 解析 `click <ref|selector>` 的参数。
    ///
    /// ref 的三种等价写法都收（与 `docs/ref-egolite.md` 的 `parseRef` 一致）：
    /// `@21` / `ref=21` / `21`。其余一律当 CSS / `role=` / `href=` 定位符。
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
        Ok(Target::Selector(trimmed.to_string()))
    }

    /// 供日志使用的可读描述。
    pub fn describe(&self) -> String {
        match self {
            Target::Ref(n) => format!("ref={n}"),
            Target::Selector(s) => format!("selector={s}"),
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
                 if ({literal}.slice(0, 5) === 'role=' || {literal}.slice(0, 5) === 'href=') {{\n    \
                 try {{ el = __abQuery({literal}); }} catch (e) {{ return {{ ok: false, reason: 'bad-selector', hint: String((e && e.message) || e) }}; }}\n  \
                 }} else {{\n    \
                 try {{ el = document.querySelector({literal}); }} catch (e) {{ \
                 return {{ ok: false, reason: 'bad-selector', hint: String((e && e.message) || e) }}; }}\n  \
                 }}\n  \
                 if (!el) return {{ ok: false, reason: 'not-found', hint: '选择器未匹配到元素: ' + {literal} }};"
            )
        }
    }
}

/// `role=` / `href=` 这两种 snapshot 输出里的定位形式（`loc=` 的简化版）。
///
/// 注入到每个动作脚本前面：只支持 snapshot 自己产出的那两种写法，
/// `role=button[name="Sign in"]`（精确名）与 `role=button[name*="Sign"]`（片段）。
const QUERY_HELPER_JS: &str = r#"
  const __abQuery = (spec) => {
    if (!spec) return null;
    if (spec.slice(0, 5) === 'href=') {
      const want = spec.slice(5);
      const all = document.querySelectorAll('a[href]');
      for (const a of all) if (String(a.href) === want || String(a.getAttribute('href')) === want) return a;
      return null;
    }
    const m = /^role=([a-z]+)(?:\[name(\*?)=("(?:\\.|[^"\\])*")\])?$/i.exec(spec);
    if (!m) return null;
    const role = m[1].toLowerCase();
    const fuzzy = m[2] === '*';
    const want = m[3] ? JSON.parse(m[3]) : '';
    const norm = (s) => String(s == null ? '' : s).replace(/[\s\u00a0\u200b-\u200f]+/g, ' ').trim();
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
    let snippet = format!("{QUERY_HELPER_JS}{}", resolve_snippet(target, expect_doc));
    template.replace("/*TARGET*/", &snippet)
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
        | "not-visible" => AbError::ElementNotFound(detail),
        "bad-selector" => AbError::BadArg(detail),
        "not-editable" => AbError::BadArg(detail),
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
    let probe =
        frames::eval_in_frame(client, frame_id, &with_target(CLICK_PROBE_JS, target, None)).await?;
    if probe.get("ok").and_then(Value::as_bool) != Some(true) {
        return Err(to_error(&probe, "click", target));
    }
    if probe.get("disabled").and_then(Value::as_bool) == Some(true) {
        return Err(AbError::Other(format!(
            "click {}: 元素处于 disabled 状态",
            target.describe()
        )));
    }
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
                crate::control::request_approval(
                    space,
                    &target.describe(),
                    &reason,
                    std::time::Duration::from_secs(60),
                )
                .await?;
            }
        }
    }
    let clicked =
        frames::eval_in_frame(client, frame_id, &with_target(FRAME_CLICK_JS, target, None)).await?;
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
    let probe = client
        .evaluate(&with_target(CLICK_PROBE_JS, target, expect_doc))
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
                tracing::info!(target = %target.describe(), "[CLICK] gui-approval-wait");
                crate::control::request_approval(
                    space,
                    &target.describe(),
                    &reason,
                    std::time::Duration::from_secs(60),
                )
                .await?;
                tracing::info!(target = %target.describe(), "[CLICK] gui-approval-granted");
            }
        }
    }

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
    dispatch_mouse(client, "mouseMoved", x, y).await?;
    dispatch_mouse(client, "mousePressed", x, y).await?;
    dispatch_mouse(client, "mouseReleased", x, y).await?;
    settle(client, &before_url).await;
    Ok(ClickOutcome {
        mode: "mouse",
        tag,
        name,
        danger,
        danger_reason,
    })
}

/// 派发一次鼠标事件。
///
/// 注意：`button` 是「哪个键」，`buttons` 是「按下状态位掩码」——
/// `mouseReleased` 必须是 `button:"left" + buttons:0`。写成 `button:"none"` 时
/// Chrome 会当成「没有键被释放」，页面收不到 `mouseup`/`click`（踩过的坑）。
async fn dispatch_mouse(client: &CdpClient, kind: &str, x: f64, y: f64) -> Result<()> {
    let (button, buttons, click_count) = match kind {
        "mousePressed" => ("left", 1, 1),
        "mouseReleased" => ("left", 0, 1),
        _ => ("none", 0, 0),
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

/// 动作后给页面一点时间跑处理器；若发生了跳转则等页面就绪。
async fn settle(client: &CdpClient, before_url: &str) {
    tokio::time::sleep(std::time::Duration::from_millis(150)).await;
    if let Ok(after) = client.current_url().await {
        if after != before_url {
            let _ = client.wait_ready().await;
        }
    }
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
        .evaluate(&with_target(TYPE_PREPARE_JS, target, expect_doc))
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
        .evaluate(&with_target(TYPE_FORCE_JS, target, expect_doc).replace("/*TEXT*/", &literal))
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
        .evaluate(&with_target(TYPE_READ_JS, target, expect_doc))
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
    let js = with_target(TYPE_FRAME_JS, target, None).replace("/*TEXT*/", &literal);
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
    let viewport_hint = client
        .evaluate("Number(window.innerHeight || 0)")
        .await
        .ok()
        .and_then(|v| v.as_f64())
        .unwrap_or(900.0);

    let js = SCROLL_JS
        .replace("/*MODE*/", &format!("{:?}", spec.mode()))
        .replace(
            "/*AMOUNT*/",
            // By 模式按方向带符号，其余模式给绝对值
            &match spec {
                ScrollSpec::By(n) => n.to_string(),
                _ => spec.amount(viewport_hint).to_string(),
            },
        );
    let value = client.evaluate(&js).await?;
    let before = value.get("before").and_then(Value::as_f64).unwrap_or(0.0);
    let after = value.get("after").and_then(Value::as_f64).unwrap_or(0.0);
    let max = value.get("max").and_then(Value::as_f64).unwrap_or(0.0);
    let viewport = value
        .get("viewport")
        .and_then(Value::as_f64)
        .unwrap_or(viewport_hint);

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

    let final_pos = client
        .evaluate("Number(window.scrollY || (document.scrollingElement && document.scrollingElement.scrollTop) || 0)")
        .await
        .ok()
        .and_then(|v| v.as_f64())
        .unwrap_or(after);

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
