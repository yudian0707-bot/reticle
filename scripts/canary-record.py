#!/usr/bin/env python3
"""canary-record.py — 把 reports/canary-latest.md 汇总成一行 UTF-8 JSONL，
并在「≥2 站点失败」或「open/snapshot p95 较历史基线退化 >35%」时写 state.json.pending_actions。"""
import json
import os
import re
import statistics
import subprocess
import sys
from datetime import datetime, timezone, timedelta

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
LATEST = os.path.join(ROOT, "reports", "canary-latest.md")
HISTORY = os.path.join(ROOT, "reports", "canary-history.jsonl")
STATE = os.path.join(os.path.expanduser("~"), ".config", "alma", "reticle-maint", "state.json")
NOW = datetime.now(timezone(timedelta(hours=8))).strftime("%Y-%m-%d %H:%M +08:00")


def version():
    try:
        out = subprocess.run(
            [os.path.join(ROOT, "target", "release", "reticle.exe"), "--version"],
            capture_output=True, text=True, encoding="utf-8", errors="replace",
        ).stdout.strip()
        m = re.search(r"(\d+\.\d+\.\d+)", out)
        return m.group(1) if m else "unknown"
    except Exception:
        return "unknown"


def fresh_enough(path, max_age_min=45):
    import time
    if not os.path.exists(path):
        raise SystemExit(f"canary-latest.md missing: {path}")
    age = (time.time() - os.path.getmtime(path)) / 60.0
    if age > max_age_min:
        raise SystemExit(f"canary-latest.md is stale ({age:.0f} min > {max_age_min}); run scripts/canary.sh first")
    return age


def parse_md(path):
    text = open(path, encoding="utf-8").read()
    ok = int(re.search(r"成功 \*\*(\d+)\*\*", text).group(1))
    fail = int(re.search(r"失败 \*\*(\d+)\*\*", text).group(1))
    p95_open = int(re.search(r"open p50/p95：\*\*(\d+) / (\d+) ms\*\*", text).group(2))
    p95_snap = int(re.search(r"snapshot p50/p95：\*\*(\d+) / (\d+) ms\*\*", text).group(2))
    failed = []
    for line in text.splitlines():
        if line.startswith("| ") and "| ok |" not in line and "| 状态 |" not in line:
            cells = [c.strip() for c in line.strip("|").split("|")]
            if cells and cells[2] not in ("ok", ""):
                failed.append(cells[0])
    return ok, fail, p95_open, p95_snap, failed


def history_rows():
    rows = []
    if os.path.exists(HISTORY):
        for line in open(HISTORY, encoding="utf-8"):
            line = line.strip()
            if line:
                try:
                    rows.append(json.loads(line))
                except Exception:
                    pass
    return rows


def p95_baseline(rows, key):
    # Baseline = rolling median of the last 8 healthy samples (passed == total, no warnings);
    # fewer than 3 samples -> no baseline -> never raise a regression warning.
    healthy = [r for r in rows if r.get("total") and r.get("passed") == r.get("total") and not r.get("warnings")]
    recent = healthy[-8:]
    vals = [r.get(key) for r in recent if isinstance(r.get(key), (int, float)) and r.get(key) > 0]
    if len(vals) < 3:
        return None
    return statistics.median(vals)


def warn_state(notes):
    os.makedirs(os.path.dirname(STATE), exist_ok=True)
    if os.path.exists(STATE):
        try:
            state = json.load(open(STATE, encoding="utf-8"))
        except Exception as exc:
            raise SystemExit(f"state.json is not valid JSON ({exc}); refusing to overwrite")
    else:
        state = {}
    pending = state.setdefault("pending_actions", [])
    stamp = datetime.now().strftime("%Y%m%d-%H%M")
    for idx, note in enumerate(notes):
        if "个站点失败" in note:
            suffix = "sites"
        elif note.startswith("open "):
            suffix = "open"
        elif note.startswith("snapshot "):
            suffix = "snap"
        else:
            suffix = "n%d" % idx
        pending.append({
            "id": "canary-" + stamp + "-" + suffix,
            "note": "⚠️ " + note,
            "added_at": NOW,
            "source": "reticle Canary 周检",
        })
    tmp = STATE + ".tmp." + str(os.getpid())
    with open(tmp, "w", encoding="utf-8", newline="\n") as fh:
        json.dump(state, fh, ensure_ascii=False, indent=2)
        fh.write("\n")
    os.replace(tmp, STATE)


def main():
    age = fresh_enough(LATEST)
    ok, fail, p95_open, p95_snap, failed = parse_md(LATEST)
    total = ok + fail
    rows = history_rows()
    base_open = p95_baseline(rows, "p95_open_ms")
    base_snap = p95_baseline(rows, "p95_snapshot_ms")
    warnings = []
    if fail >= 2:
        warnings.append(f"{fail} 个站点失败: {', '.join(failed[:6])}")
    if base_open and p95_open > base_open * 1.35:
        warnings.append(f"open p95 {p95_open} ms 较基线 {base_open:.0f} ms 退化 >35%")
    if base_snap and p95_snap > base_snap * 1.35:
        warnings.append(f"snapshot p95 {p95_snap} ms 较基线 {base_snap:.0f} ms 退化 >35%")
    rec = {
        "ts": NOW,
        "version": version(),
        "passed": ok,
        "total": total,
        "p95_open_ms": p95_open,
        "p95_snapshot_ms": p95_snap,
        "failed_sites": failed,
        "warnings": warnings,
        "report_age_min": round(age, 1),
    }
    os.makedirs(os.path.dirname(HISTORY), exist_ok=True)
    with open(HISTORY, "a", encoding="utf-8", newline="\n") as fh:
        fh.write(json.dumps(rec, ensure_ascii=False) + "\n")
    if warnings:
        warn_state(warnings)
    print(json.dumps(rec, ensure_ascii=False, indent=2))
    return 0


if __name__ == "__main__":
    sys.exit(main())
