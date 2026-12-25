#!/usr/bin/env bash
# isolated-world-poison.sh — B3: 主世界投毒回归
set -u
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
BIN="${RETICLE_BIN:-reticle}"
PORT="${IW_PORT_P:-8788}"
SP=iwp
WORK="$(mktemp -d 2>/dev/null || echo /tmp/iwp.$$)"
export RETICLE_HOME="$(cygpath -m "$WORK/home" 2>/dev/null || echo "$WORK/home")"
mkdir -p "$RETICLE_HOME"
pass=0; fail=0
ok(){ pass=$((pass+1)); echo "PASS  $1"; }
bad(){ fail=$((fail+1)); echo "FAIL  $1"; }
eq(){ if [ "$2" = "$3" ]; then ok "$1 ($2)"; else bad "$1 — want '$3' got '$2'"; fi; }
has(){ case "$2" in *"$3"*) ok "$1";; *) bad "$1 — missing: $3";; esac; }
cleanup(){
  "$BIN" --space "$SP" space close "$SP" >/dev/null 2>&1 || true
  for pid in $(netstat -ano 2>/dev/null | grep ":$PORT " | grep LISTENING | awk '{print $5}' | sort -u); do
    taskkill //PID "$pid" //F >/dev/null 2>&1 || true
  done
  rm -rf "$WORK"
}
trap cleanup EXIT
python -m http.server "$PORT" --bind 127.0.0.1 --directory "$ROOT/tests/fixtures" >/dev/null 2>&1 &
sleep 1.2
U="http://127.0.0.1:$PORT/iw-poison/poison.html"
ev(){ "$BIN" --space "$SP" evaluate "$1" 2>/dev/null | tr -d '\r'; }
"$BIN" --space "$SP" --headless open "$U" >/dev/null 2>&1; eq "open 成功" "$?" "0"
S="$("$BIN" --space "$SP" snapshot 2>/dev/null)"
has "snapshot 含页面内容" "$S" "投毒回归页"
REF="$(printf '%s' "$S" | grep -F 'button "投毒页按钮"' | grep -o 'ref=[0-9]*' | head -1 | cut -d= -f2)"
if [ -n "$REF" ]; then ok "snapshot 解析出按钮 ref ($REF)"; else bad "snapshot 没解析出按钮 ref"; fi
"$BIN" --space "$SP" click "$REF" >/dev/null 2>&1; eq "click <ref> 成功" "$?" "0"
eq "click 生效" "$(ev 'document.getElementById("out").textContent')" "clicked"
"$BIN" --space "$SP" scroll 500 >/dev/null 2>&1; eq "scroll 500 成功" "$?" "0"
Y="$(ev 'window.scrollY')"
if [ "${Y:-0}" -ge 500 ] 2>/dev/null; then ok "scrollY 真的变了 ($Y)"; else bad "scrollY 没变 ($Y)"; fi
"$BIN" --space "$SP" wait-for --selector '#later' --timeout-ms 5000 >/dev/null 2>&1; eq "wait-for --selector 成功" "$?" "0"
eq "页面自己的 MutationObserver 仍是 null" "$(ev 'window.MutationObserver')" "null"
eq "页面自己的 rAF 仍是 null" "$(ev 'window.requestAnimationFrame')" "null"
eq "页面自己的 scrollTo 未被覆盖" "$(ev 'String(window.scrollTo).indexOf("[native code]") < 0')" "true"
eq "Object.keys __ab 过滤仍为 []" "$(ev 'JSON.stringify(Object.keys(window).filter(k => k.startsWith("__ab")))')" "[]"
eq "页面自己的 __ab 保留" "$(ev 'window.__ab.fake')" "true"
echo "isolated-world-poison: $pass passed, $fail failed"
[ "$fail" = 0 ]
