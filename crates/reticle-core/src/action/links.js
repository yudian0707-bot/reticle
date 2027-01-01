(() => {
  'use strict';
  const rootSpec = /*ROOT*/;
  let rootEl = document;
  if (rootSpec) {
    const a = window.__ab;
    const r = a && a.resolveTarget ? a.resolveTarget(rootSpec, null) : null;
    if (!r || !r.ok) {
      return { ok: false, reason: (r && r.reason) || 'root-not-found', hint: 'root 不存在（ref 失效或选择器没命中）' };
    }
    rootEl = r.el;
  }
  const base = document.baseURI || location.href;
  const els = rootEl && rootEl.querySelectorAll ? rootEl.querySelectorAll('a[href]') : [];
  const out = [];
  for (const el of els) {
    const raw = String(el.getAttribute('href') || '').trim();
    if (!raw || /^javascript:/i.test(raw)) continue;
    let abs;
    try { abs = new URL(raw, base).href; } catch (e) { continue; }
    const txt = String(el.innerText || el.textContent || '').replace(/\s+/g, ' ').trim().slice(0, 200);
    out.push({
      href: abs,
      text: txt,
      rel: String(el.getAttribute('rel') || ''),
      title: String(el.getAttribute('title') || '')
    });
  }
  return { ok: true, url: String(location.href), links: out };
})()
