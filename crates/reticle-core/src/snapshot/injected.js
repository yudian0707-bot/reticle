// S2 snapshot 引擎（注入脚本）。
//
// 通过 `Page.addScriptToEvaluateOnNewDocument` 常驻页面，并在每个已加载的文档里
// 直接求值一次（`snapshot::ensure`），所以任何时刻都能用。
//
// 设计依据见 `docs/ref-egolite.md`（ego-lite 的 snapshot 机制调研）：
//   * ref 是「SDK 侧分配的 token，绑定 frame + document + 元素身份」，不是 DOM 序号；
//   * ref 表存身份不存选择器；失效就硬失败，绝不拿 role/name 猜一个替身；
//   * 压缩在序列化阶段做一次（我们这里的「序列化」就是注入脚本本身）；
//   * locator 唯一性只在采集时校验一次，唯一性不成立就整条省略（绝不外泄 sentinel）。
//
// 本文件的结构：
//   1. ref 表 + MutationObserver（元素消失/重建时收敛，不无限增长）
//   2. 可见性判定 / 角色推导 / 可访问名 / 值 / 状态位
//   3. 稳定选择器候选链（id > data-testid > role+name > href > 结构路径）
//   4. 遍历 + 折叠（无名容器不产出节点，只用缩进承载分组） + 文本去重 / 截断
//   5. 紧凑文本渲染 + 差分 + 对外 API（window.__ab）
(() => {
  'use strict';

  // 幂等：每次 CLI 调用都会注入一次，同一个 document 里只初始化一次。
  if (window.__ab && window.__ab.v >= 2) return;

  const V = 2;

  const CFG = {
    // 单次快照最多产出多少个节点（含 ref 元素、标题、具名容器、文本行）
    maxNodes: 400,
    // 文本行累计字符上限（超出后不再产出文本行，但仍产出可交互元素）
    maxTextChars: 4000,
    // 名字 / 文本节点截断长度
    nameMax: 100,
    textMax: 120,
    // 缩进层数上限（只统计「产出了节点」的祖先，不含被折叠的无名容器）
    maxDepth: 6,
    // 同一段文本最多出现几次（多余的算重复文本，剔除）
    maxTextRepeat: 2,
    // 一个 MutationObserver 批次里增删节点超过它就认为「整页换了」，ref 硬失效
    bigChurn: 600,
    // 已失效 ref 的记忆上限（用于区分 stale / unknown 两种错误文案）
    retiredMax: 800,
    // 遍历墙钟上限：超时后停止遍历并标记 truncated（保护巨型页面）
    walkBudgetMs: 3000
  };

  // 整棵子树都不产出的标签
  const SKIP_TAGS = {
    SCRIPT: 1, STYLE: 1, NOSCRIPT: 1, TEMPLATE: 1, HEAD: 1, META: 1, LINK: 1,
    TITLE: 1, BASE: 1, BR: 1, HR: 1, CANVAS: 1, MAP: 1, AREA: 1, COL: 1,
    COLGROUP: 1, PARAM: 1, SOURCE: 1, TRACK: 1, WBR: 1
  };

  // 地标型 role：**有名字且名字不长**时产出一行 container（承载分组语义），
  // 没有名字/名字是一坨正文时折叠成缩进。
  const CONTAINER_ROLES = {
    navigation: 1, main: 1, banner: 1, contentinfo: 1, region: 1, search: 1,
    form: 1, article: 1, complementary: 1, list: 1, tablist: 1, menu: 1,
    menubar: 1, toolbar: 1, grid: 1, tree: 1, dialog: 1, alertdialog: 1,
    feed: 1, group: 1
  };

  // 结构化/行内 role：永远不产出自己那一行，只穿透（否则正文会被抄两遍：
  // 一遍在 `listitem "结果全文"`，一遍在它内部的 link 上）。
  const FOLD_ROLES = {
    listitem: 1, table: 1, rowgroup: 1, row: 1, cell: 1, gridcell: 1,
    columnheader: 1, rowheader: 1, status: 1, alert: 1, log: 1, note: 1,
    tooltip: 1, tabpanel: 1, figure: 1, caption: 1, term: 1, definition: 1,
    blockquote: 1, code: 1, time: 1, mark: 1, meter: 1, progressbar: 1,
    scrollbar: 1, separator: 1, none: 1, presentation: 1, generic: 1,
    document: 1, marquee: 1, strong: 1, emphasis: 1, deletion: 1, insertion: 1,
    subscript: 1, superscript: 1, math: 1, directory: 1
  };

  // 产生 ref 的可交互选择器（用于「这个元素里还有别的可交互元素吗」的判断）
  const INTERACTIVE_SEL =
    'a[href],button,input:not([type="hidden"]),select,textarea,summary,' +
    '[role],[onclick],[contenteditable=""],[contenteditable="true"]';

  const TESTID_ATTRS = ['data-testid', 'data-test-id', 'data-test', 'data-qa'];

  // ---------------------------------------------------------------------------
  // 1. ref 表
  // ---------------------------------------------------------------------------

  const state = {
    v: V,
    epoch: 1,
    docId: Math.random().toString(36).slice(2, 10),
    // ref -> Element（只保留仍在本 document 里的元素）
    refs: new Map(),
    // Element -> ref （元素身份不变则 ref 不变，这是「连续两次快照 ref 不漂移」的依据）
    byEl: new WeakMap(),
    // ref 号的起点。由 Rust 侧按 Space 递增注入（window.__abSeed），
    // 保证**跨文档**也不会撞号：旧 ref 在新文档里直接「没分配过」，
    // 而不是恰好指向新文档的第 N 个元素（那是最危险的误点）。
    nextRef: Math.max(1, Math.floor(Number(window.__abSeed) || 0) || 1),
    // 已经失效的 ref（区分 stale / unknown 用）；有上限，不会无限增长
    retired: new Set(),
    // 上一次快照（差分基线），跨 CLI 进程共享（存在页面里）
    last: null,
    // 上一次见过的 URL（history API 只在 URL 真变时作废 ref）
    routeKey: String(location.href || ''),
    observer: null,
    dirty: 0
  };

  function retire(ref) {
    state.refs.delete(ref);
    if (state.retired.size >= CFG.retiredMax) {
      // Set 的迭代顺序是插入顺序：删掉最早的一批
      const drop = state.retired.size - CFG.retiredMax + 1;
      let n = 0;
      for (const r of state.retired) {
        if (n++ >= drop) break;
        state.retired.delete(r);
      }
    }
    state.retired.add(ref);
  }

  // 硬失效：ref 表整体作废（epoch 自增）。路由切换 / SPA 大换血时用这个，
  // 之后任何旧 ref 都会明确报 stale，而不是去点一个「看起来同名」的新元素。
  //
  // 注意 `nextRef` **不清零**：ref 号必须单调递增，否则重编号后「旧的 @3」会
  // 恰好指向新分配的第 3 个元素 —— 那正是最危险的误点。清空的只是映射表。
  function rebase(reason) {
    for (const r of state.refs.keys()) retire(r);
    state.refs.clear();
    state.byEl = new WeakMap();
    state.epoch += 1;
    state.last = null;
    state.dirty += 1;
    try {
      window.__abLastRebase = { reason: String(reason || ''), at: Date.now(), epoch: state.epoch };
    } catch (e) {
      /* 忽略 */
    }
  }

  // 清理已经脱离文档的 ref（元素被移除/替换）。这是「不无限增长」的第一道闸。
  function prune() {
    let removed = 0;
    for (const [ref, el] of state.refs) {
      if (!el || !el.isConnected || el.ownerDocument !== document) {
        retire(ref);
        removed += 1;
      }
    }
    // 第二道闸：映射表本身有界（页面反复重建同构 DOM 时也只会保留还活着的元素）。
    // 这里**不重置** ref 号，理由见 rebase()：重置会造成旧 ref 指向新元素。
    if (state.refs.size > CFG.maxNodes * 8) {
      rebase('ref-table-grow');
    }
    return removed;
  }

  function refFor(el) {
    const known = state.byEl.get(el);
    if (known !== undefined && state.refs.get(known) === el) return known;
    const ref = state.nextRef++;
    state.byEl.set(el, ref);
    state.refs.set(ref, el);
    return ref;
  }

  // ---------------------------------------------------------------------------
  // 2. MutationObserver + 路由监听
  // ---------------------------------------------------------------------------

  function onMutations(records) {
    let churn = 0;
    for (let i = 0; i < records.length; i += 1) {
      churn += records[i].addedNodes.length + records[i].removedNodes.length;
    }
    state.dirty += 1;
    if (churn >= CFG.bigChurn) {
      // 整页换血（SPA 首屏渲染、列表整段替换）：ref 直接硬失效，
      // 比逐个 prune 更安全，也避免「同名元素被当成原来那个」。
      rebase('big-churn');
      return;
    }
    prune();
  }

  function startObserver() {
    if (state.observer) return;
    try {
      state.observer = new MutationObserver(onMutations);
      state.observer.observe(document.documentElement || document, {
        childList: true,
        subtree: true,
        attributes: true,
        attributeFilter: ['id', 'class', 'role', 'aria-label', 'aria-hidden', 'disabled', 'checked', 'value', 'hidden']
      });
    } catch (e) {
      state.observer = null;
    }
  }

  // 接管 history API：SPA 的 pushState/replaceState 不触发任何事件，
  // 不主动 patch 的话「路由切换后旧 ref 失效」这条做不到。
  function hookHistory() {
    try {
      const fire = () => {
        // 只在 URL 真的变了时才作废：有些站点滚动/输入时也在 replaceState，
        // 一律作废会把 ref 打得没法用。
        const key = String(location.href || '');
        if (key === state.routeKey) return;
        state.routeKey = key;
        rebase('route-change');
      };
      const wrap = (name) => {
        const orig = history[name];
        if (typeof orig !== 'function' || orig.__abWrapped) return;
        const patched = function () {
          const out = orig.apply(this, arguments);
          fire();
          return out;
        };
        patched.__abWrapped = true;
        history[name] = patched;
      };
      wrap('pushState');
      wrap('replaceState');
      window.addEventListener('popstate', fire, true);
      window.addEventListener('hashchange', fire, true);
      // 页面内链接点击导致的整页导航由新文档重新注入处理，这里不用管。
    } catch (e) {
      /* 忽略 */
    }
  }

  // ---------------------------------------------------------------------------
  // 主世界 pushState 不走 isolated world 的 patched history：resolve/snapshot 先对一遍 URL。
  function syncRoute() {
    const now = String(location.href || '');
    if (now !== state.routeKey) {
      state.routeKey = now;
      rebase('route-change');
      return true;
    }
    return false;
  }

  // 3. 可见性 / 角色 / 名字 / 值 / 状态
  // ---------------------------------------------------------------------------

  const squash = (s) =>
    String(s == null ? '' : s)
      // NBSP、零宽、双向控制符、BOM 全部折叠成普通空格再压缩
      .replace(/[\s\u00a0\u200b-\u200f\u202a-\u202e\u2060\ufeff]+/g, ' ')
      .trim();

  const clip = (s, n) => (s.length > n ? s.slice(0, n - 1) + '…' : s);

  const meaningful = (s) => /[\p{L}\p{N}]/u.test(s);

  const quote = (s) => JSON.stringify(String(s == null ? '' : s));

  function visibleBox(el) {
    let r;
    try {
      r = el.getBoundingClientRect();
    } catch (e) {
      return false;
    }
    return !!r && r.width > 0 && r.height > 0;
  }

  function isVisible(el) {
    // checkVisibility 一次调用就覆盖 display:none / visibility / content-visibility
    //（含祖先），比逐级 getComputedStyle 便宜也更准。
    try {
      if (typeof el.checkVisibility === 'function') {
        if (!el.checkVisibility({ checkOpacity: true, checkVisibilityCSS: true, contentVisibilityAuto: true })) {
          return false;
        }
      }
    } catch (e) {
      /* 忽略，退化到 bbox 判定 */
    }
    return visibleBox(el);
  }

  function implicitRole(el) {
    const tag = el.tagName;
    if (tag === 'A') return el.hasAttribute('href') ? 'link' : 'clickable';
    if (tag === 'BUTTON') return 'button';
    if (tag === 'SUMMARY') return 'button';
    if (tag === 'SELECT') return el.multiple ? 'listbox' : 'combobox';
    if (tag === 'TEXTAREA') return 'textbox';
    if (tag === 'OPTION') return 'option';
    if (tag === 'IMG') return 'image';
    if (/^H[1-6]$/.test(tag)) return 'heading';
    if (tag === 'INPUT') {
      const type = String(el.type || 'text').toLowerCase();
      if (type === 'submit' || type === 'button' || type === 'reset' || type === 'image') return 'button';
      if (type === 'checkbox') return 'checkbox';
      if (type === 'radio') return 'radio';
      if (type === 'range') return 'slider';
      if (type === 'file') return 'file';
      if (type === 'search') return 'searchbox';
      return 'textbox';
    }
    if (el.isContentEditable) return 'textbox';
    return '';
  }

  // 返回 null（不产出节点）或 { role, ref?, text?, heading?, container? }
  function classify(el, style) {
    const explicit = squash(el.getAttribute('role')).toLowerCase();
    if (explicit) {
      if (CONTAINER_ROLES[explicit]) return { role: explicit, container: true };
      if (FOLD_ROLES[explicit]) return { role: explicit, fold: true };
      return { role: explicit, interactive: true };
    }
    const tag = el.tagName;
    if (tag === 'INPUT') {
      const type = String(el.type || 'text').toLowerCase();
      if (type === 'hidden') return null;
      return { role: implicitRole(el), interactive: true };
    }
    if (tag === 'A' || tag === 'BUTTON' || tag === 'SELECT' || tag === 'TEXTAREA' || tag === 'SUMMARY') {
      return { role: implicitRole(el), interactive: true };
    }
    if (el.isContentEditable) return { role: 'textbox', interactive: true };
    if (el.hasAttribute('onclick')) return { role: implicitRole(el) || 'clickable', interactive: true };
    if (/^H[1-6]$/.test(tag)) return { role: 'heading', heading: true };
    if (tag === 'IMG') {
      // 装饰性 img / 图标折叠掉：没有 alt 或 alt 只有一个字符就不产出
      const alt = squash(el.getAttribute('alt'));
      return meaningful(alt) && alt.length >= 2 ? { role: 'image', image: true } : null;
    }
    if (style && style.cursor === 'pointer') {
      // cursor:pointer 的容器：如果里面还有别的可交互元素，就只是外壳（当容器穿过去），
      // 否则才当成一个可点的匿名控件。
      let hasInner = false;
      try {
        hasInner = el.childElementCount > 0 && !!el.querySelector(INTERACTIVE_SEL);
      } catch (e) {
        hasInner = false;
      }
      if (hasInner) return null;
      return { role: implicitRole(el) || 'clickable', interactive: true };
    }
    return null;
  }

  function labelText(el) {
    // label[for=id] / 祖先 label
    try {
      if (el.id) {
        const l = document.querySelector('label[for="' + CSS.escape(el.id) + '"]');
        if (l) return squash(l.textContent);
      }
      const wrap = el.closest ? el.closest('label') : null;
      if (wrap) return squash(wrap.textContent);
    } catch (e) {
      /* 忽略 */
    }
    return '';
  }

  function labelByText(el) {
    const byIds = squash(el.getAttribute('aria-labelledby'));
    if (!byIds) return '';
    const parts = [];
    for (const id of byIds.split(/\s+/)) {
      if (!id) continue;
      const target = document.getElementById(id);
      if (target) parts.push(squash(target.textContent));
    }
    return squash(parts.join(' '));
  }

  function accessibleName(el) {
    // 顺序大致跟 accname 规范一致：aria-labelledby > aria-label > label > 其余
    const joined = labelByText(el);
    if (joined) return clip(joined, CFG.nameMax);
    const aria = squash(el.getAttribute('aria-label'));
    if (aria) return clip(aria, CFG.nameMax);

    const tag = el.tagName;
    const isForm = tag === 'INPUT' || tag === 'SELECT' || tag === 'TEXTAREA';
    if (isForm) {
      const label = labelText(el);
      if (label) return clip(label, CFG.nameMax);
      const placeholder = squash(el.getAttribute('placeholder'));
      if (placeholder) return clip(placeholder, CFG.nameMax);
      if (tag === 'INPUT') {
        const type = String(el.type || 'text').toLowerCase();
        if (type === 'submit' || type === 'button' || type === 'reset') {
          const value = squash(el.value);
          if (value) return clip(value, CFG.nameMax);
        }
      }
      const title = squash(el.getAttribute('title'));
      if (title) return clip(title, CFG.nameMax);
      const nameAttr = squash(el.getAttribute('name'));
      if (nameAttr) return clip(nameAttr, CFG.nameMax);
      const typeAttr = squash(el.getAttribute('type'));
      return typeAttr ? clip(typeAttr, CFG.nameMax) : 'input';
    }

    const text = squash(el.innerText || el.textContent);
    if (text) return clip(text, CFG.nameMax);
    const alt = squash(el.getAttribute('alt'));
    if (alt) return clip(alt, CFG.nameMax);
    const title = squash(el.getAttribute('title'));
    if (title) return clip(title, CFG.nameMax);
    const value = squash(el.getAttribute('value'));
    if (value) return clip(value, CFG.nameMax);
    // 图片链接 / 图标按钮：自己没文字，名字藏在后代身上（img[alt]、title、aria-label）。
    // 不这么做就只能输出一个空洞的 `link [ref=2]`，LLM 完全没法判断它是干什么的。
    try {
      const d = el.querySelector('[aria-label],[title],img[alt],svg title');
      if (d) {
        const cand = squash(
          d.getAttribute('aria-label') || d.getAttribute('title') || d.getAttribute('alt') || d.textContent
        );
        if (meaningful(cand) && cand.length >= 2) return clip(cand, CFG.nameMax);
      }
    } catch (e) {
      /* 忽略 */
    }
    return '';
  }

  function valueOf(el) {
    const tag = el.tagName;
    if (tag === 'SELECT') {
      const opts = [];
      for (const o of el.selectedOptions || []) opts.push(squash(o.textContent));
      const joined = squash(opts.join(', '));
      if (joined) return clip(joined, CFG.nameMax);
      return '';
    }
    if (tag === 'INPUT' || tag === 'TEXTAREA') {
      const type = String(el.type || '').toLowerCase();
      if (type === 'checkbox' || type === 'radio' || type === 'file' || type === 'submit' || type === 'button' || type === 'reset' || type === 'image') {
        return '';
      }
      const v = el.value === undefined || el.value === null ? '' : String(el.value);
      return v ? clip(squash(v), CFG.nameMax) : '';
    }
    if (el.isContentEditable) {
      const v = squash(el.textContent);
      return v ? clip(v, CFG.nameMax) : '';
    }
    const ariaValue = squash(el.getAttribute('aria-valuetext')) || squash(el.getAttribute('aria-valuenow'));
    return ariaValue ? clip(ariaValue, CFG.nameMax) : '';
  }

  function statesOf(el) {
    const out = [];
    const ariaChecked = squash(el.getAttribute('aria-checked')).toLowerCase();
    if (el.checked === true || ariaChecked === 'true') out.push('checked');
    else if (ariaChecked === 'mixed') out.push('mixed');
    const ariaExpanded = squash(el.getAttribute('aria-expanded')).toLowerCase();
    if (ariaExpanded === 'true') out.push('expanded');
    else if (ariaExpanded === 'false') out.push('collapsed');
    if (el.disabled === true || squash(el.getAttribute('aria-disabled')).toLowerCase() === 'true') out.push('disabled');
    if (el.required === true || squash(el.getAttribute('aria-required')).toLowerCase() === 'true') out.push('required');
    if (squash(el.getAttribute('aria-selected')).toLowerCase() === 'true') out.push('selected');
    if (squash(el.getAttribute('aria-pressed')).toLowerCase() === 'true') out.push('pressed');
    return out;
  }

  // ---------------------------------------------------------------------------
  // 4. 稳定选择器候选链（唯一性只在这里校验一次）
  // ---------------------------------------------------------------------------

  function idCandidate(el) {
    const id = el.id;
    if (!id || id.length > 60) return '';
    if (!/^[A-Za-z][\w:-]*$/.test(id)) return '';
    try {
      // 比 querySelectorAll 便宜得多，而且顺带证明唯一
      if (document.getElementById(id) === el) return '#' + CSS.escape(id);
    } catch (e) {
      /* 忽略 */
    }
    return '';
  }

  function testidCandidate(el) {
    for (const attr of TESTID_ATTRS) {
      const v = el.getAttribute(attr);
      if (!v) continue;
      const sel = '[' + attr + '=' + quote(v) + ']';
      try {
        const hits = document.querySelectorAll(sel);
        if (hits.length === 1 && hits[0] === el) return sel;
      } catch (e) {
        /* 忽略 */
      }
    }
    return '';
  }

  function structPath(el) {
    const parts = [];
    let cur = el;
    let guard = 0;
    while (cur && cur.nodeType === 1 && guard < 14) {
      if (cur === document.body) {
        parts.unshift('body');
        break;
      }
      const tag = cur.tagName.toLowerCase();
      let idx = 1;
      let sib = cur;
      while ((sib = sib.previousElementSibling)) {
        if (sib.tagName === cur.tagName) idx += 1;
      }
      parts.unshift(tag + ':nth-of-type(' + idx + ')');
      if (!cur.parentElement) break;
      cur = cur.parentElement;
      guard += 1;
    }
    return parts.join(' > ');
  }

  // ---------------------------------------------------------------------------
  // 5. 遍历 + 折叠
  // ---------------------------------------------------------------------------

  // 可见模态框：role=dialog / aria-modal / <dialog open>，取第一个可见的。
  function visibleModal() {
    // 只认真正的模态语义：aria-modal=true 或 <dialog open>。
    // 裸 `role="dialog"` 可能只是页面里的一个普通区块（iw 金标里就有），不算模态。
    const sels = ['[aria-modal="true"]', 'dialog[open]'];
    for (let i = 0; i < sels.length; i += 1) {
      let list;
      try {
        list = document.querySelectorAll(sels[i]);
      } catch (e) {
        continue;
      }
      for (let k = 0; k < list.length; k += 1) {
        if (isVisible(list[k])) return list[k];
      }
    }
    return null;
  }

  // 页面里有没有自定义元素（tag 名带 '-'）。没有就不可能存在 closed shadow root，
  // Rust 侧据此跳过 depth=-1 + pierce 的整树 DOM.getDocument。
  function hasCustomElements() {
    const all = document.getElementsByTagName('*');
    for (let i = 0; i < all.length; i += 1) {
      const t = all[i].tagName;
      if (t && t.indexOf('-') >= 0) return true;
    }
    return false;
  }

  function collect(scope, o) {
    const opts = o || {};
    const rawClickable = !!opts.rawClickable;
    const t0 = Date.now();
    const nodes = [];
    const textSeen = new Map();
    let textChars = 0;
    let omitted = 0;
    let truncated = false;
    let modalEl = null;
    let modalAppended = false;
    let rootMissing = false;
    let rootReason = '';
    let rootHint = '';
    let root = document.body || document.documentElement;

    // 局部快照：root 可以是 ref（1001 / @1001 / ref=1001，走 api.resolve 校验 docId）或 CSS 选择器。
    if (opts.root) {
      const spec = String(opts.root).trim();
      let target = null;
      const refMatch = spec.match(/^(?:@|ref=)?([0-9]+)$/);
      if (refMatch) {
        const res = api.resolve(Number(refMatch[1]), o && o.expectDoc ? { docId: o.expectDoc } : null);
        if (res && res.ok) {
          target = res.el;
        } else {
          rootMissing = true;
          rootReason = 'ref-' + ((res && res.reason) || 'unknown');
          rootHint = (res && res.hint) || '请重新执行 snapshot';
        }
      } else {
        try {
          target = document.querySelector(spec);
          if (!target) {
            rootMissing = true;
            rootReason = 'not-found';
            rootHint = '选择器未匹配到元素: ' + spec;
          }
        } catch (e) {
          rootMissing = true;
          rootReason = 'bad-selector';
          rootHint = String((e && e.message) || e);
        }
      }
      if (!rootMissing && target) {
        root = target;
      }
    }
    if (!rootMissing) modalEl = visibleModal();

    const viewportH = window.innerHeight || 0;
    const viewportW = window.innerWidth || 0;

    if (!root || rootMissing) {
      return { nodes, textChars: 0, omitted: 0, truncated: false, ms: 0, rootMissing, rootReason, rootHint, modal: !!modalEl, modalAppended: false };
    }

    const budgetOver = () => nodes.length >= CFG.maxNodes || Date.now() - t0 > CFG.walkBudgetMs;

    const maxDepth = Math.max(0, Math.floor(Number(o && o.maxDepth) || 0));
    // 「祖先 1–2 层内已经有可交互 ref」——无名 clickable 折叠加据。
    const INTERACTIVE_ROLES = { button: 1, link: 1, menuitem: 1, tab: 1 };
    function hasInteractiveAncestor(depth) {
      for (let i = nodes.length - 1; i >= 0; i -= 1) {
        const n = nodes[i];
        if (!n.ref) continue;
        if (n.depth < depth - 2) return false;
        if (n.depth < depth && INTERACTIVE_ROLES[n.role]) return true;
      }
      return false;
    }

    function push(node) {
      nodes.push(node);
    }

    function flushText(raw, depth) {
      if (textChars >= CFG.maxTextChars) return;
      const text = squash(raw);
      if (text.length < 2 || !meaningful(text)) return;
      const seen = textSeen.get(text) || 0;
      if (seen >= CFG.maxTextRepeat) return;
      textSeen.set(text, seen + 1);
      const clipped = clip(text, CFG.textMax);
      if (nodes.length >= CFG.maxNodes) {
        truncated = true;
        return;
      }
      push({ ref: 0, role: 'text', name: clipped, depth });
      textChars += clipped.length;
    }

    // 文本 + 子元素按文档顺序摊平：文本先于其后的元素产出。
    function walkChildren(el, depth) {
      let buf = '';
      const kids = el.childNodes;
      for (let i = 0; i < kids.length; i += 1) {
        const c = kids[i];
        if (c.nodeType === 3) {
          buf += c.nodeValue + ' ';
        } else if (c.nodeType === 1) {
          if (buf) {
            flushText(buf, depth);
            buf = '';
          }
          walk(c, depth);
          if (budgetOver()) {
            truncated = true;
            return;
          }
        }
      }
      if (buf) flushText(buf, depth);
    }

    function insideViewport(el) {
      if (scope !== 'viewport') return true;
      let r;
      try {
        r = el.getBoundingClientRect();
      } catch (e) {
        return false;
      }
      return r.bottom > 0 && r.top < viewportH && r.right > 0 && r.left < viewportW;
    }

    function relDepth(el) {
      let d = 0;
      let p = el;
      while (p && p !== root && d < 64) { p = p.parentElement; d += 1; }
      return d;
    }

    function walk(el, depth) {
      if (maxDepth > 0 && relDepth(el) > maxDepth) return;
      if (!el || el.nodeType !== 1) return;
      if (SKIP_TAGS[el.tagName]) return;
      // aria-hidden 子树整棵不产出（要求 2）
      if (squash(el.getAttribute('aria-hidden')).toLowerCase() === 'true') return;
      if (el.hasAttribute('hidden')) return;
      // 图标字体 / 装饰性 svg 折叠
      if (el.tagName === 'SVG' || el.tagName === 'svg') return;

      // 子 frame：本 frame 的 DOM 里只有 iframe 元素本身，里面的内容在另一个
      // document / 进程里。这里先产出一个 iframe 节点（ref 仍绑定这个元素），
      // Rust 侧再逐帧注入同一份脚本，把子 frame 的节点挂到它下面；
      // 够不到的（OOPIF / 跨源）改写成 frame=unreachable，绝不静默丢。
      if (el.tagName === 'IFRAME' || el.tagName === 'FRAME') {
        let box = null;
        try {
          box = el.getBoundingClientRect();
        } catch (e) {
          box = null;
        }
        if (box && (box.width <= 0 || box.height <= 0)) return;
        const ref = refFor(el);
        const name =
          accessibleName(el) ||
          squash(el.getAttribute('title')) ||
          squash(el.getAttribute('name')) ||
          '';
        let url = '';
        try { url = String(el.src || ''); } catch (e) { url = ''; }
        push({ ref, role: 'iframe', name, depth, frame: 'pending', frameUrl: url });
        return;
      }

      let style = null;
      try {
        style = window.getComputedStyle(el);
      } catch (e) {
        style = null;
      }
      if (style) {
        if (style.display === 'none') return;
        if (style.visibility === 'hidden' || style.visibility === 'collapse') return;
      }

      const kind = classify(el, style);
      if (kind && kind.interactive) {
        if (!isVisible(el)) {
          // 不可见的可交互元素不产出，但里面可能还有可见的东西（例如隐藏的 file input 之外）
          walkChildren(el, depth);
          return;
        }
        if (!insideViewport(el)) {
          omitted += 1;
          return;
        }
        const role = kind.role || 'clickable';
        const a11yName = accessibleName(el);
        // 无名 clickable（挂在 button/link/menuitem/tab 里的壳子）默认折叠：
        // 它只会烧 token、并让模型点到没有语义的容器。`--raw-clickable` 还原。
        if (
          !rawClickable &&
          role === 'clickable' &&
          !a11yName &&
          !el.hasAttribute('aria-label') &&
          !valueOf(el) &&
          !(el.tagName === 'A' && el.href) &&
          hasInteractiveAncestor(depth)
        ) {
          walkChildren(el, depth);
          return;
        }
        const ref = refFor(el);
        const node = {
          ref,
          role,
          name: a11yName,
          depth
        };
        const value = valueOf(el);
        if (value) node.value = value;
        const states = statesOf(el);
        if (states.length) node.states = states;
        if (el.tagName === 'A' && el.href) node.href = String(el.href);
        push(node);
        // 只有确实还嵌着别的可交互元素时才往下走（<a><div><button> 这类）
        if (el.childElementCount > 0) {
          let inner = false;
          try {
            inner = !!el.querySelector(INTERACTIVE_SEL);
          } catch (e) {
            inner = false;
          }
          if (inner) walkChildren(el, depth + 1);
        }
        return;
      }

      if (kind && (kind.heading || kind.image)) {
        if (!isVisible(el)) {
          walkChildren(el, depth);
          return;
        }
        const node = { ref: 0, role: kind.role, name: accessibleName(el), depth };
        if (el.tagName === 'IMG') node.image = true;
        push(node);
        // 标题里常挂「编辑」链接：只在真的有可交互后代时才下钻
        if (el.childElementCount > 0) {
          let inner = false;
          try {
            inner = !!el.querySelector(INTERACTIVE_SEL);
          } catch (e) {
            inner = false;
          }
          if (inner) walkChildren(el, depth + 1);
        }
        return;
      }

      if (kind && (kind.container || kind.fold)) {
        // 具名（且名字不是一坨正文）的地标容器才产出一行；其余折叠成缩进 ——
        // 不占字符，但分组语义还在（子节点缩进一级）。
        const explicitLabel =
          squash(el.getAttribute('aria-label')) || squash(labelByText(el));
        const label = explicitLabel && explicitLabel.length <= 40 ? explicitLabel : '';
        if (kind.container && label) {
          push({ ref: 0, role: kind.role === 'navigation' ? 'nav' : kind.role, name: label, depth });
          walkChildren(el, depth + 1);
          return;
        }
        walkChildren(el, depth);
        return;
      }

      walkChildren(el, depth);
    }

    walk(root, 0);

    // 节点预算被截断、而弹窗里一个节点都没挤进来 → 补一轮「只走弹窗子树」，
    // 保证模态框（确认框 / 登录框）在预算紧张时不被截断（0.6.0）。
    if (modalEl && (truncated || nodes.length >= CFG.maxNodes)) {
      const hasModalNode = nodes.some((n) => {
        if (!n.ref) return false;
        const el = state.refs.get(n.ref);
        return !!(el && modalEl.contains(el));
      });
      if (!hasModalNode) {
        const before = nodes.length;
        walk(modalEl, 0);
        modalAppended = nodes.length > before;
      }
    }

    // ---- 选择器候选链（用到唯一性统计，所以放在遍历之后统一算一次） ----
    const roleNameCount = new Map();
    const hrefCount = new Map();
    for (const n of nodes) {
      if (!n.ref) continue;
      if (n.role && n.name) {
        const k = n.role + '\u0000' + n.name;
        roleNameCount.set(k, (roleNameCount.get(k) || 0) + 1);
      }
      if (n.href) hrefCount.set(n.href, (hrefCount.get(n.href) || 0) + 1);
    }
    for (const n of nodes) {
      if (!n.ref) continue;
      const el = state.refs.get(n.ref);
      if (!el) continue;
      const sels = [];
      const byId = idCandidate(el);
      if (byId) sels.push(byId);
      const byTestId = testidCandidate(el);
      if (byTestId) sels.push(byTestId);
      if (n.role && n.name) {
        const k = n.role + '\u0000' + n.name;
        if ((roleNameCount.get(k) || 0) === 1) {
          sels.push('role=' + n.role + '[name=' + quote(n.name) + ']');
        }
      }
      if (n.href && (hrefCount.get(n.href) || 0) === 1) {
        sels.push('href=' + n.href);
      }
      // 结构路径永远唯一（绝对 nth-of-type 路径），兜底
      sels.push(structPath(el));
      n.sels = sels;
      n.sel = sels[0];
      delete n.image;
    }
    for (const n of nodes) delete n.image;

    if (scope === 'viewport' && !truncated) {
      // 视口快照必须显式告诉 agent「下面还有内容」，否则会误判页面没东西
      try {
        const rest = document.querySelectorAll(INTERACTIVE_SEL);
        omitted += Math.max(0, rest.length - nodes.filter((n) => n.ref).length);
      } catch (e) {
        /* 忽略 */
      }
    }

    return {
      nodes,
      textChars,
      omitted,
      truncated: truncated || nodes.length >= CFG.maxNodes,
      ms: Date.now() - t0,
      rootMissing,
      modal: !!modalEl,
      modalAppended
    };
  }

  // ---------------------------------------------------------------------------
  // 6. 紧凑文本
  // ---------------------------------------------------------------------------

  // 同源链接在紧凑文本里只留 path+query：省下大量字符，且对 LLM 完全等价
  //（它已经知道当前页面 URL）。JSON 里始终是绝对地址。
  function shortHref(url) {
    try {
      const proto = String(location.protocol || '');
      if (proto !== 'http:' && proto !== 'https:') return url;
      const origin = String(location.origin || '');
      if (origin && url.indexOf(origin + '/') === 0) {
        const rest = url.slice(origin.length);
        return rest || '/';
      }
    } catch (e) {
      /* 忽略 */
    }
    return url;
  }

  function renderNode(n, opts) {
    const depth = Math.min(n.depth || 0, CFG.maxDepth);
    const indent = '  '.repeat(depth);
    let line = indent + n.role;
    if (n.name) line += ' ' + quote(n.name);
    const attrs = [];
    if (n.ref) attrs.push('ref=' + n.ref);
    if (n.value) attrs.push('value=' + quote(n.value));
    if (n.states && n.states.length) attrs.push(n.states.join(','));
    if (n.frame) attrs.push('frame=' + n.frame);
    if (attrs.length) line += ' [' + attrs.join(', ') + ']';
    if (n.href) line += ' -> ' + shortHref(n.href);
    if (opts && opts.withSel && n.sel) line += ' @' + n.sel;
    return line;
  }

  function render(snap) {
    const head = [];
    head.push('# ' + (snap.title || '(无标题)'));
    const bits = [snap.url];
    bits.push(snap.nodes.length + ' nodes');
    if (snap.refCount !== undefined) bits.push('refs=' + snap.refCount);
    if (snap.scope !== 'page') bits.push('scope=' + snap.scope);
    if (snap.truncated) bits.push('truncated');
    head.push(bits.join(' · '));
    if (snap.modal) head.push('[modal active]');
    const lines = head.slice();
    for (const n of snap.nodes) lines.push(renderNode(n));
    if (snap.omitted) lines.push('… 还有 ' + snap.omitted + ' 个视口外元素未列出（用 --scope page 取全页）');
    return lines.join('\n');
  }

  // ---------------------------------------------------------------------------
  // 7. 差分
  // ---------------------------------------------------------------------------

  function signature(n) {
    return [n.role || '', n.name || '', n.value || '', (n.states || []).join(','), n.href || ''].join('\u0001');
  }

  function buildDiff(cur) {
    const prev = state.last;
    if (!prev) {
      return { first: true };
    }
    const prevMap = new Map();
    for (const n of prev.nodes) if (n.ref) prevMap.set(n.ref, n);
    const curMap = new Map();
    for (const n of cur.nodes) if (n.ref) curMap.set(n.ref, n);

    const added = [];
    const changed = [];
    const removed = [];
    let unchanged = 0;
    for (const [ref, n] of curMap) {
      const old = prevMap.get(ref);
      if (!old) added.push(n);
      else if (signature(old) !== signature(n)) changed.push(n);
      else unchanged += 1;
    }
    for (const [ref, n] of prevMap) if (!curMap.has(ref)) removed.push(n);

    // 文本行按集合比较（文本没有 ref，不参与 ref 差分）
    const prevText = new Set(prev.nodes.filter((n) => n.role === 'text').map((n) => n.name));
    const curText = new Set(cur.nodes.filter((n) => n.role === 'text').map((n) => n.name));
    let textAdded = 0;
    let textRemoved = 0;
    for (const t of curText) if (!prevText.has(t)) textAdded += 1;
    for (const t of prevText) if (!curText.has(t)) textRemoved += 1;

    const unchangedAll =
      added.length === 0 &&
      changed.length === 0 &&
      removed.length === 0 &&
      textAdded === 0 &&
      textRemoved === 0 &&
      prev.url === cur.url &&
      prev.epoch === cur.epoch;

    return {
      first: false,
      unchanged: unchangedAll,
      added,
      removed,
      changed,
      unchangedCount: unchanged,
      textAdded,
      textRemoved,
      urlChanged: prev.url !== cur.url,
      epochChanged: prev.epoch !== cur.epoch
    };
  }

  function renderDiff(d) {
    if (d.first) return 'diff: 首次快照（无基线）';
    if (d.unchanged) return 'unchanged';
    const lines = [];
    lines.push(
      'diff: +' + d.added.length + ' -' + d.removed.length + ' ~' + d.changed.length +
        ' (unchanged ' + d.unchangedCount + ')' +
        (d.textAdded || d.textRemoved ? ' text +' + d.textAdded + '/-' + d.textRemoved : '') +
        (d.urlChanged ? ' url-changed' : '') +
        (d.epochChanged ? ' epoch=' + d.epoch : '')
    );
    for (const n of d.added) lines.push('  + ' + renderNode(n));
    for (const n of d.changed) lines.push('  ~ ' + renderNode(n));
    for (const n of d.removed) lines.push('  - ' + renderNode(n));
    return lines.join('\n');
  }

  // ---------------------------------------------------------------------------
  // 8. 对外 API
  // ---------------------------------------------------------------------------

  function snapshot(opts) {
    syncRoute();
    const o = opts || {};
    const scope = o.scope === 'viewport' ? 'viewport' : 'page';
    const removed = prune();
    const collected = collect(scope, {
      rawClickable: !!o.rawClickable,
      root: o.root == null ? '' : String(o.root),
      maxDepth: o.depth == null ? 0 : Number(o.depth) || 0,
      expectDoc: o.expectDoc == null ? null : String(o.expectDoc)
    });
    if (collected.rootMissing) {
      const reason = collected.rootReason || 'not-found';
      const hint = collected.rootHint || ('root 不存在（ref 已失效或选择器没匹配到）: ' + String(o.root));
      return { error: hint, reason };
    }
    // `-i / --interactive`：只留可交互节点（ref>0）与标题（最小结构上下文），
    // ref 号在 collect 里已经分配好，后续动作照常用。
    let interactiveDropped = 0;
    if (o.interactive) {
      const before = collected.nodes.length;
      collected.nodes = collected.nodes.filter(
        (n) => n.ref > 0 || /^heading/.test(String(n.role || ''))
      );
      interactiveDropped = before - collected.nodes.length;
    }
    const snap = {
      v: V,
      epoch: state.epoch,
      docId: state.docId,
      url: String(location.href || ''),
      title: String(document.title || ''),
      scope,
      nodes: collected.nodes,
      refCount: collected.nodes.filter((n) => n.ref).length,
      omitted: collected.omitted,
      truncated: collected.truncated,
      modal: !!collected.modal,
      modalAppended: !!collected.modalAppended
    };
    const diff = o.diff ? buildDiff(snap) : null;
    if (diff) snap.diff = diff;
    state.last = { nodes: snap.nodes.map((n) => Object.assign({}, n)), url: snap.url, epoch: snap.epoch };
    state.dirty = 0;

    const total = render(snap).length;
    snap.stats = {
      epoch: state.epoch,
      seed: Math.max(0, Math.floor(Number(window.__abSeed) || 0)),
      docId: state.docId,
      html: (document.documentElement && document.documentElement.outerHTML.length) || 0,
      domNodes: document.getElementsByTagName('*').length,
      emitted: snap.nodes.length,
      refs: snap.refCount,
      textChars: collected.textChars,
      totalChars: total,
      pruned: removed,
      omitted: collected.omitted,
      truncated: collected.truncated,
      ms: collected.ms,
      modal: !!collected.modal,
      modalAppended: !!collected.modalAppended,
      hasCustomElements: document.getElementsByTagName('*').length <= 8000 ? hasCustomElements() : false,
      noClosedShadow: !!o.noClosedShadow,
      interactive: !!o.interactive,
      interactiveDropped: interactiveDropped,
      depth: o.depth == null ? null : Number(o.depth) || 0
    };
    snap.text = render(snap);
    if (diff) snap.diffText = renderDiff(diff);
    return snap;
  }

  // `screenshot --annotate` 用（0.9.0）：当前视口里可见交互元素的 ref + 视口坐标。
  // ref 与既有 snapshot refs 同源（window.__abRefs）；还没有 refs 就先建一次（scope=viewport）。
  function annotateTargets() {
    if (!state.refs || state.refs.size === 0) {
      try { snapshot({ scope: 'viewport' }); } catch (e) {}
    }
    // clientWidth/Height 不含滚动条，和截图 PNG 的实际像素对齐（有滚动条时 innerWidth 偏大）。
    const vw = document.documentElement.clientWidth || window.innerWidth || 0;
    const vh = document.documentElement.clientHeight || window.innerHeight || 0;
    const out = [];
    for (const [ref, el] of state.refs) {
      if (!el || !el.isConnected) continue;
      let r;
      try { r = el.getBoundingClientRect(); } catch (e) { continue; }
      if (r.width < 2 || r.height < 2) continue;
      if (r.bottom <= 0 || r.top >= vh || r.right <= 0 || r.left >= vw) continue;
      let cs = null;
      try { cs = getComputedStyle(el); } catch (e) { cs = null; }
      if (cs && (cs.visibility === 'hidden' || cs.display === 'none' || Number(cs.opacity) === 0)) continue;
      const k = cs ? classify(el, cs) : null;
      const role = (k && k.role) || String(el.getAttribute('role') || '').toLowerCase() || String(el.tagName || '').toLowerCase();
      const name = String(accessibleName(el) || '').slice(0, 60);
      const x = Math.max(0, r.left);
      const y = Math.max(0, r.top);
      const w = Math.min(vw, r.right) - x;
      const h = Math.min(vh, r.bottom) - y;
      if (w < 2 || h < 2) continue;
      out.push({ ref, role, name, x: Math.round(x), y: Math.round(y), w: Math.round(w), h: Math.round(h) });
    }
    out.sort((a, b) => (a.y - b.y) || (a.x - b.x) || (a.ref - b.ref));
    return { ok: true, dpr: window.devicePixelRatio || 1, vw: vw, vh: vh, items: out.slice(0, 140) };
  }

  // 把任意元素解析成 ref（closed shadow root 的宿主用：Rust 侧先把 backendNodeId
  // 解析成 DOM 对象，再 callFunctionOn 到这里拿 ref）。

  // 目标解析（0.6.0）：动作探针统一走这里，单次动作只传 spec（~100B），不再带 13KB 助手。
  // 规则与旧 QUERY_HELPER_JS 逐条对齐：ref / CSS / role= / href= / text= / xpath=。
  function queryBySpec(spec) {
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
      for (const a of document.querySelectorAll('a[href]')) {
        if (String(a.href) === want || String(a.getAttribute('href')) === want) return a;
      }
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
    if (spec.slice(0, 5) !== 'role=') return null;
    let rest = spec.slice(5);
    let namePart = null;
    const open = rest.indexOf('[name');
    if (open >= 0 && rest.charAt(rest.length - 1) === ']') {
      namePart = rest.slice(open + 5, -1);
      rest = rest.slice(0, open);
    }
    const role = rest.toLowerCase();
    let fuzzy = false;
    let want = '';
    if (namePart != null) {
      if (namePart.charAt(0) === '*') { fuzzy = true; namePart = namePart.slice(1); }
      const eq = namePart.indexOf('=');
      if (eq < 0) return null;
      const raw = namePart.slice(eq + 1).trim();
      try { want = JSON.parse(raw); } catch (e) { want = raw.replace(/^"|"$/g, ''); }
      want = norm(want);
    }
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
    for (const el of document.querySelectorAll('a[href],button,input,select,textarea,summary,[role],[onclick],[contenteditable]')) {
      const r = (el.getAttribute('role') || implicit(el) || '').toLowerCase();
      if (r !== role) continue;
      if (!want) return el;
      const name = norm(el.getAttribute('aria-label') || el.innerText || el.value || el.getAttribute('placeholder') || '');
      if (fuzzy ? name.indexOf(want) >= 0 : name === want) return el;
    }
    return null;
  }

  function resolveTarget(spec, expect) {
    if (spec == null) return { ok: false, reason: 'bad-selector', hint: 'target 不能为空' };
    const s = String(spec).trim();
    if (!s) return { ok: false, reason: 'bad-selector', hint: 'target 不能为空' };
    if (/^[0-9]+$/.test(s)) {
      const r = api.resolve(Number(s), expect);
      if (r && r.ok) return { ok: true, el: r.el };
      const reason = r ? r.reason : 'unknown';
      return {
        ok: false,
        reason: reason === 'stale' ? 'ref-stale' : 'ref-' + reason,
        hint: (r && r.hint) || '请重新执行 snapshot'
      };
    }
    try {
      if (s.slice(0, 5) === 'role=' || s.slice(0, 5) === 'href=' || s.slice(0, 5) === 'text=' || s.slice(0, 6) === 'xpath=') {
        const el = queryBySpec(s);
        if (!el) return { ok: false, reason: 'not-found', hint: '选择器未匹配到元素: ' + s };
        return { ok: true, el };
      }
      const el = document.querySelector(s);
      if (!el) return { ok: false, reason: 'not-found', hint: '选择器未匹配到元素: ' + s };
      return { ok: true, el };
    } catch (e) {
      return { ok: false, reason: 'bad-selector', hint: String((e && e.message) || e) };
    }
  }


  // 录制/Aim 用：把元素翻译成「稳定候选链」（0.7.0）。
  // 顺序：data-testid/… > #id > role+name > text= > placeholder/aria-label > CSS 路径。
  function nthOfTypeIndex(node) {
    const parent = node.parentElement;
    if (!parent) return 0;
    let idx = 0;
    for (let i = 0; i < parent.children.length; i++) {
      const sib = parent.children[i];
      if (sib.tagName === node.tagName) idx++;
      if (sib === node) break;
    }
    return idx;
  }
  function cssEscape(v) {
    return (window.CSS && window.CSS.escape)
      ? window.CSS.escape(String(v))
      : String(v).replace(/[^a-zA-Z0-9_-]/g, '\\$&');
  }
  function describeElement(el) {
    const normName = (s) => String(s == null ? '' : s).replace(/[\s\u00a0\u200b-\u200f]+/g, ' ').trim();
    const attrEsc = (v) => String(v).replace(/"/g, '\\"');
    const out = [];
    const add = (s) => { if (s && out.indexOf(s) < 0) out.push(s); };
    const attr = (n) => (el.getAttribute ? el.getAttribute(n) : null);
    for (const a of ['data-testid', 'data-test', 'data-cy', 'data-qa']) {
      const v = attr(a);
      if (v) add('[' + a + '="' + attrEsc(v) + '"]');
    }
    if (el.id) add('#' + cssEscape(el.id));
    const role = String(attr('role') || implicitRole(el) || '').toLowerCase();
    const name = normName(accessibleName(el));
    if (role && name) add('role=' + role + '[name=' + JSON.stringify(name.slice(0, 60)) + ']');
    const text = normName(el.innerText || '');
    if (text && text.length <= 60 && text.indexOf('\n') < 0) add('text=' + text);
    const ph = attr('placeholder');
    if (ph) add(el.tagName.toLowerCase() + '[placeholder="' + attrEsc(ph) + '"]');
    const al = attr('aria-label');
    if (al) add(el.tagName.toLowerCase() + '[aria-label="' + attrEsc(al) + '"]');
    let node = el;
    const parts = [];
    while (node && node.nodeType === 1 && parts.length < 6 && node !== document.body) {
      let part = node.tagName.toLowerCase();
      if (node.id) { parts.unshift('#' + cssEscape(node.id)); break; }
      const idx = nthOfTypeIndex(node);
      if (idx > 0) part += ':nth-of-type(' + idx + ')';
      parts.unshift(part);
      node = node.parentElement;
    }
    if (parts.length) add(parts.join(' > '));
    return { ok: true, tag: el.tagName, name, targets: out };
  }
  function describeTarget(spec, expect) {
    const r = resolveTarget(spec, expect);
    if (!r || !r.ok) return { ok: false, reason: (r && r.reason) || 'not-found', hint: (r && r.hint) || '' };
    return describeElement(r.el);
  }

  // 点击探针（0.7.0 从 action 的 CLICK_PROBE_JS 搬进来）：一次求值完成
  // 可见性 / enabled / 真实命中 / 危险词识别，返回点击坐标与诊断。
  function probeClick(spec, expect) {
    let el = null;
    const __t = resolveTarget(spec, expect);
    if (!__t || !__t.ok) {
      return { ok: false, reason: (__t && __t.reason) || 'not-found', hint: (__t && __t.hint) || '' };
    }
    el = __t.el;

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
  }
  function refOf(el) {
    if (!el || el.nodeType !== 1) return 0;
    return refFor(el);
  }

  // 用合并后的节点表重新渲染（子 frame 节点由 Rust 侧插进来，渲染仍走同一份代码）。
  function renderMerged(p) {
    return render({
      title: p && p.title,
      url: p && p.url,
      nodes: (p && p.nodes) || [],
      refCount: (p && p.refs) || 0,
      scope: (p && p.scope) || 'page',
      omitted: (p && p.omitted) || 0,
      truncated: !!(p && p.truncated),
      modal: !!(p && p.modal)
    });
  }

  // ── GUI Aim 模式（0.8.0）：按视口坐标取元素 + 检视信息 ─────────────────────
  // elementAtPoint 会穿透 shadow root；inspectAt 在命中后向上找最近的可交互祖先，
  // 再借用 describeTarget 的稳定候选链（data-testid > #id > role+name > text= > CSS）。
  function elementAtPoint(x, y) {
    let el = document.elementFromPoint(x, y);
    while (el && el.shadowRoot && el.shadowRoot.elementFromPoint) {
      const inner = el.shadowRoot.elementFromPoint(x, y);
      if (!inner || inner === el) break;
      el = inner;
    }
    return el || null;
  }
  function cssPathFor(el) {
    const parts = [];
    let node = el;
    while (node && node.nodeType === 1 && node !== document.body && parts.length < 6) {
      let part = node.tagName.toLowerCase();
      if (node.id) { parts.unshift('#' + cssEscape(node.id)); break; }
      const idx = nthOfTypeIndex(node);
      if (idx > 0) part += ':nth-of-type(' + idx + ')';
      parts.unshift(part);
      node = node.parentElement;
    }
    if (node === document.body) parts.unshift('body');
    return parts.length ? parts.join(' > ') : el.tagName.toLowerCase();
  }
  function inspectAt(x, y) {
    const hit = elementAtPoint(x, y);
    if (!hit) return { ok: false, reason: 'no-element' };
    const SEL = 'a,button,input,select,textarea,label,[role="button"],[role="link"],[role="tab"],[role="menuitem"],[role="checkbox"],[role="switch"],[onclick],[tabindex],[data-testid]';
    let el = hit;
    try { const up = hit.closest ? hit.closest(SEL) : null; if (up) el = up; } catch (e) {}
    const r = el.getBoundingClientRect();
    const d = describeElement(el);
    let role = '';
    try { role = String((el.getAttribute && el.getAttribute('role')) || (typeof implicitRole === 'function' ? implicitRole(el) : '') || '').toLowerCase(); } catch (e) {}
    let name = (d && d.name) ? String(d.name) : '';
    if (!name) { try { name = String((typeof accessibleName === 'function' ? accessibleName(el) : '') || '').trim(); } catch (e) {} }
    let text = String(el.innerText || el.value || '').trim();
    text = text.split('\n').join(' ').slice(0, 120);
    let ref = null;
    for (const pair of state.refs) {
      if (pair[1] === el || pair[1] === hit) { ref = pair[0]; break; }
    }
    return {
      ok: true,
      tag: String(el.tagName || ''),
      role: role,
      name: name.slice(0, 80),
      text: text,
      ref: ref,
      targets: (d && d.targets) || [],
      rect: { x: Math.round(r.x), y: Math.round(r.y), w: Math.round(r.width), h: Math.round(r.height) },
      hitTag: String(hit.tagName || ''),
      clickable: el !== hit || !!(el.matches && el.matches(SEL)),
      viewport: { w: window.innerWidth, h: window.innerHeight }
    };
  }

  const api = {
    v: V,
    refOf,
    resolveTarget,
    describeTarget,
    probeClick,
    elementAtPoint,
    inspectAt,
    renderMerged,
    get epoch() {
      return state.epoch;
    },
    get docId() {
      return state.docId;
    },
    get refCount() {
      return state.refs.size;
    },
    snapshot,
    annotateTargets,
    // 动作层用来把 ref 解析成元素；失败时给出明确原因（绝不猜替身）。
    //
    // `expect` = `{ docId }`：CLI 把「最近一次快照所属文档」传进来。ref 号在
    // **每个新文档里都从头分配**，跨文档只按号解析会点到一个完全不相干的新元素，
    // 所以这里先做文档身份校验 —— 不一致就直接判 stale。
    resolve(ref, expect) {
      syncRoute();
      const n = Number(ref);
      if (expect && expect.docId && String(expect.docId) !== state.docId) {
        return {
          ok: false,
          reason: 'stale',
          hint:
            'stale ref @' + n + '（它属于文档 docId=' + expect.docId +
            '，当前文档是 ' + state.docId + '，页面已导航/重建），请重新执行 snapshot'
        };
      }
      const el = state.refs.get(n);
      if (el && el.isConnected && el.ownerDocument === document) return { ok: true, el };
      prune();
      const again = state.refs.get(n);
      if (again && again.isConnected) return { ok: true, el: again };
      if (state.retired.has(n)) {
        return {
          ok: false,
          reason: 'stale',
          hint: 'stale ref @' + n + '（页面已变化或发生了路由切换，epoch=' + state.epoch + '），请重新执行 snapshot'
        };
      }
      return {
        ok: false,
        reason: 'unknown',
        hint: 'unknown ref @' + n + '（本次文档（docId=' + state.docId + '）从未分配过它），请重新执行 snapshot'
      };
    },
    // 主动让所有 ref 失效（导航、raw CDP 之后调用）
    invalidate(reason) {
      rebase(reason || 'manual');
      return { ok: true, epoch: state.epoch };
    },
    stats() {
      return {
        v: V,
        epoch: state.epoch,
        docId: state.docId,
        refs: state.refs.size,
        retired: state.retired.size,
        nextRef: state.nextRef,
        dirty: state.dirty,
        lastRebase: window.__abLastRebase || null,
        hasLast: !!state.last
      };
    }
  };

  // 0.10.0：非枚举挂载（Obscura 的 isolated world 与主世界共享 window，
  // Object.keys(window) 里不该多出 __ab；Chromium 真孤立世界里同样无副作用）。
  try {
    Object.defineProperty(window, '__ab', { value: api, enumerable: false, configurable: true, writable: true });
  } catch (e) {
    window.__ab = api;
  }
  // 兼容 S1 的动作层：`window.__abRefs` 仍然是「ref -> Element」的活映射
  try {
    Object.defineProperty(window, '__abRefs', {
      configurable: true,
      get() {
        return state.refs;
      }
    });
  } catch (e) {
    window.__abRefs = state.refs;
  }

  startObserver();
  hookHistory();
})();
