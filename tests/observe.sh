#!/usr/bin/env bash
# observe.sh — observe v2 冒烟（network / console / errors / HAR）
#
#   bash tests/observe.sh
#
# Env: RETICLE_BIN (default: reticle)
# 用隔离的 RETICLE_HOME，不碰你自己的 Space 数据。
set -u

BIN="${RETICLE_BIN:-reticle}"
PORT="${OBS_PORT:-8778}"
WORK="$(mktemp -d 2>/dev/null || echo /tmp/observe.$$)"
export RETICLE_HOME="$WORK/home"
SITE="$WORK/site"
mkdir -p "$SITE"

pass=0; fail=0
ok()  { pass=$((pass + 1)); echo "PASS  $1"; }
bad() { fail=$((fail + 1)); echo "FAIL  $1"; }
check() { if [ "$2" = "$3" ]; then ok "$1 ($2)"; else bad "$1 — want $3 got $2"; fi; }

cleanup() {
  "$BIN" --space obstest space close obstest >/dev/null 2>&1 || true
  for pid in $(netstat -ano 2>/dev/null | grep ":$PORT " | grep LISTENING | awk '{print $5}' | sort -u); do
    taskkill //PID "$pid" //F >/dev/null 2>&1 || true
  done
  rm -rf "$WORK"
}
trap cleanup EXIT

cat > "$SITE/page.html" <<'HTML'
<!doctype html><html><head><meta charset="utf-8"><title>obstest</title></head><body>
<h1>observe v2 fixture</h1>
<script>
fetch('/ok.json').catch(()=>{});
fetch('/missing-404.json').catch(()=>{});
console.error('boom from fixture');
setTimeout(() => { throw new Error('fixture uncaught'); }, 50);
</script>
</body></html>
HTML
printf '{"ok":true}\n' > "$SITE/ok.json"

python -m http.server "$PORT" --bind 127.0.0.1 --directory "$SITE" >/dev/null 2>&1 &
sleep 1.2

"$BIN" --space obstest --headless open "http://127.0.0.1:$PORT/page.html" --observe >/dev/null 2>&1
sleep 0.3

count="$("$BIN" --space obstest network --count 2>/dev/null | tr -d '[:space:]')"
if [ "${count:-0}" -ge 3 ] 2>/dev/null; then ok "network count >= 3 ($count)"; else bad "network count ($count)"; fi

"$BIN" --space obstest network --failed >"$WORK/failed.txt" 2>/dev/null
if grep -q "missing-404.json" "$WORK/failed.txt"; then ok "failed contains 404"; else bad "failed contains 404"; fi
if grep -q " 200 " "$WORK/failed.txt"; then bad "failed filter leaked 200"; else ok "failed filter excludes 200"; fi

"$BIN" --space obstest console >"$WORK/console.txt" 2>/dev/null
if grep -q "boom from fixture" "$WORK/console.txt"; then ok "console captured"; else bad "console captured"; fi

"$BIN" --space obstest errors >"$WORK/errors.txt" 2>/dev/null
if grep -q "fixture uncaught" "$WORK/errors.txt"; then ok "page error captured"; else bad "page error captured"; fi

"$BIN" --space obstest har -o "$WORK/out.har" >/dev/null 2>&1
if python -c "import json,sys; d=json.load(open(sys.argv[1])); sys.exit(0 if len(d['log']['entries'])>=3 else 1)" "$WORK/out.har" 2>/dev/null; then
  ok "HAR has >= 3 entries"
else
  bad "HAR export"
fi

"$BIN" --space obstest network --clear >/dev/null 2>&1
count="$("$BIN" --space obstest network --count 2>/dev/null | tr -d '[:space:]')"
check "clear resets count" "${count:-x}" "0"

echo
echo "observe summary: $pass passed, $fail failed"
[ "$fail" = "0" ]
