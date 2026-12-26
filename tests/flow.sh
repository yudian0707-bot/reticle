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
  [ -n "${BOOM_PID:-}" ] && taskkill //PID "$BOOM_PID" //F >/dev/null 2>&1 || true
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


# ---- --strict-observe：步骤触发 HTTP 500 即失败停机 ----
BOOM_PORT=$((PORT + 1))
cat > "$WORK/boom_server.py" <<'EOF'
from http.server import BaseHTTPRequestHandler, HTTPServer
PAGE = (
    "<!doctype html><html><head><meta charset='utf-8'><title>boom</title></head><body>"
    "<button id='go' onclick=\"var x=new XMLHttpRequest();x.open('GET','/boom',false);try{x.send()}catch(e){}\">Fire</button>"
    "</body></html>"
)
class H(BaseHTTPRequestHandler):
    def do_GET(self):
        if self.path == '/page':
            body = PAGE.encode('utf-8')
            self.send_response(200)
            self.send_header('content-type', 'text/html; charset=utf-8')
            self.end_headers()
            self.wfile.write(body)
        else:
            self.send_response(500)
            self.send_header('content-type', 'text/plain')
            self.end_headers()
            self.wfile.write(b'boom')
    def log_message(self, *a):
        pass
HTTPServer(('127.0.0.1', int(__import__('sys').argv[1])), H).serve_forever()
EOF
python "$WORK/boom_server.py" "$BOOM_PORT" >/dev/null 2>&1 &
BOOM_PID=$!
sleep 0.8
cat > "$WORK/boom.json" <<EOF
{"version":1,"created_ms":1,"steps":[{"op":"open","url":"http://127.0.0.1:$BOOM_PORT/page"},{"op":"click","targets":["#go"]}]}
EOF
BOOM_JSON="$(cygpath -m "$WORK/boom.json")"

"$BIN" --space fl flow run "$BOOM_JSON" >/dev/null 2>&1; RC=$?
eq "无 --strict-observe 时 500 不影响回放（对照）" "$RC" "0"
"$BIN" --space fl --json flow run "$BOOM_JSON" --strict-observe > "$WORK/boom-out.json" 2>"$WORK/boom-err.txt"; RC=$?
eq "--strict-observe 遇 500 退出码" "$RC" "1"
if grep -q '"ok":false' "$WORK/boom-out.json" 2>/dev/null; then ok "--strict-observe 输出 ok:false"; else bad "--strict-observe 输出不是 ok:false"; fi
if grep -q '500' "$WORK/boom-out.json" 2>/dev/null; then ok "--strict-observe 报错里带 500"; else bad "--strict-observe 报错里没有 500"; fi
kill "$BOOM_PID" >/dev/null 2>&1 || true
echo
[ "$fail" = 0 ]

# ---- flow 2.0：录制 hover / dblclick / upload / tab ----
cat > "$WORK/site/g.html" <<'EOF2'
<!doctype html><html><head><meta charset="utf-8"><title>G</title></head><body>
<button id="save" data-testid="save">Save</button>
<input id="q" placeholder="query">
<input id="file" type="file">
<button id="中文">中</button>
</body></html>
EOF2
URL2="http://127.0.0.1:$PORT/g.html"
F2="$(cygpath -m "$WORK/flow2.json")"
printf 'upload-payload' > "$WORK/upload.txt"
"$BIN" --space fl --record "$F2" open "$URL2" >/dev/null 2>&1
"$BIN" --space fl --record "$F2" hover "#save" >/dev/null 2>&1
"$BIN" --space fl --record "$F2" dblclick "#save" >/dev/null 2>&1
"$BIN" --space fl --record "$F2" upload "#file" "$(cygpath -m "$WORK/upload.txt")" >/dev/null 2>&1
"$BIN" --space fl --record "$F2" tab list >/dev/null 2>&1
OPS="$(PYTHONIOENCODING=utf-8 python -c "import json,sys;d=json.load(open(sys.argv[1],encoding='utf-8'));print(','.join(s['op'] for s in d['steps']))" "$F2")"
eq "flow 2.0 录制 op 序列" "$OPS" "open,hover,dblclick,upload,tab"

# ---- flow 2.0：断言三件套（通过 + 失败分支）----
AFLOW="$(cygpath -m "$WORK/assert.json")"
cat > "$WORK/assert.json" <<EOF2
{"version":1,"created_ms":1,"steps":[
 {"op":"open","url":"$URL2"},
 {"op":"assert-text","target":"#save","text":"Save"},
 {"op":"assert-url","contains":"g.html"},
 {"op":"assert-selector","target":"#save","state":"visible"},
 {"op":"assert-selector","target":"#nope","state":"exists","negate":true},
 {"op":"evaluate","expression":"1+1"}
]}
EOF2
"$BIN" --space fl --json flow run "$AFLOW" > "$WORK/assert-out.json" 2> "$WORK/assert-err.txt"; RC=$?
eq "断言三件套全通过 rc" "$RC" "0"
has "断言回放动作数含 evaluate" "$(cat "$WORK/assert-out.json")" '"op":"evaluate"'
cat > "$WORK/assert-bad.json" <<EOF2
{"version":1,"created_ms":1,"steps":[
 {"op":"open","url":"$URL2"},
 {"op":"assert-text","target":"#save","text":"绝不该出现的文本"}
]}
EOF2
"$BIN" --space fl flow run "$(cygpath -m "$WORK/assert-bad.json")" >/dev/null 2> "$WORK/assert-bad.err"; RC=$?
eq "assert-text 失败退出码" "$RC" "1"
has "assert-text 失败原因" "$(cat "$WORK/assert-bad.err")" "assert-text"

# ---- flow inspect：总览 + 变量清单（human / --json）----
INSP="$(RETICLE_FORCE_COLOR=0 "$BIN" flow inspect "$F2" 2>&1)"
has "flow inspect 标题" "$INSP" "FLOW INSPECT"
has "flow inspect 列 op" "$INSP" "hover"
IJ="$("$BIN" --json flow inspect "$F2" 2>&1)"
eq "flow inspect --json 步数" "$(printf '%s' "$IJ" | jget "len(d['items'])")" "5"

# ---- --from-step：1-indexed 断点续跑 ----
"$BIN" --space fl --json flow run "$F2" --from-step 3 > "$WORK/from3.json" 2>/dev/null; RC=$?
eq "from-step 3 rc" "$RC" "0"
eq "from-step 3 只跑 3 步" "$(cat "$WORK/from3.json" | jget "len(d['actions'])")" "3"
"$BIN" --space fl flow run "$F2" --from-step 99 >/dev/null 2> "$WORK/from99.err"; RC=$?
eq "from-step 越界退出码" "$RC" "2"
has "from-step 越界提示" "$(cat "$WORK/from99.err")" "from-step"

# ---- --report：单文件 HTML 回放报告（通过 / 失败带截图）----
REP="$(cygpath -m "$WORK/report.html")"
"$BIN" --space fl flow run "$AFLOW" --report "$REP" >/dev/null 2>&1; RC=$?
eq "生成通过报告 rc" "$RC" "0"
if [ -f "$WORK/report.html" ]; then ok "通过报告文件存在"; else bad "通过报告文件缺失"; fi
RH="$(cat "$WORK/report.html" 2>/dev/null)"
has "报告含仪器总览" "$RH" "FLOW REPORT"
has "报告含步骤表头" "$RH" "TARGET"
has "报告状态 PASSED" "$RH" "PASSED"
BADREP="$(cygpath -m "$WORK/report-bad.html")"
"$BIN" --space fl flow run "$(cygpath -m "$WORK/assert-bad.json")" --report "$BADREP" >/dev/null 2>&1; RC=$?
eq "生成失败报告 rc" "$RC" "1"
BH="$(cat "$WORK/report-bad.html" 2>/dev/null)"
has "失败报告状态 FAILED" "$BH" "FAILED"
has "失败报告内嵌截图" "$BH" "data:image/png;base64,"

# ---- Windows 中文 UTF-8：--target-file / @file 免疫 ----
printf '#q' > "$WORK/sel.txt"
printf '中文输入' > "$WORK/body.txt"
"$BIN" --space fl open "$URL2" >/dev/null 2>&1
"$BIN" --space fl --target-file "$(cygpath -m "$WORK/sel.txt")" type ignored "@$(cygpath -m "$WORK/body.txt")" >/dev/null 2>&1; RC=$?
eq "--target-file + @file 输入 rc" "$RC" "0"
VAL="$("$BIN" --space fl --json evaluate "document.querySelector('#q').value" 2>/dev/null)"
has "中文文本按 UTF-8 写入" "$VAL" "中文输入"
"$BIN" --space fl type "#q" "@@literal" >/dev/null 2>&1
VAL2="$("$BIN" --space fl --json evaluate "document.querySelector('#q').value" 2>/dev/null)"
has "@@ 转义成字面量 @" "$VAL2" "@literal"
printf '#中文' > "$WORK/sel2.txt"
"$BIN" --space fl --target-file "$(cygpath -m "$WORK/sel2.txt")" click ignored >/dev/null 2>&1; RC=$?
eq "中文定位符点击 rc" "$RC" "0"

echo "flow: $pass passed, $fail failed"
