#!/usr/bin/env bash
# attach.sh — 0.5.0 attach（接管已有浏览器）验收
#
#   bash tests/attach.sh
#
# Env: RETICLE_BIN (default: reticle), CHROME (default: 本机 Chrome，回退 Edge)
#
# 覆盖：
#   connect <port|host:port|http://…|ws://…> / --auto-connect / 全局 --cdp
#   attach 后全命令通、space list 标 attached、space reap --once → skip_attached（且不杀进程）
#   space close 只断开不关浏览器；--purge 对 attached 拒绝
#   --pin-tab：tab_locked（被别的 Space 钉住）、tab_gone（被关掉）
#   Chrome 144+ 授权框：超时 → consent_timeout、拒绝 → consent_denied、--on-timeout fallback 降级
set -u

BIN="${RETICLE_BIN:-reticle}"
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
WORK="$(mktemp -d 2>/dev/null || echo /tmp/reticle-attach.$$)"
WW="$(cygpath -m "$WORK" 2>/dev/null || echo "$WORK")"
export RETICLE_HOME="$WW/home"
mkdir -p "$WORK/fixtures" "$WORK/userbrowser" "$WORK/emptydir"
cp "$ROOT/tests/fixtures/"*.html "$WORK/fixtures/" 2>/dev/null
FORM="file:///$WW/fixtures/form.html"

CHROME="${CHROME:-/c/Program Files/Google/Chrome/Application/chrome.exe}"
if [ ! -x "$CHROME" ]; then
  CHROME="/c/Program Files (x86)/Microsoft/Edge/Application/msedge.exe"
fi

pass=0; fail=0
ok()  { pass=$((pass + 1)); echo "PASS  $1"; }
bad() { fail=$((fail + 1)); echo "FAIL  $1"; }
LAST=""; RC=0
run() {
  local label="$1" want="$2"; shift 2
  LAST="$("$@" 2>/dev/null)"; RC=$?
  if [ "$RC" = "$want" ]; then ok "$label (rc=$RC)"; else
    bad "$label — want rc=$want got rc=$RC"
    echo "        $(printf '%s' "$LAST" | head -c 300 | tr '\n' ' ')"
  fi
}
has() {
  if printf '%s' "$LAST" | grep -qF -- "$2"; then ok "$1"; else bad "$1 (missing: $2)"; fi
}
hasnt() {
  if printf '%s' "$LAST" | grep -qF -- "$2"; then bad "$1 (unexpected: $2)"; else ok "$1"; fi
}
# 浏览器还活着吗（进程 + 调试端点都看一眼）
alive_pid() {
  tasklist //FI "PID eq $1" 2>/dev/null | grep -q -i -E "chrome|msedge"
}
alive_http() {
  curl -s --max-time 2 --noproxy '*' "http://127.0.0.1:$1/json/version" | grep -q -E '"Browser"|"browser"'
}

FAKE_PIDS=""
BROWSER_PID=""
CONNECT_PID=""
cleanup() {
  for s in att att2 att3 attxp atturl attws attcdp attowned attauto att403 attfb owned1; do
    "$BIN" --space "$s" space close "$s" >/dev/null 2>&1 || true
  done
  if [ -n "$BROWSER_PID" ]; then
    taskkill //PID "$BROWSER_PID" //T //F >/dev/null 2>&1 || true
  fi
  # Chrome 的子进程可能比 taskkill 慢半拍：按命令行里的独立 profile 再清一遍（只杀本脚本起的）
  for pid in $(powershell -NoProfile -Command "Get-CimInstance Win32_Process -Filter \"name='chrome.exe'\" | Where-Object { \$_.CommandLine -like '*$WW/userbrowser*' } | ForEach-Object { \$_.ProcessId }" 2>/dev/null | tr -d '
'); do
    taskkill //PID "$pid" //T //F >/dev/null 2>&1 || true
  done
  for p in $FAKE_PIDS; do kill "$p" >/dev/null 2>&1 || true; done
  sleep 0.6
  rm -rf "$WORK" 2>/dev/null || true
}
trap cleanup EXIT

if [ ! -x "$CHROME" ]; then
  echo "找不到 Chrome/Edge（可用 CHROME=... 指定）"; exit 2
fi

echo "== 启动「用户的浏览器」：headless Chrome + --remote-debugging-port=0（独立 profile）"
"$CHROME" --headless=new --remote-debugging-port=0 --user-data-dir="$WW/userbrowser" \
  --no-first-run --no-default-browser-check --window-size=1280,900 about:blank >/dev/null 2>&1 &
BROWSER_PID=$!
PORT=""
for _ in $(seq 1 50); do
  if [ -f "$WORK/userbrowser/DevToolsActivePort" ]; then
    PORT="$(head -1 "$WORK/userbrowser/DevToolsActivePort" | tr -d '\r')"
    break
  fi
  sleep 0.2
done
if [ -z "$PORT" ]; then echo "Chrome 没起来（没有 DevToolsActivePort）"; exit 1; fi
sleep 0.5
echo "   browser pid=$BROWSER_PID port=$PORT"

# ---------------------------------------------------------------- 1. connect 9222
echo
echo "-- 1. connect <port> 后全命令通 --"
run "connect port --json" 0 "$BIN" --space att --json connect "$PORT"
CONNECT_PID="$(printf '%s' "$LAST" | grep -o '"pid":[0-9]*' | head -1 | cut -d: -f2)"
has "connect says attached"     '"attached":true'
has "connect says mode attached" '"mode":"attached"'
has "connect says pinned false" '"pinned":false'
has "connect reports kernel"    '"kernel":"chrome"'
if grep -q '"mode": "attached"' "$WW/home/spaces/att.json" 2>/dev/null; then ok "state file mode=attached"; else bad "state file mode"; fi

run "open on attached" 0 "$BIN" --space att open "$FORM"
run "title on attached" 0 "$BIN" --space att title
has "title text" "reticle 表单夹具"
run "snapshot on attached" 0 "$BIN" --space att snapshot
has "snapshot has ref" "ref="
run "type on attached" 0 "$BIN" --space att type "#name" "张三"
run "evaluate on attached" 0 "$BIN" --space att evaluate "document.querySelector('#name').value"
has "typed value" "张三"
run "click on attached" 0 "$BIN" --space att click "#go"
run "evaluate #out" 0 "$BIN" --space att evaluate "document.querySelector('#out').textContent"
has "#out text" "submitted:张三"
run "tabs on attached" 0 "$BIN" --space att tabs

run "spaces --json" 0 "$BIN" --space att --json spaces
has "spaces row attached" '"attached":true'
has "spaces row mode" '"mode":"attached"'
run "space list (human)" 0 "$BIN" space list
has "space list marks attached" "attached"

# ---------------------------------------------------------------- 2. reap
echo
echo "-- 2. space reap --once：attached 只 skip_attached，进程存活 --"
LAST="$(RETICLE_TTL_SECS=1 "$BIN" --json space reap --once 2>/dev/null)"; RC=$?
if [ "$RC" = "0" ]; then ok "space reap --once (rc=0)"; else bad "space reap --once rc=$RC"; fi
has "reap reports skip_attached for space att" '"reap":"skip_attached","space":"att"'
sleep 0.3
if alive_pid "${CONNECT_PID:-$BROWSER_PID}" && alive_http "$PORT"; then ok "browser survived reap"; else bad "browser was killed by reap"; fi

# ---------------------------------------------------------------- 3. close = detach
echo
echo "-- 3. space close 只断开接管，不关浏览器；--purge 拒绝 --"
run "space close attached" 0 "$BIN" space close att
has "close says detached" "已断开接管"
if [ ! -f "$WW/home/spaces/att.json" ]; then ok "state file removed"; else bad "state file still exists"; fi
if alive_pid "${CONNECT_PID:-$BROWSER_PID}" && alive_http "$PORT"; then ok "browser survived space close"; else bad "space close killed the browser"; fi

# ---------------------------------------------------------------- 4. pin-tab / tab_locked / tab_gone
echo
echo "-- 4. --pin-tab：tab_locked / tab_gone --"
run "connect --pin-tab (default tab)" 0 "$BIN" --space att --json connect "$PORT" --pin-tab
has "pinned true" '"pinned":true'
PIN_ID="$(printf '%s' "$LAST" | sed -n 's/.*"target_id":"\([^"]*\)".*/\1/p')"
echo "   pinned target_id=$PIN_ID"
if [ -n "$PIN_ID" ]; then ok "got pinned target id"; else bad "no target id in connect output"; fi
run "title on pinned tab" 0 "$BIN" --space att title

run "second space pins same tab → tab_locked" 1 "$BIN" --space att2 --json connect "$PORT" --pin-tab "$PIN_ID"
has "kind tab_locked" '"kind":"tab_locked"'
if [ ! -f "$WW/home/spaces/att2.json" ]; then ok "tab_locked left no state file"; else bad "tab_locked wrote a state file"; fi

# 关掉钉住的标签页 → tab_gone
curl -s --max-time 3 --noproxy '*' "http://127.0.0.1:$PORT/json/close/$PIN_ID" >/dev/null 2>&1
sleep 0.4
run "title after pinned tab closed → tab_gone" 1 "$BIN" --space att --json title
has "kind tab_gone" '"kind":"tab_gone"'
run "snapshot after tab gone → tab_gone" 1 "$BIN" --space att --json snapshot
has "snapshot kind tab_gone" '"kind":"tab_gone"'
if [ -f "$WW/home/spaces/att.json" ]; then ok "tab_gone keeps state (可重新 connect)"; else bad "state lost after tab_gone"; fi
run "space close after tab_gone" 0 "$BIN" space close att
if alive_pid "${CONNECT_PID:-$BROWSER_PID}" && alive_http "$PORT"; then ok "browser survived close after tab_gone"; else bad "browser died after tab_gone close"; fi

# 释放后别的 Space 可以钉同一个 tab（用一个还活着的 tab）
run "connect att2 unpinned" 0 "$BIN" --space att2 --json connect "$PORT"
TID="$(printf '%s' "$LAST" | sed -n 's/.*"target_id":"\([^"]*\)".*/\1/p')"
run "connect att3 pin same tab after release" 0 "$BIN" --space att3 --json connect "$PORT" --pin-tab "$TID"
has "att3 pinned" '"pinned":true'
run "space close att3" 0 "$BIN" space close att3
run "space close att2" 0 "$BIN" space close att2

# ---------------------------------------------------------------- 5. connect 目标形态 + --purge
echo
echo "-- 5. connect http:// / ws:// / host:port；--purge 拒绝 --"
run "connect host:port" 0 "$BIN" --space att --json connect "127.0.0.1:$PORT"
has "host:port attached" '"attached":true'
run "connect http:// url" 0 "$BIN" --space atturl --json connect "http://127.0.0.1:$PORT"
has "http url attached" '"attached":true'
WS_URL="$(curl -s --max-time 3 --noproxy '*' "http://127.0.0.1:$PORT/json/version" | sed -n 's/.*"webSocketDebuggerUrl": *"\([^"]*\)".*/\1/p')"
run "connect ws:// url" 0 "$BIN" --space attws --json connect "$WS_URL"
has "ws url attached" '"attached":true'

run "space close --purge on attached → refused" 2 "$BIN" --json space close atturl --purge
has "purge refused mentions attached" "attached"
has "purge refused kind bad_arg" '"kind":"bad_arg"' 
if [ -f "$WW/home/spaces/atturl.json" ]; then ok "purge refusal kept state"; else bad "state removed despite purge refusal"; fi

# ---------------------------------------------------------------- 6. 全局 --cdp
echo
echo "-- 6. 全局 --cdp：首次命令自动接管 --"
run "--cdp title (auto attach + title)" 0 "$BIN" --space attcdp --cdp "$PORT" --json title
has "--cdp title ok" '"ok":true'
if grep -q '"mode": "attached"' "$WW/home/spaces/attcdp.json" 2>/dev/null; then ok "--cdp wrote attached state"; else bad "--cdp state"; fi
run "space close attcdp" 0 "$BIN" space close attcdp

# ---------------------------------------------------------------- 7. owned space 拒绝 connect
echo
echo "-- 7. reticle 托管内核的 Space 不能被 connect 顶替 --"
run "open owned space" 0 "$BIN" --space owned1 open "about:blank"
run "connect owned space → bad_arg" 2 "$BIN" --space owned1 --json connect "$PORT"
has "owned refusal says 托管" "托管"
if alive_http "$PORT"; then ok "user browser still alive"; else bad "user browser dead"; fi
run "space close owned1" 0 "$BIN" space close owned1

# ---------------------------------------------------------------- 8. Chrome 144+ 授权框：超时 / 拒绝 / 降级
echo
echo "-- 8. Chrome 144+ 授权确认框：超时 / 拒绝 / fallback 降级（假服务器模拟）--"
cat > "$WORK/fake_consent.py" <<'PY'
import socket, sys, threading, time
mode = sys.argv[1]; port = int(sys.argv[2])
srv = socket.socket(); srv.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
srv.bind(("127.0.0.1", port)); srv.listen(16)
print("ready", flush=True)
def handle(c):
    try:
        c.recv(4096)
        if mode == "403":
            c.sendall(b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"); c.close()
        else:
            time.sleep(120); c.close()
    except Exception: pass
while True:
    c, _ = srv.accept(); threading.Thread(target=handle, args=(c,), daemon=True).start()
PY
HPORT=19466; DPORT=19467
python "$WORK/fake_consent.py" hang "$HPORT" >/dev/null 2>&1 & FAKE_PIDS="$FAKE_PIDS $!"
python "$WORK/fake_consent.py" 403 "$DPORT" >/dev/null 2>&1 & FAKE_PIDS="$FAKE_PIDS $!"
sleep 0.8
mkdir -p "$WORK/fakeprofile" "$WORK/fakeprofile403"
printf '%s\n/devtools/browser/fake-uuid-hang\n' "$HPORT" > "$WORK/fakeprofile/DevToolsActivePort"
printf '%s\n/devtools/browser/fake-uuid-403\n' "$DPORT" > "$WORK/fakeprofile403/DevToolsActivePort"

run "consent timeout → exit 3" 3 "$BIN" --space attauto --json connect --auto-connect --user-data-dir "$WW/fakeprofile" --consent-timeout 1
has "kind consent_timeout" '"kind":"consent_timeout"'
has "timeout message mentions 允许远程调试" "允许远程调试"
has "timeout message mentions fallback" "fallback"
if [ ! -f "$WW/home/spaces/attauto.json" ]; then ok "consent_timeout left no state file"; else bad "state written on consent_timeout"; fi

run "consent denied (403) → exit 3" 3 "$BIN" --space att403 --json connect --auto-connect --user-data-dir "$WW/fakeprofile403" --consent-timeout 2
has "kind consent_denied" '"kind":"consent_denied"'

run "--on-timeout fallback → degraded owned kernel" 0 "$BIN" --space attfb --json connect --auto-connect --user-data-dir "$WW/fakeprofile" --consent-timeout 1 --on-timeout fallback
has "degraded true" '"degraded":true'
has "reason consent_timeout" '"reason":"consent_timeout"'
has "mode owned" '"mode":"owned"'
has "attached false" '"attached":false'
if grep -q '"mode": "owned"' "$WW/home/spaces/attfb.json" 2>/dev/null; then ok "fallback state mode=owned"; else bad "fallback state mode"; fi
run "space close attfb (owned fallback)" 0 "$BIN" space close attfb

run "--auto-connect with empty dir → kernel_unavailable" 3 "$BIN" --space attauto --json connect --auto-connect --user-data-dir "$WW/emptydir"
has "kind kernel_unavailable" '"kind":"kernel_unavailable"'
has "auto-connect guidance mentions chrome://inspect" "chrome://inspect/#remote-debugging"

# ---------------------------------------------------------------- 9. 参数校验
echo
echo "-- 9. 参数校验 --"
run "connect with no target → 2" 2 "$BIN" --space attauto --json connect
has "no target says 需要目标" "需要目标"
run "--consent-timeout 0 → 2" 2 "$BIN" --space attauto --json connect "$PORT" --consent-timeout 0
has "consent-timeout 0 rejected" "consent-timeout"
run "--on-timeout bogus → 2" 2 "$BIN" --space attauto --json connect "$PORT" --on-timeout bogus
has "on-timeout bogus rejected" "on-timeout"
run "--cdp with --auto-connect → 2" 2 "$BIN" --space attauto --json --cdp "$PORT" --auto-connect title
has "cdp+auto-connect conflict" "二选一"

echo
echo "attach summary: $pass passed, $fail failed"
[ "$fail" = "0" ]
