//! 动作后增量快照 `--delta`（0.9.0）：动作前后各抓一份紧凑文本基线，返回有界差异。

use crate::cdp::CdpClient;
use crate::error::Result;
use serde_json::{json, Value};
use std::collections::HashMap;

/// added / removed 各自最多返回多少行。
pub(crate) const DELTA_MAX_LINES: usize = 30;

const LINES_JS: &str = r#"(() => {
  const out = [];
  const root = document.body || document.documentElement;
  if (!root) return out;
  const w = document.createTreeWalker(root, NodeFilter.SHOW_TEXT);
  let n;
  while ((n = w.nextNode())) {
    const el = n.parentElement;
    if (!el) continue;
    const tag = el.tagName;
    if (tag === 'SCRIPT' || tag === 'STYLE' || tag === 'NOSCRIPT' || tag === 'TEMPLATE') continue;
    const s = String(n.nodeValue || '').replace(/\s+/g, ' ').trim();
    if (!s) continue;
    out.push(s.slice(0, 120));
    if (out.length >= 600) break;
  }
  return out;
})()"#;

/// 这条 op 是否要求动作后返回 `delta`。
pub(crate) fn wants_delta(op: &super::Op) -> bool {
    match op {
        super::Op::Click { delta, .. }
        | super::Op::DblClick { delta, .. }
        | super::Op::Type { delta, .. }
        | super::Op::Press { delta, .. }
        | super::Op::Select { delta, .. } => *delta,
        _ => false,
    }
}

/// 抓一份基线：当前 URL + 紧凑文本行。
pub(crate) async fn capture(client: &CdpClient) -> Result<(String, Vec<String>)> {
    let url = client.current_url().await.unwrap_or_default();
    let value = client.evaluate(LINES_JS).await?;
    let lines = value
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    Ok((url, lines))
}

/// 多集差：prev 里被消耗掉的进 removed，cur 里多出来的进 added（保持出现顺序）。
fn diff_lines(prev: &[String], cur: &[String], max: usize) -> (Vec<String>, Vec<String>, bool) {
    let mut counts: HashMap<&str, i32> = HashMap::new();
    for l in prev {
        *counts.entry(l.as_str()).or_insert(0) += 1;
    }
    let mut added = Vec::new();
    for l in cur {
        match counts.get_mut(l.as_str()) {
            Some(n) if *n > 0 => *n -= 1,
            _ => added.push(l.clone()),
        }
    }
    let mut cur_counts: HashMap<&str, i32> = HashMap::new();
    for l in cur {
        *cur_counts.entry(l.as_str()).or_insert(0) += 1;
    }
    let mut removed = Vec::new();
    for l in prev {
        match cur_counts.get_mut(l.as_str()) {
            Some(n) if *n > 0 => *n -= 1,
            _ => removed.push(l.clone()),
        }
    }
    let mut truncated = false;
    if added.len() > max {
        added.truncate(max);
        truncated = true;
    }
    if removed.len() > max {
        removed.truncate(max);
        truncated = true;
    }
    (added, removed, truncated)
}

/// 动作后 settle 一小会儿再采一份，算 `delta` 对象。
pub(crate) async fn finish(client: &CdpClient, prev_url: &str, prev: &[String]) -> Result<Value> {
    tokio::time::sleep(std::time::Duration::from_millis(120)).await;
    let (url, cur) = capture(client).await?;
    let (added, removed, truncated) = diff_lines(prev, &cur, DELTA_MAX_LINES);
    Ok(json!({
        "url_changed": prev_url != url,
        "prev_url": prev_url,
        "url": url,
        "added": added,
        "removed": removed,
        "truncated": truncated
    }))
}

#[cfg(test)]
mod tests {
    use super::diff_lines;

    fn v(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn added_and_removed_are_multiset_diffs() {
        let (a, r, t) = diff_lines(&v(&["a", "b", "c"]), &v(&["a", "c", "d"]), 30);
        assert_eq!(a, v(&["d"]));
        assert_eq!(r, v(&["b"]));
        assert!(!t);
    }

    #[test]
    fn truncates_to_max_lines() {
        let prev: Vec<String> = (0..50).map(|i| format!("old{i}")).collect();
        let cur: Vec<String> = (0..50).map(|i| format!("new{i}")).collect();
        let (a, r, t) = diff_lines(&prev, &cur, 30);
        assert_eq!(a.len(), 30);
        assert_eq!(r.len(), 30);
        assert!(t);
    }
}
