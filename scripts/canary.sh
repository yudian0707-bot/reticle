#!/usr/bin/env bash
# canary.sh — 真实网页 Canary 巡检（独立运行，不进 gate.sh）
#
# 选一组免登录公开站点，跑 open → snapshot（+ --raw-clickable 对比折叠减重）→ scroll → --observe，
# 输出 reports/canary-latest.md。任何单站失败只记录，不中断巡检。
#
#   bash scripts/canary.sh                # 全部站点
#   CANARY_ONLY=mdn,hn bash scripts/canary.sh
set -u
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
BIN="${RETICLE_BIN:-$ROOT/target/release/reticle.exe}"
WORK="$(mktemp -d 2>/dev/null || echo /tmp/canary.$$)"
export RETICLE_HOME="$(cygpath -m "$WORK/home" 2>/dev/null || echo "$WORK/home")"
OUT="$ROOT/reports/canary-latest.md"
mkdir -p "$RETICLE_HOME" "$ROOT/reports"
PER_SITE_TIMEOUT="${CANARY_TIMEOUT:-45}"
SPACE="canary"

cleanup() {
  "$BIN" --space "$SPACE" space close "$SPACE" >/dev/null 2>&1 || true
  rm -rf "$WORK"
}
trap cleanup EXIT

# name|url|kind
SITES=(
  "example|https://example.com/|baseline"
  "rust|https://www.rust-lang.org/|docs"
  "docsrs|https://docs.rs/|docs"
  "mdn|https://developer.mozilla.org/en-US/|docs"
  "hn|https://news.ycombinator.com/|news"
  "wikipedia|https://www.wikipedia.org/|portal"
  "github|https://github.com/|spa"
  "bing|https://www.bing.com/|search"
  "duckduckgo|https://duckduckgo.com/|search"
  "httpbin-form|https://httpbin.org/forms/post|form"
  "react|https://react.dev/|spa-docs"
  "vue|https://vuejs.org/|spa-docs"
  "baidu|https://www.baidu.com/|search"
  "sannysoft|https://bot.sannysoft.com/|anti-bot"
  "cloudflare|https://www.cloudflare.com/|marketing"
)

ROWS="$WORK/rows.jsonl"
: > "$ROWS"
now_ms() { python -c "import time;print(int(time.time()*1000))"; }

for entry in "${SITES[@]}"; do
  name="${entry%%|*}"
  rest="${entry#*|}"
  url="${rest%%|*}"
  kind="${rest#*|}"
  if [ -n "${CANARY_ONLY:-}" ]; then
    case ",$CANARY_ONLY," in *",$name,"*) ;; *) continue ;; esac
  fi
  echo "-- $name ($kind) $url"
  row="$(PYTHONIOENCODING=utf-8 python - "$name" "$url" "$kind" <<'PY'
import json, sys
print(json.dumps({"name": sys.argv[1], "url": sys.argv[2], "kind": sys.argv[3], "status": "fail"}))
PY
)"
  t0=$(now_ms)
  if ! timeout "$PER_SITE_TIMEOUT" "$BIN" --space "$SPACE" --headless --json open "$url" > "$WORK/open.json" 2>"$WORK/open.err"; then
    took=$(( $(now_ms) - t0 ))
    row="$(PYTHONIOENCODING=utf-8 python - "$name" "$url" "$kind" "$took" "$WORK/open.err" <<'PY'
import json, sys
err = open(sys.argv[5], encoding="utf-8", errors="replace").read().strip().splitlines()
print(json.dumps({"name": sys.argv[1], "url": sys.argv[2], "kind": sys.argv[3],
                  "status": "open-fail", "open_ms": int(sys.argv[4]),
                  "error": (err[-1] if err else "")[:160]}))
PY
)"
    echo "$row" >> "$ROWS"
    continue
  fi
  open_ms=$(( $(now_ms) - t0 ))

  t0=$(now_ms)
  timeout "$PER_SITE_TIMEOUT" "$BIN" --space "$SPACE" --json snapshot > "$WORK/snap.json" 2>/dev/null || echo '{}' > "$WORK/snap.json"
  snap_ms=$(( $(now_ms) - t0 ))
  timeout "$PER_SITE_TIMEOUT" "$BIN" --space "$SPACE" --json snapshot --raw-clickable > "$WORK/raw.json" 2>/dev/null || echo '{}' > "$WORK/raw.json"

  t0=$(now_ms)
  timeout "$PER_SITE_TIMEOUT" "$BIN" --space "$SPACE" scroll down >/dev/null 2>&1
  scroll_ms=$(( $(now_ms) - t0 ))
  timeout "$PER_SITE_TIMEOUT" "$BIN" --space "$SPACE" --observe --json evaluate '1+1' > "$WORK/obs.json" 2>/dev/null || echo '{}' > "$WORK/obs.json"

  row="$(PYTHONIOENCODING=utf-8 python - "$name" "$url" "$kind" "$open_ms" "$snap_ms" "$scroll_ms" "$WORK" <<'PY'
import json, os, sys
name, url, kind = sys.argv[1], sys.argv[2], sys.argv[3]
open_ms, snap_ms, scroll_ms = int(sys.argv[4]), int(sys.argv[5]), int(sys.argv[6])
work = sys.argv[7]
def load(fn):
    try:
        return json.load(open(os.path.join(work, fn), encoding="utf-8"))
    except Exception:
        return {}
snap, raw = load("snap.json"), load("raw.json")
root = load("obs.json")
obs = root.get("observe") if isinstance(root.get("observe"), dict) else {}
net_failed = len(((obs.get("net") or {}).get("failed")) or [])
console_list = obs.get("console") or []
console_errors = sum(1 for c in console_list if isinstance(c, dict) and str(c.get("level", "")).lower() == "error")
page_errors = len(obs.get("page_errors") or [])
chars = len(snap.get("text") or "")
raw_chars = len(raw.get("text") or "")
reduction = round(max(0.0, 100.0 * (raw_chars - chars) / raw_chars), 1) if raw_chars else 0.0
print(json.dumps({
    "name": name, "url": url, "kind": kind, "status": "ok",
    "open_ms": open_ms, "snap_ms": snap_ms, "scroll_ms": scroll_ms,
    "nodes": snap.get("count", 0), "chars": chars,
    "reduction": reduction,
    "net_failed": net_failed,
    "console_errors": console_errors,
    "page_errors": page_errors,
    "title": (snap.get("url") and "") or "",
}))
PY
)"
  echo "$row" >> "$ROWS"
done

PYTHONIOENCODING=utf-8 python - "$ROWS" "$OUT" "${#SITES[@]}" <<'PY'
import json, sys, statistics
from datetime import datetime
rows_path, out_path, total = sys.argv[1], sys.argv[2], int(sys.argv[3])
rows = [json.loads(line) for line in open(rows_path, encoding="utf-8") if line.strip()]
ok = [r for r in rows if r.get("status") == "ok"]
fails = [r for r in rows if r.get("status") != "ok"]

def pct(vals, p):
    if not vals:
        return 0
    vals = sorted(vals)
    k = max(0, min(len(vals) - 1, int(round((p / 100.0) * (len(vals) - 1)))))
    return vals[k]

def stat(key):
    vals = [r[key] for r in ok if isinstance(r.get(key), (int, float))]
    return (pct(vals, 50), pct(vals, 95)) if vals else (0, 0)

lines = []
lines.append("# reticle Canary 巡检（真实网页）\n")
lines.append(f"- 时间：{datetime.now().strftime('%Y-%m-%d %H:%M')}（Asia/Shanghai）")
lines.append(f"- 站点：{len(rows)} / 计划 {total}；成功 **{len(ok)}** · 失败 **{len(fails)}**")
lines.append(f"- open p50/p95：**{stat('open_ms')[0]} / {stat('open_ms')[1]} ms**")
lines.append(f"- snapshot p50/p95：**{stat('snap_ms')[0]} / {stat('snap_ms')[1]} ms**")
lines.append(f"- scroll p50/p95：**{stat('scroll_ms')[0]} / {stat('scroll_ms')[1]} ms**")
red = [r.get("reduction", 0) for r in ok if r.get("reduction")]
if red:
    lines.append(f"- 折叠减重率：均值 **{statistics.mean(red):.1f}%**（p50 {pct(red,50):.1f}%）")
lines.append("")
lines.append("| 站点 | 类型 | 状态 | open | snap | scroll | 节点 | 字符 | 折叠% | net/console/page |")
lines.append("|---|---|---|---|---|---|---|---|---|---|")
for r in rows:
    if r.get("status") != "ok":
        lines.append(f"| {r['name']} | {r.get('kind','')} | {r.get('status')} | - | - | - | - | - | - | {r.get('error','')[:60]} |")
        continue
    lines.append(
        "| {name} | {kind} | ok | {open_ms} | {snap_ms} | {scroll_ms} | {nodes} | {chars} | {reduction} | {net_failed}/{console_errors}/{page_errors} |".format(**r)
    )
lines.append("")
lines.append("> 说明：单站失败只记录不中断；`open-fail` 多为网络不可达/超时（本机网络环境事实）。")
lines.append("> 折叠率为 0 表示该页没有可折叠的无名 clickable；负值已归零（两次快照之间页面可能变化）。")
open(out_path, "w", encoding="utf-8").write("\n".join(lines) + "\n")
print("\n".join(lines[:8]))
print(f"written: {out_path}")
PY
