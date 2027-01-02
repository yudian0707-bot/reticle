pub(crate) const QUERY_HELPER_JS: &str = r#"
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
pub(crate) const CLICK_PROBE_JS: &str = r#"(() => {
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

pub(crate) const TYPE_PREPARE_JS: &str = r#"(() => {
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

pub(crate) const TYPE_READ_JS: &str = r#"(() => {
  'use strict';
/*TARGET*/
  const actual = el.isContentEditable === true
    ? String(el.textContent || '')
    : String(el.value === undefined || el.value === null ? '' : el.value);
  return { ok: true, value: actual };
})()"#;

pub(crate) const TYPE_FORCE_JS: &str = r#"(() => {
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

pub(crate) const SCROLL_JS: &str = r#"(() => {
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

/// frame 内点击（与主 frame 的 probe 同一套检查，但落点用 DOM click，不需要坐标）。
pub(crate) const FRAME_CLICK_JS: &str = r#"(() => {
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

/// 拖拽探针：一次注入里解析 from / to 两个目标并给出视口坐标。
pub(crate) const DRAG_PROBE_JS: &str = r#"(() => {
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
pub(crate) const SELECT_JS: &str = r#"(() => {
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

/// `<input type=file>` 的探针：确认目标真的是文件输入框，并回报 multiple / disabled。
pub(crate) const UPLOAD_PROBE_JS: &str = r#"(() => {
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
pub(crate) const UPLOAD_OBJECT_JS: &str = r#"(() => {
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
pub(crate) const UPLOAD_READ_JS: &str = r#"(() => {
  'use strict';
/*TARGET*/
  const files = el.files || [];
  const names = [];
  for (let i = 0; i < files.length; i++) names.push(String(files[i].name || ''));
  return { ok: true, count: files.length, names: names };
})()"#;

/// 页面上下文里的 fetch：带 `credentials: 'include'`（带 cookie），跨域仍受页面自身的
/// CORS 约束 —— 这是「用页面身份发请求」，不是绕过浏览器。
pub(crate) const FETCH_JS: &str = r#"(async () => {
  let res = null;
  try { res = await fetch(/*URL*/, /*INIT*/); } catch (e) {
    return { ok: false, reason: 'fetch-failed', hint: String((e && e.message) || e) };
  }
  if (res.type === 'opaqueredirect') {
    return { ok: false, reason: 'redirect-blocked', hint: 'allowlist 开启时不自动跟随重定向（防越权重定向）；需要跟随时先 --allow-domain 目标域' };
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

/// frame 内输入（写值 + input/change 事件）。
pub(crate) const TYPE_FRAME_JS: &str = r#"(() => {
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

/// `type --submit` 危险表单预检：若目标控件所属 `<form>` 含付款/删除类提交按钮（或自身/表单名命中高危词），
/// 返回 `danger: true`，由危险动作闸门与 MCP MRTR 统一拦截。
pub(crate) const TYPE_SUBMIT_DANGER_JS: &str = r#"(() => {
  'use strict';
/*TARGET*/
  if (!el.isConnected) return { ok: false, reason: 'detached', hint: '元素已从 DOM 移除，请重新执行 snapshot' };
  const highRisk = /pay|purchase|checkout|buy|delete|remove|支付|付款|购买|下单|删除|移除/i;
  const parts = [];
  const push = (s) => { if (s) parts.push(String(s)); };
  push(el.getAttribute('aria-label'));
  push(el.getAttribute('name'));
  const form = el.form || (typeof el.closest === 'function' ? el.closest('form') : null);
  if (form) {
    push(form.getAttribute('aria-label'));
    push(form.getAttribute('action'));
    for (const btn of form.querySelectorAll('button, input[type="submit"], input[type="image"]')) {
      const ty = String(btn.type || '').toLowerCase();
      if (btn.tagName === 'BUTTON' && ty && ty !== 'submit') continue;
      push(btn.innerText || btn.value || btn.getAttribute('aria-label'));
    }
  }
  const danger = highRisk.test(parts.join(' '));
  return { ok: true, danger, danger_reason: danger ? '付款/删除类表单提交' : '' };
})()"#;

/// 子 frame 内 `type --submit`：在 frame 内部派发 Enter 键盘事件并触发表单提交（避免把 Enter 发到主页面）。
pub(crate) const FRAME_SUBMIT_JS: &str = r#"(() => {
  'use strict';
/*TARGET*/
  if (!el.isConnected) return { ok: false, reason: 'detached', hint: '元素已从 DOM 移除，请重新执行 snapshot' };
  try { if (el.focus) el.focus(); } catch (e) {}
  const init = { key: 'Enter', code: 'Enter', keyCode: 13, which: 13, bubbles: true, cancelable: true };
  const kd = new KeyboardEvent('keydown', init);
  const notCanceled = el.dispatchEvent(kd);
  el.dispatchEvent(new KeyboardEvent('keypress', init));
  const form = el.form || (typeof el.closest === 'function' ? el.closest('form') : null);
  if (notCanceled && form) {
    if (typeof form.requestSubmit === 'function') {
      try { form.requestSubmit(); } catch (e) { form.submit(); }
    } else {
      form.submit();
    }
  }
  el.dispatchEvent(new KeyboardEvent('keyup', init));
  return { ok: true };
})()"#;
