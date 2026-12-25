//! 页面稳定判定（`open` / `snapshot` 共用）。
//!
//! 为什么需要这一层（换内核 Edge→Chrome 后测出来的真实现象）：
//! `document.readyState === 'complete'` 只说明**文档和同步资源加载完了**，
//! 不说明首屏 JS 水合结束。在 .22 上实测 bing 搜索页：readyState 已经是 complete 时，
//! DOM 仍在后续 ~0.5–1.0 s 内持续变动（每 250 ms 几十到上百次 mutation），
//! 之后还有每 ~750 ms 一波的小抖动。这段窗口里连拍两次快照，会拍到
//! 「元素被换掉/数量不同」的两个半成品，表现出来就是 ref 表对不上、文本对不上。
//!
//! 判定口径（刻意只说「静默」，不说「加载完」）：
//! - 在页面里挂一个 `MutationObserver`（childList + subtree + characterData）；
//! - 连续 `quiet_ms` 没有任何 mutation ⇒ 认为这一瞬间的结构已经静下来；
//! - 总时限 `cap_ms`：像轮播/live tile 这种永远在动的页面**永远**不会静默，
//!   到点就带着 `capped=true` 返回，让调用方（和 agent）知道「这是拍的，但页在动」，
//!   而不是无限期吊住。
//!
//! 同时提供 [`notices`]：把「这页可能不是最终形态」的可观测信号（可见对话框 /
//! 同意弹窗 / readyState 未完成）显式回报给 `open` 的输出，避免 agent 拿着半成品
//! 快照却以为页面就长这样。

use serde_json::{json, Value};

use crate::cdp::CdpClient;
use crate::error::Result;

/// `open` 的默认静默窗口：DOM 连续这么久没有变动就算稳住了。
pub const OPEN_QUIET_MS: u64 = 300;
/// `open` 的默认总上限：超过它就不再等（页面在动就带着 capped 返回）。
pub const OPEN_CAP_MS: u64 = 5_000;
/// `snapshot` 的默认静默窗口（比 open 短：快照是高频操作，不能每次都等 300ms）。
pub const SNAPSHOT_QUIET_MS: u64 = 250;
/// `snapshot` 的默认总上限。
pub const SNAPSHOT_CAP_MS: u64 = 1_500;

/// 稳定判定的参数。
#[derive(Debug, Clone, Copy)]
pub struct SettleOptions {
    /// 连续多少毫秒没有 DOM 变动算「静默」
    pub quiet_ms: u64,
    /// 总墙钟上限
    pub cap_ms: u64,
}

impl SettleOptions {
    /// `open` 用的口径。
    pub const fn open() -> Self {
        Self {
            quiet_ms: OPEN_QUIET_MS,
            cap_ms: OPEN_CAP_MS,
        }
    }

    /// `snapshot` 用的口径。
    pub const fn snapshot() -> Self {
        Self {
            quiet_ms: SNAPSHOT_QUIET_MS,
            cap_ms: SNAPSHOT_CAP_MS,
        }
    }
}

impl Default for SettleOptions {
    fn default() -> Self {
        Self::open()
    }
}

/// 一次稳定判定的结果。
#[derive(Debug, Clone)]
pub struct SettleReport {
    /// 是不是在静默窗口内结束的（false = 撞到上限，页面还在动）
    pub quiet: bool,
    /// 是否撞到总上限
    pub capped: bool,
    /// 实际等了多久
    pub elapsed_ms: u64,
    /// 这段等待里观察到的 DOM 变动次数
    pub mutations: u64,
    /// 结束时的 `document.readyState`
    pub ready_state: String,
}

impl SettleReport {
    /// 能不能认为「拍到的就是最终结构」。
    pub fn stable(&self) -> bool {
        self.quiet && !self.capped
    }

    /// 拿不到判定时的兜底（不假装稳定）。
    pub fn unavailable() -> Self {
        Self {
            quiet: false,
            capped: true,
            elapsed_ms: 0,
            mutations: 0,
            ready_state: "unknown".to_string(),
        }
    }

    /// 落到 JSON（`open --json` 与 `snapshot --format json` 的 `stats.settle`）。
    pub fn to_json(&self) -> Value {
        json!({
            "quiet": self.quiet,
            "capped": self.capped,
            "stable": self.stable(),
            "elapsed_ms": self.elapsed_ms,
            "mutations": self.mutations,
            "ready_state": self.ready_state,
        })
    }

    /// 人类可读的一行。
    pub fn describe(&self) -> String {
        if self.stable() {
            format!(
                "稳定=是（{}ms 内 DOM 静默，变动 {} 次）",
                self.elapsed_ms, self.mutations
            )
        } else {
            format!(
                "稳定=否（等到上限 {}ms 仍在变，共 {} 次 DOM 变动）",
                self.elapsed_ms, self.mutations
            )
        }
    }
}

/// 页面里跑的等待脚本：静默 `__QUIET__` ms 或到 `__CAP__` ms 上限就返回。
///
/// 用 `Promise` + `Runtime.evaluate(awaitPromise)`，一次 CDP 往返拿到结果，
/// 不用在 Rust 侧轮询（轮询会在 `open` 的热路径上多加十几次往返）。
const SETTLE_JS: &str = r#"new Promise(function (resolve) {
  var quietMs = __QUIET__, capMs = __CAP__;
  var t0 = (window.performance && performance.now) ? performance.now() : Date.now();
  var last = t0, muts = 0, done = false, obs = null;
  function now() { return (window.performance && performance.now) ? performance.now() : Date.now(); }
  function finish(quiet, capped) {
    if (done) return;
    done = true;
    try { if (obs) obs.disconnect(); } catch (e) {}
    resolve({
      quiet: quiet,
      capped: capped,
      elapsedMs: Math.round(now() - t0),
      mutations: muts,
      readyState: String(document.readyState || '')
    });
  }
  try {
    obs = new MutationObserver(function (records) { muts += records.length; last = now(); });
    obs.observe(document.documentElement || document, { childList: true, subtree: true, characterData: true });
  } catch (e) { obs = null; }
  function tick() {
    if (done) return;
    var t = now();
    if (t - last >= quietMs) return finish(true, false);
    if (t - t0 >= capMs) return finish(false, true);
    setTimeout(tick, Math.min(100, Math.max(20, Math.floor(quietMs / 3))));
  }
  tick();
})"#;

/// 等到页面 DOM 静默（或撞上限）。
///
/// 失败（页面在等待期间导航/关闭）不返回错误也没意义 —— 调用方一律当作
/// 「没判定出来」，所以这里把 CDP 错误吞成 [`SettleReport::unavailable`]。
pub async fn wait(client: &CdpClient, opts: SettleOptions) -> SettleReport {
    let js = SETTLE_JS
        .replace("__QUIET__", &opts.quiet_ms.to_string())
        .replace("__CAP__", &opts.cap_ms.to_string());
    match client.evaluate_isolated(&js).await {
        Ok(value) => SettleReport {
            quiet: value.get("quiet").and_then(Value::as_bool).unwrap_or(false),
            capped: value.get("capped").and_then(Value::as_bool).unwrap_or(true),
            elapsed_ms: value
                .get("elapsedMs")
                .and_then(Value::as_u64)
                .unwrap_or_default(),
            mutations: value
                .get("mutations")
                .and_then(Value::as_u64)
                .unwrap_or_default(),
            ready_state: value
                .get("readyState")
                .and_then(Value::as_str)
                .unwrap_or("unknown")
                .to_string(),
        },
        Err(e) => {
            tracing::warn!(error = %e, "页面稳定判定失败（按「未稳定」处理）");
            SettleReport::unavailable()
        }
    }
}

/// 页面当下的「可能不是最终形态」信号。
///
/// 只做**观测与告知**，不替 agent 做决定：可见对话框/同意弹窗会遮挡内容，
/// 但要不要点掉、要不要重开，是上层的事。
#[derive(Debug, Clone, Default)]
pub struct PageNotices {
    /// `document.readyState`
    pub ready_state: String,
    /// 可见的对话框/模态框（`role=dialog|alertdialog`、`aria-modal=true`）的名字
    pub dialogs: Vec<String>,
    /// 命中的同意/隐私弹窗标记数（常见容器的通用特征，不针对某一站）
    pub consent_hits: u32,
}

impl PageNotices {
    /// 转成给 agent 看的提示行（空 Vec = 没有可报的）。
    pub fn messages(&self) -> Vec<String> {
        let mut out = Vec::new();
        if !self.ready_state.is_empty() && self.ready_state != "complete" {
            out.push(format!(
                "页面 readyState={}（还没到 complete），内容可能仍在加载",
                self.ready_state
            ));
        }
        if self.consent_hits > 0 {
            out.push(format!(
                "检测到同意/隐私弹窗（{} 处）：页面可能被遮挡，采到的内容不是最终形态",
                self.consent_hits
            ));
        }
        if !self.dialogs.is_empty() {
            out.push(format!(
                "页面上有 {} 个可见对话框：{}（可能遮挡内容）",
                self.dialogs.len(),
                self.dialogs.join(" / ")
            ));
        }
        out
    }

    /// 落到 JSON（`open --json` 的 `notices`）。
    pub fn to_json(&self) -> Value {
        json!({
            "ready_state": self.ready_state,
            "dialogs": self.dialogs,
            "consent_hits": self.consent_hits,
            "messages": self.messages(),
        })
    }
}

/// 探测可见对话框 / 同意弹窗。
///
/// 判定「可见」用的是几何 + computed style（0 尺寸、display:none、visibility:hidden、
/// opacity≈0 都不算），和 snapshot 引擎里的可见性口径保持一致，避免误报。
const NOTICES_JS: &str = r#"(() => {
  const visible = (el) => {
    try {
      const r = el.getBoundingClientRect();
      if (r.width <= 0 || r.height <= 0) return false;
      const s = window.getComputedStyle(el);
      if (!s) return false;
      if (s.display === 'none' || s.visibility === 'hidden') return false;
      if (Number(s.opacity || '1') <= 0.01) return false;
      return true;
    } catch (e) { return false; }
  };
  const nameOf = (el) => {
    const raw = el.getAttribute('aria-label') || el.id || el.getAttribute('role') || el.tagName;
    return String(raw).slice(0, 40);
  };
  const dialogs = Array.from(document.querySelectorAll('[role="dialog"],[role="alertdialog"],[aria-modal="true"]'))
    .filter(visible).map(nameOf);
  const CONSENT = '#bnp_btn_accept,.bnp_btn_accept,#onetrust-banner-sdk,#onetrust-consent-sdk,'
    + '#wxfreq,#mkt_consent,[data-testid="consent-banner"],[id*="cookie" i][role="dialog"],[class*="consent" i][role="dialog"]';
  const consent = Array.from(document.querySelectorAll(CONSENT)).filter(visible).length;
  return { readyState: String(document.readyState || ''), dialogs: dialogs, consent: consent };
})()"#;

/// 探测页面当下的「可能不是最终形态」信号。
pub async fn notices(client: &CdpClient) -> Result<PageNotices> {
    let value = client.evaluate_isolated(NOTICES_JS).await?;
    Ok(PageNotices {
        ready_state: value
            .get("readyState")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        dialogs: value
            .get("dialogs")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default(),
        consent_hits: value
            .get("consent")
            .and_then(Value::as_u64)
            .and_then(|n| u32::try_from(n).ok())
            .unwrap_or_default(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn open_options_are_longer_than_snapshot_options() {
        let open = SettleOptions::open();
        let snap = SettleOptions::snapshot();
        assert!(open.quiet_ms >= snap.quiet_ms);
        assert!(open.cap_ms > snap.cap_ms);
    }

    #[test]
    fn stable_requires_quiet_and_not_capped() {
        let mut r = SettleReport {
            quiet: true,
            capped: false,
            elapsed_ms: 300,
            mutations: 12,
            ready_state: "complete".into(),
        };
        assert!(r.stable());
        r.capped = true;
        assert!(!r.stable());
        assert!(!SettleReport::unavailable().stable());
    }

    #[test]
    fn settle_js_has_no_leftover_placeholders_after_substitution() {
        let js = SETTLE_JS
            .replace("__QUIET__", "300")
            .replace("__CAP__", "5000");
        assert!(!js.contains("__QUIET__"));
        assert!(!js.contains("__CAP__"));
        assert!(js.contains("MutationObserver"));
        assert!(js.contains("quietMs = 300"));
        assert!(js.contains("capMs = 5000"));
    }

    #[test]
    fn notices_messages_are_empty_for_a_clean_page() {
        let n = PageNotices {
            ready_state: "complete".into(),
            dialogs: vec![],
            consent_hits: 0,
        };
        assert!(n.messages().is_empty());
        let dirty = PageNotices {
            ready_state: "loading".into(),
            dialogs: vec!["cookie".into()],
            consent_hits: 2,
        };
        assert_eq!(dirty.messages().len(), 3);
    }
}
