#!/usr/bin/env bash
# stress.sh — edge-case & stress suite for reticle (Git Bash on Windows)
#
#   bash tests/stress.sh
#
# Env: RETICLE_BIN (default: reticle on PATH)
# Runs headless kernels against local fixtures (no network needed) and a
# 3000-row generated page; checks exit codes, outputs, concurrency, serve path.

set -u

AB="${RETICLE_BIN:-reticle}"
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
WORK="$(mktemp -d 2>/dev/null || echo /tmp/ab-stress.$$)"
mkdir -p "$WORK"
cleanup() {
  "$AB" --space "${SP:-stress}" space close "${SP:-stress}" >/dev/null 2>&1 || true
  rm -rf "$WORK" 2>/dev/null || true
}
trap cleanup EXIT
cp "$ROOT/tests/fixtures/"*.html "$WORK/" 2>/dev/null

# --- extra fixtures ---------------------------------------------------------
cat > "$WORK/sel.html" <<'EOF'
<!doctype html><html><head><meta charset="utf-8"><title>sel</title></head><body>
<h1>select / upload / dialog</h1>
<select id="s"><option value="a">Alpha</option><option value="b">贝塔</option></select>
<input id="f" type="file">
<button id="b1" type="button" onclick="document.title='B1'">点我</button>
<p id="p1">hello world</p>
<button id="dlg" type="button" onclick="window.__dlg=confirm('sure?')">dlg</button>
<button id="obs" type="button" onclick="console.error('obs-console'); throw new Error('obs-boom')">obs</button>
<div id="out"></div>
<script>document.getElementById('s').addEventListener('change',function(){document.getElementById('out').textContent='v='+document.getElementById('s').value;});</script>
</body></html>
EOF

{
  printf '<!doctype html><meta charset="utf-8"><title>heavy</title><body><h1>heavy page</h1>'
  i=0
  while [ $i -lt 3000 ]; do
    printf '<div class="row" id="r%s"><span>item %s</span><a href="#x%s">link %s</a></div>' "$i" "$i" "$i" "$i"
    i=$((i + 1))
  done
  printf '</body>'
} > "$WORK/heavy.html"

# file:// URLs
WURL="$(cygpath -m "$WORK" 2>/dev/null || echo "$WORK")"
F="$WURL/form.html"
SEL="$WURL/sel.html"
HEAVY="$WURL/heavy.html"
SPA="$WURL/spa.html"
UPFILE="$WORK/form.html"
UPFILE_URL="$WURL/form.html"

SP="stress-$$-a"      # main space
SP2="stress-$$-b"
SP3="stress-$$-c"

pass=0; fail=0; warn=0
LAST=""; RC=0
ok()   { pass=$((pass + 1)); echo "PASS  $1"; }
bad()  { fail=$((fail + 1)); echo "FAIL  $1"; }
warned() { warn=$((warn + 1)); echo "WARN  $1"; }

# run <label> <expected_rc> <cmd...>
run() {
  local label="$1" want="$2"; shift 2
  LAST="$("$@" 2>&1)"; RC=$?
  if [ "$RC" = "$want" ]; then ok "$label (rc=$RC)"; else
    bad "$label — want rc=$want got rc=$RC"
    echo "        $(printf '%s' "$LAST" | head -c 300 | tr '\n' ' ')"
  fi
}

# has <label> <substring>
has() {
  if printf '%s' "$LAST" | grep -qF -- "$2"; then ok "$1"; else bad "$1 (missing: $2)"; fi
}

echo "== fixtures in $WORK =="
echo

# ---------------------------------------------------------------- 1. basics
echo "-- 1. basic flow (form fixture) --"
run "open form"            0 "$AB" --space "$SP" --headless open "$F"
run "title"                0 "$AB" --space "$SP" title
has "title text"           "表单夹具"
run "snapshot text"        0 "$AB" --space "$SP" snapshot
has "snapshot has ref"     "ref="
run "type #name"           0 "$AB" --space "$SP" type "#name" "张三"
run "evaluate value"       0 "$AB" --space "$SP" evaluate "document.querySelector('#name').value"
has "typed value"          "张三"
run "type #email"          0 "$AB" --space "$SP" type "#email" "a@b.c"
run "click #go"            0 "$AB" --space "$SP" click "#go"
run "evaluate #out"        0 "$AB" --space "$SP" evaluate "document.querySelector('#out').textContent"
has "#out text"            "submitted:张三:a@b.c"
run "snapshot --diff"      0 "$AB" --space "$SP" snapshot --diff
run "snapshot --diff again" 0 "$AB" --space "$SP" snapshot --diff
has "diff unchanged"       "unchanged"
run "snapshot --scope viewport" 0 "$AB" --space "$SP" snapshot --scope viewport
run "snapshot --format json"    0 "$AB" --space "$SP" snapshot --format json
run "tabs"                 0 "$AB" --space "$SP" tabs
echo

# ------------------------------------------------------------- 2. selectors
echo "-- 2. locators / actions --"
run "click text="          0 "$AB" --space "$SP" click "text=提交"
run "click xpath="         0 "$AB" --space "$SP" click "xpath=//button[@id='go']"
run "hover text="          0 "$AB" --space "$SP" hover "text=提交"
run "dblclick #go"         0 "$AB" --space "$SP" dblclick "#go"
run "scroll down"          0 "$AB" --space "$SP" scroll down
run "scroll top"           0 "$AB" --space "$SP" scroll top
echo

# ------------------------------------------------------ 3. select/upload/dlg
echo "-- 3. select / upload / dialog --"
run "open sel"             0 "$AB" --space "$SP" open "$SEL"
run "select by value"      0 "$AB" --space "$SP" select "#s" "b"
run "eval select out"      0 "$AB" --space "$SP" evaluate "document.querySelector('#out').textContent"
has "select by value out"  "v=b"
run "select by text"       0 "$AB" --space "$SP" select "#s" "贝塔"
run "select missing opt"   4 "$AB" --space "$SP" select "#s" "no-such-option"
run "select non-select"    2 "$AB" --space "$SP" select "#p1" "x"
run "upload ok"            0 "$AB" --space "$SP" upload "#f" "$UPFILE"
run "eval file name"       0 "$AB" --space "$SP" evaluate "document.querySelector('#f').files[0].name"
has "uploaded file name"   "form.html"
run "upload missing file"  2 "$AB" --space "$SP" upload "#f" "$WORK/no-such-file.txt"
run "upload non-file-input" 2 "$AB" --space "$SP" upload "#p1" "$UPFILE"
LAST="$("$AB" --space "$SP" dialog accept 2>&1)"; RC=$?
if [ "$RC" = 0 ]; then ok "dialog accept (unexpected success)"; else warned "dialog accept w/o open dialog -> rc=$RC (expected error)"; fi
echo

# ---------------------------------------------------------------- 3b. observe
echo "-- 3b. observe (--observe) --"
run "observe click" 0 "$AB" --space "$SP" --json --observe click "#obs"
has "observe has console" '"level":"error","text":"obs-console"'
has "observe has page error" '"page_errors":["Error: obs-boom'
has "observe has net block" '"net":{"count":0,"failed":[]}'
run "no observe by default" 0 "$AB" --space "$SP" --json click "#obs"
if printf '%s' "$LAST" | grep -qF '"observe"'; then bad "observe absent without flag"; else ok "observe absent without flag"; fi
run "observe human line" 0 "$AB" --space "$SP" --observe click "#obs"
has "observe human text" "观测:"
echo

# ------------------------------------------------------------- 4. wait-for
echo "-- 4. wait-for --"
run "wait-for selector"    0 "$AB" --space "$SP" wait-for --selector "#p1" --timeout-ms 3000
run "wait-for text"        0 "$AB" --space "$SP" wait-for --text "hello world" --timeout-ms 3000
run "wait-for fn true"     0 "$AB" --space "$SP" wait-for --fn "document.querySelector('#p1')!==null" --timeout-ms 3000
run "wait-for fn false (timeout)" 4 "$AB" --space "$SP" wait-for --fn "false" --timeout-ms 400
run "wait-for url"         0 "$AB" --space "$SP" wait-for --url "sel.html" --timeout-ms 3000
run "wait-for selector timeout" 4 "$AB" --space "$SP" wait-for --selector "#nope-xyz" --timeout-ms 400
run "wait-for no flag"     2 "$AB" --space "$SP" wait-for
run "wait-for two flags"   2 "$AB" --space "$SP" wait-for --selector "#p1" --text x
echo

# --------------------------------------------------------- 5. error paths
echo "-- 5. error paths --"
run "click unknown ref"    4 "$AB" --space "$SP" click 999999
run "click missing sel"    4 "$AB" --space "$SP" click "#nope-xyz"
run "evaluate throw"       1 "$AB" --space "$SP" evaluate "throw new Error('x')"
run "evaluate syntax"      1 "$AB" --space "$SP" evaluate "1 +"
run "snapshot bad format"  2 "$AB" --space "$SP" snapshot --format xml
run "press bogus key"      2 "$AB" --space "$SP" press "NotAKey"
run "scroll bogus dir"     2 "$AB" --space "$SP" scroll sideways
run "unknown subcommand"   2 "$AB" --space "$SP" bogus-cmd
run "allowlist block"      5 "$AB" --space "$SP" --allow-domain example.com open "$F"
run "bad space name"       2 "$AB" --space "bad name" --headless open "$F"
run "script bad json"      2 "$AB" --space "$SP" script --file "$WORK/nope.json"
printf 'not json' > "$WORK/bad.json"
run "script invalid json"  2 "$AB" --space "$SP" script --file "$WORK/bad.json"
printf '[{"op":"bogus-op"}]' > "$WORK/unknown-op.json"
run "script unknown op"    2 "$AB" --space "$SP" script --file "$WORK/unknown-op.json"
printf '[{"op":"open","url":"%s"},{"op":"click","target":"#nope-xyz"},{"op":"title"}]' "$F" > "$WORK/fail-step.json"
run "script stops at failure" 4 "$AB" --space "$SP" script --file "$WORK/fail-step.json"
has "script failure says step" "第 2 步"
printf '[{"op":"open","url":"%s"},{"op":"title"}]' "$F" > "$WORK/ok.json"
run "script ok"            0 "$AB" --space "$SP" --json script --file "$WORK/ok.json"
has "script json array"    '"ok":true'
echo

# --------------------------------------------------------- 6. concurrency
echo "-- 6. concurrency --"
SPC="stress-$$-conc"
for i in 1 2 3; do
  ( "$AB" --space "$SPC" --headless open about:blank > "$WORK/c$i.out" 2>&1; echo $? > "$WORK/c$i.rc" ) &
done
wait
for i in 1 2 3; do
  if [ "$(cat "$WORK/c$i.rc" 2>/dev/null)" = "0" ]; then ok "parallel open same space #$i"; else bad "parallel open same space #$i rc=$(cat "$WORK/c$i.rc" 2>/dev/null)"; head -2 "$WORK/c$i.out"; fi
done

for i in 1 2 3 4; do
  ( "$AB" --space "stress-$$-p$i" --headless open "$F" > "$WORK/p$i.out" 2>&1 && "$AB" --space "stress-$$-p$i" snapshot > "$WORK/p$i.snap" 2>&1; echo $? > "$WORK/p$i.rc" ) &
done
wait
for i in 1 2 3 4; do
  if [ "$(cat "$WORK/p$i.rc" 2>/dev/null)" = "0" ]; then ok "parallel space #$i open+snapshot"; else bad "parallel space #$i rc=$(cat "$WORK/p$i.rc" 2>/dev/null)"; head -2 "$WORK/p$i.out"; fi
done
for i in 1 2 3 4; do "$AB" --space "stress-$$-p$i" space close "stress-$$-p$i" > /dev/null 2>&1; done
"$AB" --space "$SPC" space close "$SPC" > /dev/null 2>&1
echo

# ---------------------------------------------------------- 7. heavy page
echo "-- 7. heavy page (3000 rows) --"
run "open heavy"           0 "$AB" --space "$SP2" --headless open "$HEAVY"
t0=$(date +%s%N)
LAST="$("$AB" --space "$SP2" snapshot 2>&1)"; RC=$?
t1=$(date +%s%N)
if [ "$RC" = 0 ]; then ok "heavy snapshot rc=0 ($(( (t1 - t0) / 1000000 )) ms, $(printf '%s' "$LAST" | wc -c) bytes)"; else bad "heavy snapshot rc=$RC"; fi
run "heavy evaluate"       0 "$AB" --space "$SP2" evaluate "document.querySelectorAll('.row').length"
has "heavy 3000 rows"      "3000"
"$AB" --space "$SP2" space close "$SP2" > /dev/null 2>&1
echo

# ------------------------------------------------------------- 8. long loop
echo "-- 8. loop x40 on one space --"
bad_loop=0
for i in $(seq 1 40); do
  "$AB" --space "$SP" title > /dev/null 2>&1 || bad_loop=$((bad_loop + 1))
done
if [ "$bad_loop" = 0 ]; then ok "40 sequential commands all rc=0"; else bad "40 sequential commands: $bad_loop failures"; fi
echo

# ---------------------------------------------------------------- 9. serve
echo "-- 9. serve fast path --"
SERVE_PORT=8797
"$AB" serve --port "$SERVE_PORT" --headless > "$WORK/serve.log" 2>&1 &
SERVE_PID=$!
sleep 2
run "serve: open via serve"  0 "$AB" --space "$SP3" open "$F"
run "serve: title"           0 "$AB" --space "$SP3" title
has "serve: title text"      "表单夹具"
# kill the kernel behind the serve; next command must recover
KPID=$(grep -o '"pid"[^0-9]*[0-9]*' "$LOCALAPPDATA/reticle/spaces/$SP3.json" 2>/dev/null | head -1 | grep -o '[0-9]*')
if [ -n "${KPID:-}" ]; then
  taskkill //PID "$KPID" //T //F > /dev/null 2>&1
  sleep 1
  run "serve: recovers after kernel kill" 0 "$AB" --space "$SP3" title
else
  warned "serve: could not read kernel pid from space json"
fi
"$AB" --space "$SP3" space close "$SP3" > /dev/null 2>&1
kill "$SERVE_PID" 2>/dev/null
echo

# ------------------------------------------------- 9b. allowlist landing guard
echo "-- 9b. allowlist landing guard (needs local HTTP server) --"
if command -v python >/dev/null 2>&1; then
  SP4="stress-$$-guard"
  ( cd "$WORK" && exec python -m http.server 18796 --bind 127.0.0.1 ) >/dev/null 2>&1 &
  HTTP_PID=$!
  sleep 1
  printf '<!doctype html><meta charset="utf-8"><title>link</title><a id="go" href="http://localhost:18796/sel.html">go out</a>' > "$WORK/link.html"
  printf '<!doctype html><meta charset="utf-8"><title>redir</title><script>setTimeout(function(){location.href="http://localhost:18796/sel.html"},600)</script>' > "$WORK/redirect.html"
  run "allowlist: open allowed"  0 "$AB" --space "$SP4" --headless --allow-domain 127.0.0.1 open "http://127.0.0.1:18796/link.html"
  run "allowlist: click out-of-scope blocked" 5 "$AB" --space "$SP4" --allow-domain 127.0.0.1 click "#go"
  LAST="$("$AB" --space "$SP4" --allow-domain 127.0.0.1 url 2>&1)"
  has "allowlist: pulled back to about:blank" "about:blank"
  run "allowlist: open redirect page" 0 "$AB" --space "$SP4" --allow-domain 127.0.0.1 open "http://127.0.0.1:18796/redirect.html"
  sleep 2
  run "allowlist: js redirect then cmd blocked" 5 "$AB" --space "$SP4" --allow-domain 127.0.0.1 snapshot
  "$AB" --space "$SP4" space close "$SP4" > /dev/null 2>&1
  kill "$HTTP_PID" 2>/dev/null
else
  warned "python not found — skipped allowlist landing guard tests"
fi
echo

# --------------------------------------------------------------- 10. misc
echo "-- 10. misc --"
run "doctor"               0 "$AB" doctor
run "space list"           0 "$AB" space list
run "space reap --once"    0 "$AB" space reap --once
"$AB" --space "$SP" space close "$SP" > /dev/null 2>&1
echo

echo "================================================="
echo "stress summary: $pass passed, $fail failed, $warn warned"
echo "workdir: $WORK"
if [ "$fail" -gt 0 ]; then exit 1; else exit 0; fi
