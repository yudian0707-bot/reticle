(() => {
  'use strict';
  const rootSpec = /*ROOT*/;
  const maxChars = Math.max(200, Number(/*MAX*/) || 12000);
  // NOTE: HEADER 不全局跳过（<article><header><h1> 是正文标题）；页面级 header 在选容器时已排除。
  const SKIP = { NAV: 1, FOOTER: 1, ASIDE: 1, SCRIPT: 1, STYLE: 1, NOSCRIPT: 1,
    TEMPLATE: 1, SVG: 1, CANVAS: 1, IFRAME: 1, FORM: 1, BUTTON: 1, SELECT: 1, INPUT: 1, TEXTAREA: 1 };
  let rootEl = document.body;
  if (rootSpec) {
    const a = window.__ab;
    const r = a && a.resolveTarget ? a.resolveTarget(rootSpec, null) : null;
    if (!r || !r.ok) return { ok: false, reason: (r && r.reason) || 'root-not-found', hint: 'root 不存在（ref 失效或选择器没命中）' };
    rootEl = r.el;
  }
  if (!rootEl) return { ok: false, reason: 'empty', hint: '页面没有 body' };

  const hidden = (el) => {
    if (!el || el.nodeType !== 1) return true;
    if (el.hasAttribute && el.hasAttribute('hidden')) return true;
    if (el.getAttribute && String(el.getAttribute('aria-hidden') || '') === 'true') return true;
    for (let p = el.parentElement; p && p !== document.body; p = p.parentElement) {
      if (p.hasAttribute && (p.hasAttribute('hidden') || String(p.getAttribute('aria-hidden') || '') === 'true')) return true;
    }
    let cs = null;
    try { cs = getComputedStyle(el); } catch (e) { cs = null; }
    if (cs && (cs.display === 'none' || cs.visibility === 'hidden' || cs.visibility === 'collapse')) return true;
    return false;
  };
  const norm = (s) => String(s || '').replace(/[\s\u00a0\u200b]+/g, ' ').trim();

  // 选正文容器：优先 <article>/<main>/[role=main] 里文本最多的；否则 body 下
  // 文本最长的块级子节点（排除 skip 标签）。都没有就退回 rootEl。
  function pickContent() {
    for (const sel of ['article', 'main', '[role="main"]']) {
      let best = null;
      let bestLen = 0;
      try {
        for (const c of rootEl.querySelectorAll(sel)) {
          if (hidden(c)) continue;
          const n = (c.innerText || '').length;
          if (n > bestLen) { best = c; bestLen = n; }
        }
      } catch (e) {}
      if (best && bestLen >= 200) return best;
    }
    let fallback = null;
    let fbLen = 0;
    for (const child of rootEl.children || []) {
      if (SKIP[child.tagName] || hidden(child)) continue;
      const n = (child.innerText || '').length;
      if (n > fbLen) { fallback = child; fbLen = n; }
    }
    return fallback || rootEl;
  }
  const content = pickContent();

  const blocks = [];
  const push = (s) => {
    s = String(s || '').replace(/[ \t]+\n/g, '\n').replace(/\n{3,}/g, '\n\n').trim();
    if (s) blocks.push(s);
  };
  function inlineOf(el) {
    let s = '';
    for (const n of el.childNodes) {
      if (n.nodeType === 3) { s += ' ' + norm(n.nodeValue); continue; }
      if (n.nodeType !== 1) continue;
      const tag = n.tagName;
      if (SKIP[tag] || hidden(n)) continue;
      if (tag === 'BR') { s += '\n'; continue; }
      if (tag === 'CODE' || tag === 'KBD' || tag === 'SAMP') {
        const t = norm(n.textContent); if (t) s += '`' + t + '` '; continue;
      }
      if (tag === 'STRONG' || tag === 'B') { const t = norm(n.textContent); if (t) s += '**' + t + '** '; continue; }
      if (tag === 'EM' || tag === 'I') { const t = norm(n.textContent); if (t) s += '*' + t + '* '; continue; }
      if (tag === 'A') { const t = norm(n.innerText || n.textContent) || String(n.getAttribute('href') || ''); const href = String(n.href || ''); if (t && /^https?:/i.test(href)) s += '[' + t + '](' + href + ') '; else if (t) s += t + ' '; continue; }
      if (tag === 'IMG') { const alt = norm(n.getAttribute('alt') || ''); if (alt) s += '![' + alt + '](' + String(n.src || '') + ') '; continue; }
      s += ' ' + inlineOf(n) + ' ';
    }
    return s.replace(/\s+/g, ' ').trim();
  }

  const BLOCK = { P: 1, H1: 1, H2: 1, H3: 1, H4: 1, H5: 1, H6: 1, UL: 1, OL: 1,
    TABLE: 1, PRE: 1, BLOCKQUOTE: 1, HR: 1, DIV: 1, SECTION: 1, ARTICLE: 1, MAIN: 1,
    FIGURE: 1, FIGCAPTION: 1, DL: 1, DT: 1, DD: 1, ADDRESS: 1, DETAILS: 1, SUMMARY: 1, HEADER: 1 };
  function renderList(listEl, indent, lines) {
    let idx = 0;
    for (const li of listEl.children) {
      if (li.tagName !== 'LI' || hidden(li)) continue;
      idx += 1;
      const marker = listEl.tagName === 'OL' ? idx + '.' : '-';
      const parts = [];
      for (const c of li.childNodes) {
        if (c.nodeType === 3) { parts.push(norm(c.nodeValue)); continue; }
        if (c.nodeType !== 1) continue;
        if (c.tagName === 'UL' || c.tagName === 'OL') continue;
        if (hidden(c)) continue;
        parts.push(inlineOf(c));
      }
      const line = norm(parts.join(' '));
      if (line) lines.push(' '.repeat(indent) + marker + ' ' + line);
      for (const c of li.children) {
        if ((c.tagName === 'UL' || c.tagName === 'OL') && !hidden(c)) renderList(c, indent + 2, lines);
      }
    }
  }

  function walk(el, indent) {
    let buf = '';
    const flush = () => { const t = norm(buf); if (t) push(t); buf = ''; };
    for (const n of el.childNodes) {
      if (n.nodeType === 3) { buf += ' ' + norm(n.nodeValue); continue; }
      if (n.nodeType !== 1) continue;
      const tag = n.tagName;
      if (SKIP[tag] || hidden(n)) continue;
      if (!BLOCK[tag]) { buf += ' ' + inlineOf(n); continue; }
      flush();
      if (/^H[1-6]$/.test(tag)) { const t = inlineOf(n); if (t) push('#'.repeat(Number(tag[1])) + ' ' + t); continue; }
      if (tag === 'P') { const t = inlineOf(n); if (t) push(t); continue; }
      if (tag === 'PRE') {
        const code = String(n.textContent || '').replace(/\s+$/, '');
        if (code.trim()) push('```' + '\n' + code + '\n```');
        continue;
      }
      if (tag === 'HR') { push('---'); continue; }
      if (tag === 'UL' || tag === 'OL') { const lines = []; renderList(n, indent, lines); if (lines.length) push(lines.join('\n')); continue; }
      if (tag === 'BLOCKQUOTE') {
        const saved = blocks.length;
        walk(n, indent);
        const inner = blocks.splice(saved);
        if (inner.length) push(inner.join('\n\n').split('\n').map((l) => '> ' + l).join('\n'));
        continue;
      }
      if (tag === 'TABLE') {
        const rows = [];
        let trs = [];
        try { trs = n.querySelectorAll('tr'); } catch (e) {}
        for (const tr of trs) {
          if (hidden(tr)) continue;
          const cells = [];
          for (const c of tr.children) {
            if (c.tagName !== 'TH' && c.tagName !== 'TD') continue;
            cells.push(inlineOf(c).replace(/\|/g, '\|'));
          }
          if (cells.length) rows.push(cells);
        }
        if (rows.length) {
          let width = 0;
          for (const r of rows) width = Math.max(width, r.length);
          const lineOf = (r) => '| ' + Array.from({ length: width }, (_, i) => r[i] || '').join(' | ') + ' |';
          const md = [lineOf(rows[0]), '| ' + Array(width).fill('---').join(' | ') + ' |'];
          for (let i = 1; i < rows.length; i += 1) md.push(lineOf(rows[i]));
          push(md.join('\n'));
        }
        continue;
      }
      walk(n, indent);
    }
    flush();
  }

  walk(content, 0);
  const md = blocks.join('\n\n');
  const full = md.length;
  let out = md;
  let truncated = false;
  if (full > maxChars) {
    out = md.slice(0, maxChars);
    const cut = out.lastIndexOf('\n');
    if (cut > maxChars * 0.6) out = out.slice(0, cut);
    truncated = true;
  }
  return {
    ok: true,
    title: String(document.title || ''),
    url: String(location.href || ''),
    markdown: out,
    truncated: truncated,
    total_chars: full,
    container: String((content && content.tagName) || '').toLowerCase()
  };
})()
