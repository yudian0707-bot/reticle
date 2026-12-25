#!/usr/bin/env bash
# flow.sh — 0.7.0 `reticle flow` 轻录放验收
#
#   bash tests/flow.sh
#
# 覆盖：用 ref 录制（targets 稳定链）→ 刷新页面后带 --var 回放 3 次（动作日志一致）；
#       删关键元素后回放必停（exit 4）；危险按钮无 --approve 必拦（exit 5）；缺变量 exit 2。
set -u
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
BIN="${RETICLE_BIN:-$ROOT/target/release/reticle.exe}"
PORT="${FLOW_PORT:-8789}"
WORK="$(mktemp -d 2>/dev/null || echo /tmp/flow.$$)"
export RETICLE_HOME="$(cygpath -m "$WORK/home" 2>/dev/null || echo "$WORK/home")"
mkdir -p "$RETICLE_HOME" "$WORK/site"
pass=0; fail=0
ok()  { pass=$((pass + 1)); echo "PASS  $1"; }
bad() { fail=$((fail + 1)); echo "FAIL  $1"; }
eq()  { if [ "$2" = "$3" ]; then ok "$1 ($2)"; else bad "$1 — want '$3' got '$2'"; fi; }
has() { if printf '%s' "$2" | grep -qF -- "$3"; then ok "$1"; else bad "$1 — missing: $3"; fi; }

cleanup() {
  "$BIN" --space fl space close fl >/dev/null 2>&1 || true
  for pid in $(netstat -ano 2>/dev/null | grep ":$PORT " | grep LISTENING | awk '{print $5}' | sort -u); do
    taskkill //PID "$pid" //F >/dev/null 2>&1 || true
  done
  rm -rf "$WORK"
}
trap cleanup EXIT

cat > "$WORK/site/f.html" <<'EOF'
<!doctype html><html><head><meta charset="utf-8"><title>Flow</title></head><body>
<button id="save" data-testid="save">Save</button>
<input id="q" placeholder="query">
<button id="pay">Pay now</button>
</body></html>
EOF
python -m http.server "$PORT" --bind 127.0.0.1 --directory "$WORK/site" >/dev/null 2>&1 &
sleep 1.2
URL="http://127.0.0.1:$PORT/f.html"
FLOW="$(cygpath -m "$WORK/flow.json")"
jget() { PYTHONIOENCODING=utf-8 python -c "import json,sys;d=json.load(sys.stdin);print(eval(sys.argv[1]))" "$1"; }

# ---- 录制 ----
"$BIN" --space fl --headless --record "$FLOW" open "$URL" >/dev/null 2>&1
REF="$("$BIN" --space fl --json snapshot 2>/dev/null | PYTHONIOENCODING=utf-8 python -c "import json,sys;d=json.load(sys.stdin);print([n['ref'] for n in d['nodes'] if n.get('name')=='Save'][0])")"
"$BIN" --space fl --record "$FLOW" click "$REF" >/dev/null 2>&1
"$BIN" --space fl --record "$FLOW" type "#q" 'term-${term}' >/dev/null 2>&1
STEPS="$(PYTHONIOENCODING=utf-8 python -c "import json,sys;d=json.load(open(sys.argv[1],encoding='utf-8'));print(len(d['steps']))" "$FLOW")"
eq "录制到 3 步" "$STEPS" "3"
TARGETS="$(PYTHONIOENCODING=utf-8 python -c "import json,sys;d=json.load(open(sys.argv[1],encoding='utf-8'));print(','.join(d['steps'][1]['targets']))" "$FLOW")"
has "ref 被翻译成 data-testid 优先的稳定链" "$TARGETS" '[data-testid="save"]'
has "候选链含 #id" "$TARGETS" '#save'
has "候选链含 role+name" "$TARGETS" 'role=button[name="Save"]'
V="$(PYTHONIOENCODING=utf-8 python -c "import json,sys;d=json.load(open(sys.argv[1],encoding='utf-8'));print(','.join(d['steps'][2]['targets']))" "$FLOW")"
has "type 步也带候选链" "$V" '#q'

# ---- validate ----
OUT="$("$BIN" flow validate "$FLOW" 2>&1)"; RC=$?
eq "flow validate rc" "$RC" "0"
has "validate 报告变量" "$OUT" "term"

# ---- 刷新页面（旧 ref 失效）后回放 3 次：每次动作日志结构一致 ----
"$BIN" --space fl open "$URL" >/dev/null 2>&1
for i in 1 2 3; do
  "$BIN" --space fl --json flow run "$FLOW" --var term=abc > "$WORK/run$i.json" 2>/dev/null
  eq "第 $i 次回放 rc" "$?" "0"
done
NORM() { PYTHONIOENCODING=utf-8 python -c "import json,sys;d=json.load(open(sys.argv[1],encoding='utf-8'));print(json.dumps(d.get('actions'),ensure_ascii=False,sort_keys=True))" "$1"; }
A1="$(NORM "$WORK/run1.json")"; A2="$(NORM "$WORK/run2.json")"; A3="$(NORM "$WORK/run3.json")"
if [ -n "$A1" ] && [ "$A1" = "$A2" ] && [ "$A2" = "$A3" ]; then ok "3 次回放的动作日志结构一致"; else bad "3 次动作日志不一致: $A1 | $A2 | $A3"; fi
has "回放动作日志含 click 步" "$A1" '"step": 2'

# ---- 缺变量：启动前就退出（2）----
"$BIN" --space fl flow run "$FLOW" >/dev/null 2>"$WORK/missing.err"; RC=$?
eq "缺变量退出码" "$RC" "2"
has "缺变量提示变量名" "$(cat "$WORK/missing.err")" "term"

# ---- 删掉关键元素：回放必须停（4）----
PYTHONIOENCODING=utf-8 python - "$WORK/site/f.html" <<'PY'
import sys
p = sys.argv[1]
s = open(p, encoding="utf-8").read()
s = s.replace('<button id="save" data-testid="save">Save</button>', '')
open(p, "w", encoding="utf-8").write(s)
PY
"$BIN" --space fl flow run "$FLOW" --var term=abc >/dev/null 2>"$WORK/gone.err"; RC=$?
eq "删元素后回放退出码" "$RC" "4"
has "报第 2 步没命中" "$(cat "$WORK/gone.err")" "第 2 步"

# ---- 危险动作：无 --approve 必拦（5），有 --approve true 放行 ----
cat > "$WORK/danger.json" <<'EOF'
{"version":1,"created_ms":1,"steps":[{"op":"click","targets":["text=Pay now"]}]}
EOF
"$BIN" --space fl flow run "$(cygpath -m "$WORK/danger.json")" >/dev/null 2>&1; RC=$?
eq "危险步骤无 approve 退出码" "$RC" "5"
"$BIN" --space fl --approve true --json flow run "$(cygpath -m "$WORK/danger.json")" > "$WORK/danger-ok.json" 2>/dev/null; RC=$?
eq "危险步骤 --approve true 放行" "$RC" "0"
eq "放行后 ok" "$(cat "$WORK/danger-ok.json" | jget "d['ok']")" "True"

echo
echo "flow: $pass passed, $fail failed"
[ "$fail" = 0 ]
