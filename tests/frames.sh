#!/usr/bin/env bash
# frames.sh — iframe 归属（多个 about:srcdoc + 跨进程 OOPIF 混合）与会话泄漏
#
#   bash tests/frames.sh
#
# 夹具：父页在 http://127.0.0.1:PORT，三个直接子 frame 依次是
#   f1 = srcdoc（src 属性为空！旧代码会退回「顺序配对」）
#   f2 = srcdoc
#   f3 = http://localhost:PORT/sub.html（跨 site → OOPIF，caps 排在最前）
# 旧代码（按 URL/顺序配对）会把 OOPIF 的子节点错挂到 f1 上 —— 本脚本断言不错挂。
#
# 覆盖：
#   A 三个 iframe 的子节点都在，且顺序是 甲/乙/丙（文档顺序）
#   B 按 ref 点击分别命中正确的 iframe
#   C 连刷 50 次快照后 browser targets 数不增长（OOPIF 会话已 detach）
set -u
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
BIN="${RETICLE_BIN:-reticle}"
PORT="${FRAMES_PORT:-8786}"
WORK="$(mktemp -d 2>/dev/null || echo /tmp/frames.$$)"
export RETICLE_HOME="$(cygpath -m "$WORK/home" 2>/dev/null || echo "$WORK/home")"
mkdir -p "$RETICLE_HOME"
SITE="$WORK/site"
mkdir -p "$SITE"
pass=0; fail=0
ok()  { pass=$((pass + 1)); echo "PASS  $1"; }
bad() { fail=$((fail + 1)); echo "FAIL  $1"; }
eq()  { if [ "$2" = "$3" ]; then ok "$1 ($2)"; else bad "$1 — want '$3' got '$2'"; fi; }
has() { if printf '%s' "$2" | grep -qF -- "$3"; then ok "$1"; else bad "$1 — missing: $3"; fi; }

cleanup() {
  "$BIN" --space frames space close frames >/dev/null 2>&1 || true
  for pid in $(netstat -ano 2>/dev/null | grep ":$PORT " | grep LISTENING | awk '{print $5}' | sort -u); do
    taskkill //PID "$pid" //F >/dev/null 2>&1 || true
  done
  rm -rf "$WORK"
}
trap cleanup EXIT

python - "$SITE" "$PORT" <<'PY'
import sys, pathlib
site, port = sys.argv[1], sys.argv[2]
btn = '<button id="{i}">{label}</button><script>document.getElementById("{i}").addEventListener("click", function(){{ document.body.dataset.hit = "{hit}"; }});</script>'
f1 = btn.format(i="b1", label="按钮甲", hit="1")
f2 = btn.format(i="b2", label="按钮乙", hit="2")
parent = f"""<!doctype html><html><head><meta charset="utf-8"><title>frames fixture</title></head><body>
<h1>frames fixture</h1>
<iframe id="f1" srcdoc='{f1}'></iframe>
<iframe id="f2" srcdoc='{f2}'></iframe>
<iframe id="f3" src="http://localhost:{port}/sub.html"></iframe>
<script>
window.hits = function () {{
  var out = [];
  for (var i = 0; i < window.frames.length; i++) {{
    try {{ out.push(window.frames[i].document.body.dataset.hit || ""); }}
    catch (e) {{ out.push("x"); }}
  }}
  return out.join(",");
}};
</script>
</body></html>
"""
sub = """<!doctype html><html><head><meta charset="utf-8"><title>sub</title></head><body>
<h2>跨 site 子页</h2>
<button id="b3">按钮丙</button>
<script>document.getElementById("b3").addEventListener("click", function () { document.body.dataset.hit = "3"; document.getElementById("b3").textContent = "按钮丙已点"; });</script>
</body></html>
"""
pathlib.Path(site, "index.html").write_text(parent, encoding="utf-8")
pathlib.Path(site, "sub.html").write_text(sub, encoding="utf-8")
PY

python -m http.server "$PORT" --bind 127.0.0.1 --directory "$SITE" >/dev/null 2>&1 &
sleep 1.2
U="http://127.0.0.1:$PORT"

snap() { "$BIN" --space frames snapshot 2>/dev/null; }
ev()   { "$BIN" --space frames evaluate "$1" 2>/dev/null | tr -d '\r'; }
refof(){ printf '%s' "$1" | grep -F -- "$2" | sed -n 's/.*ref=\([0-9][0-9]*\).*/\1/p' | head -1; }

"$BIN" --space frames --headless open "$U/index.html" >/dev/null 2>&1
S="$(snap)"

# ---- A 子节点归属：顺序必须是 甲/乙/丙 ----
has "A 快照含按钮甲" "$S" "按钮甲"
has "A 快照含按钮乙" "$S" "按钮乙"
has "A 快照含按钮丙" "$S" "按钮丙"
ORDER="$(printf '%s' "$S" | grep -o '按钮[甲乙丙]' | tr -d '\n')"
eq "A 子节点按文档顺序挂载（甲->乙->丙）" "$ORDER" "按钮甲按钮乙按钮丙"

R1="$(refof "$S" '按钮甲')"
R2="$(refof "$S" '按钮乙')"
R3="$(refof "$S" '按钮丙')"
[ -n "$R1" ] && ok "A ref 按钮甲=$R1" || bad "A 没解析到按钮甲 ref"
[ -n "$R2" ] && ok "A ref 按钮乙=$R2" || bad "A 没解析到按钮乙 ref"
[ -n "$R3" ] && ok "A ref 按钮丙=$R3" || bad "A 没解析到按钮丙 ref"

# ---- B 点击分别命中正确的 iframe ----
"$BIN" --space frames click "$R1" >/dev/null 2>&1
eq "B 点按钮甲 -> iframe1 命中" "$(ev 'window.hits()')" "1,,x"
"$BIN" --space frames snapshot >/dev/null 2>&1
"$BIN" --space frames click "$R2" >/dev/null 2>&1
eq "B 点按钮乙 -> iframe2 命中" "$(ev 'window.hits()')" "1,2,x"
"$BIN" --space frames snapshot >/dev/null 2>&1
"$BIN" --space frames click "$R3" >/dev/null 2>&1
eq "B 点按钮甲/乙 后父页读到 1,2" "$(ev 'window.hits()')" "1,2,x"
S3="$("$BIN" --space frames snapshot 2>/dev/null)"
has "B 点按钮丙 -> OOPIF 内按钮文案变化" "$S3" "按钮丙已点"

# ---- C 会话泄漏：连刷 50 次快照 ----
count_targets() {
  "$BIN" --space frames cdp-raw Target.getTargets 2>/dev/null | grep -o '"targetId"' | wc -l | tr -d ' '
}
T0="$(count_targets)"
i=0
while [ "$i" -lt 50 ]; do snap >/dev/null 2>&1; i=$((i + 1)); done
T1="$(count_targets)"
DELTA=$((T1 - T0))
if [ "$DELTA" -le 2 ]; then ok "C 50 次快照后 targets 不增长（$T0 -> $T1）"; else bad "C targets 增长 $DELTA（$T0 -> $T1）"; fi

echo "frames: $pass passed, $fail failed"
[ "$fail" = 0 ]
