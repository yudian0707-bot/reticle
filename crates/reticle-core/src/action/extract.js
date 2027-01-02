(() => {
  const kind = /*KIND*/;
  const rootSpec = /*ROOT*/;
  const expectDoc = /*EXPECT_DOC*/;
  const clean = (s) => String(s || "").replace(/\s+/g, " ").trim();

  if (kind === "meta") {
    const meta = {};
    const og = {};
    const twitter = {};
    for (const el of document.querySelectorAll("meta")) {
      const content = el.getAttribute("content");
      if (content == null) continue;
      const prop = (el.getAttribute("property") || "").trim();
      const name = (el.getAttribute("name") || "").trim();
      if (prop.startsWith("og:")) {
        og[prop.slice(3)] = content;
      } else if (name.startsWith("twitter:") || prop.startsWith("twitter:")) {
        const key = (name.startsWith("twitter:") ? name : prop).slice(8);
        twitter[key] = content;
      } else if (name) {
        meta[name] = content;
      } else if (prop) {
        meta[prop] = content;
      }
    }
    const jsonLd = [];
    let jsonLdInvalid = 0;
    for (const s of document.querySelectorAll('script[type="application/ld+json"]')) {
      const raw = (s.textContent || "").trim();
      if (!raw) continue;
      try {
        jsonLd.push(JSON.parse(raw));
      } catch (_) {
        jsonLdInvalid += 1;
      }
    }
    const canonicalEl = document.querySelector('link[rel="canonical"]');
    const canonical = canonicalEl ? (canonicalEl.href || canonicalEl.getAttribute("href") || "") : "";
    return {
      ok: true,
      url: location.href,
      title: document.title || "",
      lang: document.documentElement ? (document.documentElement.lang || "") : "",
      canonical: canonical || null,
      meta,
      open_graph: og,
      twitter,
      json_ld: jsonLd,
      json_ld_invalid: jsonLdInvalid,
    };
  }

  // kind === "table"
  let scope = document;
  if (rootSpec) {
    let el = null;
    if (window.__ab && typeof window.__ab.resolveTarget === "function") {
      const r = window.__ab.resolveTarget(rootSpec, expectDoc);
      if (r && r.ok && r.el) {
        el = r.el;
      } else {
        return {
          ok: false,
          reason: (r && r.reason) || "not-found",
          hint: (r && r.hint) || String(rootSpec),
        };
      }
    } else {
      const raw = String(rootSpec).trim();
      const m = raw.match(/^(?:@|ref=)?([0-9]+)$/);
      if (m) {
        if (window.__abRefs && typeof window.__abRefs.get === "function") {
          el = window.__abRefs.get(Number(m[1])) || null;
        }
        if (!el) {
          return {
            ok: false,
            reason: "ref-stale",
            hint: "stale ref @" + m[1] + "；请重新执行 snapshot",
          };
        }
      } else {
        try {
          el = document.querySelector(rootSpec);
        } catch (e) {
          return { ok: false, reason: "bad-selector", hint: String(e) };
        }
        if (!el) {
          return { ok: false, reason: "not-found", hint: String(rootSpec) };
        }
      }
    }
    scope = el;
  }

  const tableEls = scope.tagName === "TABLE"
    ? [scope]
    : Array.from(scope.querySelectorAll("table"));

  // 只采集属于本表的直接行（跳过嵌套内层 <table> 的 tr），并按视觉节序 tHead → tBodies → tFoot 组织。
  const directRowsOfSection = (sec) =>
    Array.from(sec.children).filter((c) => c.tagName === "TR");

  const extractTable = (tbl, idx) => {
    const sections = [];
    if (tbl.tHead) {
      const rows = directRowsOfSection(tbl.tHead);
      if (rows.length > 0) sections.push({ kind: "thead", rows });
    }
    const directLooseRows = Array.from(tbl.children).filter((c) => c.tagName === "TR");
    if (directLooseRows.length > 0) {
      sections.push({ kind: "tbody", rows: directLooseRows });
    }
    for (const tb of Array.from(tbl.tBodies || [])) {
      const rows = directRowsOfSection(tb);
      if (rows.length > 0) sections.push({ kind: "tbody", rows });
    }
    if (tbl.tFoot) {
      const rows = directRowsOfSection(tbl.tFoot);
      if (rows.length > 0) sections.push({ kind: "tfoot", rows });
    }

    const grid = [];
    let headerRowCount = 0;
    let firstSectionRows = null;

    for (const sec of sections) {
      const baseRow = grid.length;
      const secLen = sec.rows.length;
      if (sec.kind === "thead") headerRowCount += secLen;
      if (!firstSectionRows) firstSectionRows = sec.rows;
      for (let sr = 0; sr < secLen; sr++) {
        const r = baseRow + sr;
        if (!grid[r]) grid[r] = [];
        const cells = Array.from(sec.rows[sr].children).filter(
          (c) => c.tagName === "TD" || c.tagName === "TH"
        );
        let cIdx = 0;
        for (const cell of cells) {
          while (grid[r][cIdx] !== undefined) cIdx++;
          const cs = Math.max(1, Math.min(32, parseInt(cell.getAttribute("colspan") || "1", 10) || 1));
          const rawRs = Math.max(1, Math.min(64, parseInt(cell.getAttribute("rowspan") || "1", 10) || 1));
          // rowspan 严格限制在当前 section 内部（HTML 规范），绝不跨 thead/tbody 或凭空造尾行。
          const rs = Math.min(rawRs, secLen - sr);
          const text = clean(cell.innerText || cell.textContent || "");
          for (let dr = 0; dr < rs; dr++) {
            if (!grid[r + dr]) grid[r + dr] = [];
            for (let dc = 0; dc < cs; dc++) {
              if (grid[r + dr][cIdx + dc] === undefined) {
                grid[r + dr][cIdx + dc] = text;
              }
            }
          }
          cIdx += cs;
        }
      }
    }

    const colCount = grid.reduce((m, row) => Math.max(m, row.length), 0);
    for (const row of grid) {
      while (row.length < colCount) row.push("");
      for (let i = 0; i < row.length; i++) {
        if (row[i] === undefined) row[i] = "";
      }
    }

    if (headerRowCount === 0 && firstSectionRows && firstSectionRows.length > 0) {
      const firstCells = Array.from(firstSectionRows[0].children).filter(
        (c) => c.tagName === "TD" || c.tagName === "TH"
      );
      if (firstCells.length > 0 && firstCells.every((c) => c.tagName === "TH")) {
        headerRowCount = 1;
      }
    }

    let rawHeaders = [];
    let bodyRows = grid;
    if (headerRowCount > 0 && grid.length >= headerRowCount) {
      for (let c = 0; c < colCount; c++) {
        const parts = [];
        for (let hr = 0; hr < headerRowCount; hr++) {
          const v = grid[hr][c];
          if (v && parts[parts.length - 1] !== v) parts.push(v);
        }
        rawHeaders.push(parts.join(" / ") || `col_${c + 1}`);
      }
      bodyRows = grid.slice(headerRowCount);
    } else if (grid.length > 0) {
      rawHeaders = grid[0].map((v, i) => v || `col_${i + 1}`);
      bodyRows = grid.slice(1);
    }

    // 列名去重（兼容 ["Score","Score","Score_2"] → ["Score","Score_2","Score_3"]），避免 records 静默覆盖。
    const used = new Set();
    const headers = rawHeaders.map((h) => {
      if (!used.has(h)) {
        used.add(h);
        return h;
      }
      let n = 2;
      while (used.has(`${h}_${n}`)) n++;
      const cand = `${h}_${n}`;
      used.add(cand);
      return cand;
    });

    const records = bodyRows.map((row) => {
      const obj = {};
      for (let c = 0; c < headers.length; c++) {
        Object.defineProperty(obj, headers[c], {
          value: row[c] ?? "",
          enumerable: true,
          writable: true,
          configurable: true,
        });
      }
      return obj;
    });

    // 只取本表直接 <caption>，绝不抓嵌套内层表的 caption。
    const captionEl = tbl.caption || null;
    return {
      index: idx,
      caption: captionEl ? clean(captionEl.textContent) : null,
      headers,
      rows: bodyRows,
      records,
      row_count: bodyRows.length,
      col_count: colCount,
    };
  };

  return {
    ok: true,
    url: location.href,
    title: document.title || "",
    tables: tableEls.map(extractTable),
  };
})()
