#!/usr/bin/env bash
# gui.sh — reticle-gui 2.0 接口验收（--no-window 模式）
#
#   bash tests/gui.sh
#
# 覆盖：帧推流不重复重启（≥10s）、滚轮/右键/Ctrl 组合键、切换 Space、
#       WS（hello/frame/ripple/event）、人工接管（Pause 阻塞 CLI 动作 & Resume 立即放行）。
set -u
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
BIN="${RETICLE_BIN:-$ROOT/target/release/reticle.exe}"
GUI="${RETICLE_GUI_BIN:-$ROOT/target/release/reticle-gui.exe}"
if [ ! -x "$GUI" ]; then
  ( cd "$ROOT" && cargo build --release -p reticle-gui ) || { echo "GUI 构建失败"; exit 1; }
fi
PORT="${GUI_PORT:-18299}"
PORT_A="${GUI_PAGE_PORT:-30330}"
PORT_B="${GUI_PAGE_PORT_B:-30331}"
WORK="$(mktemp -d 2>/dev/null || echo /tmp/gui.$$)"
export RETICLE_HOME="$(cygpath -m "$WORK/home" 2>/dev/null || echo "$WORK/home")"
mkdir -p "$RETICLE_HOME" "$WORK/a" "$WORK/b"
pass=0; fail=0
ok()  { pass=$((pass + 1)); echo "PASS  $1"; }
bad() { fail=$((fail + 1)); echo "FAIL  $1"; }
eq()  { if [ "$2" = "$3" ]; then ok "$1 ($2)"; else bad "$1 — want '$3' got '$2'"; fi; }

cleanup() {
  [ -n "${GUI_PID:-}" ] && taskkill //PID "$GUI_PID" //F >/dev/null 2>&1 || true
  for s in gui1 gui2; do "$BIN" --space "$s" space close "$s" >/dev/null 2>&1 || true; done
  for pid in $(netstat -ano 2>/dev/null | grep -E ":($PORT|$PORT_A|$PORT_B) " | grep LISTENING | awk '{print $5}' | sort -u); do
    taskkill //PID "$pid" //F >/dev/null 2>&1 || true
  done
  rm -rf "$WORK"
}
trap cleanup EXIT

printf '<!doctype html><html><head><meta charset="utf-8"><title>GUI-A</title></head><body><button id="ba">按钮A</button></body></html>' > "$WORK/a/a.html"
printf '<!doctype html><html><head><meta charset="utf-8"><title>GUI-B</title></head><body><button id="bb">按钮B</button></body></html>' > "$WORK/b/b.html"
python -m http.server "$PORT_A" --bind 127.0.0.1 --directory "$WORK/a" >/dev/null 2>&1 &
python -m http.server "$PORT_B" --bind 127.0.0.1 --directory "$WORK/b" >/dev/null 2>&1 &
sleep 1.2
URL_A="http://127.0.0.1:$PORT_A/a.html"
URL_B="http://127.0.0.1:$PORT_B/b.html"

# ---- 起 GUI（验收模式：不弹窗口）----
"$BIN" --space gui1 --headless open "$URL_A" >/dev/null 2>&1
"$GUI" --space gui1 --headless --no-window --port "$PORT" >"$WORK/gui.log" 2>&1 &
GUI_PID=$!
sleep 2.5

jq_get() { PYTHONIOENCODING=utf-8 python -c "import json,sys;d=json.load(sys.stdin);print(eval(sys.argv[1]))" "$1"; }
TOKEN="$(cat "$RETICLE_HOME/control/gui.token" 2>/dev/null)"
gcurl() { command curl -H "x-reticle-token: $TOKEN" "$@"; }

# 页面结构（GUI 3.0 的三栏标题 / 主题 / 接入示例）
HTML="$(gcurl -s --max-time 5 "http://127.0.0.1:$PORT/")"
for token in SPACES VIEWPORT EVENTS 'data-theme="light"' 'prefers-color-scheme' 'reticle mcp --space'; do
  if printf '%s' "$HTML" | grep -qF -- "$token"; then ok "页面含 $token"; else bad "页面缺 $token"; fi
done
state() { gcurl -s --max-time 5 "http://127.0.0.1:$PORT/api/state"; }

S="$(state)"
eq "GUI /api/state ok" "$(printf '%s' "$S" | jq_get "d['ok']")" "True"
eq "监控的 Space" "$(printf '%s' "$S" | jq_get "d['space']")" "gui1"
[ "$(printf '%s' "$HTML" | grep -c 'obs-idle')" -ge 1 ] && ok "HTML 含 Obscura 待机取景卡" || bad "HTML 缺 obs-idle"
[ "$(printf '%s' "$HTML" | grep -c 't-engine')" -ge 1 ] && ok "HTML 含引擎遥测 HUD 微标" || bad "HTML 缺 t-engine"
[ "$(printf '%s' "$HTML" | grep -c 'badge.engine.obscura')" -ge 1 ] && ok "HTML 含引擎徽标样式（obscura 微光琥珀）" || bad "HTML 缺 badge.engine.obscura"
eq "state 每 Space 带 engine 字段" "$(state | jq_get "1 if all('engine' in s for s in d['spaces']) else 0")" "1"
eq "state 顶层 engine 字段=gui1 chrome" "$(state | jq_get "d.get('engine')")" "chrome"
# ---- 安全：每会话 token / Host 白名单 / Origin 精确匹配 ----
eq "token 是 64 位 hex" "${#TOKEN}" "64"
case "$TOKEN" in *[!0-9a-f]*) bad "token 含非 hex 字符";; *) ok "token 仅小写 hex";; esac
eq "GET / 内联注入 token" "$(printf '%s' "$HTML" | grep -c "$TOKEN")" "1"
C1="$(command curl -s -o /dev/null -w '%{http_code}' --max-time 5 "http://127.0.0.1:$PORT/api/state")"
eq "无 token 访问 /api/state → 401" "$C1" "401"
C2="$(gcurl -s -o /dev/null -w '%{http_code}' --max-time 5 -H 'Origin: http://evil.example' "http://127.0.0.1:$PORT/api/state")"
eq "跨站 Origin → 403" "$C2" "403"
C3="$(gcurl -s -o /dev/null -w '%{http_code}' --max-time 5 -H "Host: evil.example:$PORT" "http://127.0.0.1:$PORT/api/state")"
eq "伪造 Host（DNS rebinding）→ 403" "$C3" "403"
C4="$(gcurl -s -o /dev/null -w '%{http_code}' --max-time 5 -H "Origin: http://127.0.0.1:$PORT" "http://127.0.0.1:$PORT/api/state")"
eq "同源 Origin + token → 200" "$C4" "200"
C5="$(command curl -s -o /dev/null -w '%{http_code}' --max-time 5 "http://127.0.0.1:$PORT/ws")"
eq "无 token 访问 /ws → 401" "$C5" "401"
C6="$(command curl -s -o /dev/null -w '%{http_code}' --max-time 5 -X POST -H 'content-type: application/json' -d '{"paused":true}' "http://127.0.0.1:$PORT/api/pause")"
eq "无 token POST /api/pause → 401" "$C6" "401"
STARTS0="$(printf '%s' "$S" | jq_get "d['screencast_starts']")"
[ "$STARTS0" -ge 1 ] && ok "startScreencast 已启动（starts=$STARTS0）" || bad "startScreencast 没启动"

# 帧
CODE="$(gcurl -s -o "$WORK/f.jpg" -w '%{http_code}' --max-time 5 "http://127.0.0.1:$PORT/api/frame.jpg")"
eq "frame.jpg 200" "$CODE" "200"
SIZE=$(wc -c < "$WORK/f.jpg" | tr -d ' ')
[ "$SIZE" -gt 1000 ] && ok "帧不是空图（$SIZE B）" || bad "帧太小: $SIZE"
eq "state.viewport 带 vw/vh（metadata 透传）" "$(state | jq_get "1 if d.get('viewport') and d['viewport'].get('vw',0) > 0 else 0")" "1"
CAP="$(gcurl -s --max-time 15 -X POST -H 'content-type: application/json' -d '{}' "http://127.0.0.1:$PORT/api/capture")"
eq "静帧抓取 /api/capture ok" "$(printf '%s' "$CAP" | jq_get "d['ok']")" "True"
eq "静帧 bytes>1000" "$(printf '%s' "$CAP" | jq_get "1 if d.get('bytes',0)>1000 else 0")" "1"
PR="$(gcurl -s --max-time 15 -X POST -H 'content-type: application/json' -d '{"kind":"read"}' "http://127.0.0.1:$PORT/api/probe")"
eq "/api/probe read 返回 markdown" "$(printf '%s' "$PR" | jq_get "1 if d.get('ok') and 'markdown' in d else 0")" "1"
PR2="$(gcurl -s --max-time 15 -X POST -H 'content-type: application/json' -d '{"kind":"nope"}' "http://127.0.0.1:$PORT/api/probe")"
eq "/api/probe 未知 kind → 400" "$(printf '%s' "$PR2" | jq_get "d['ok']")" "False"

# 0.11.0 回归：冷页 /api/probe snapshot 先 snapshot::ensure 注入，首拍非空
gcurl -s --max-time 10 -X POST -H 'content-type: application/json' -d '{"action":"goto","url":"data:text/html,<h1>ColdSnap</h1><button id=b>ColdBtn</button>"}' "http://127.0.0.1:$PORT/api/navigate" >/dev/null
PS="$(gcurl -s --max-time 15 -X POST -H 'content-type: application/json' -d '{"kind":"snapshot"}' "http://127.0.0.1:$PORT/api/probe")"
eq "/api/probe snapshot 冷页自动注入（首拍非空且含 ColdBtn）" "$(printf '%s' "$PS" | jq_get "1 if d.get('ok') and d.get('chars',0)>0 and 'ColdBtn' in d.get('text','') else 0")" "1"
gcurl -s --max-time 10 -X POST -H 'content-type: application/json' -d '{"action":"goto","url":"about:blank"}' "http://127.0.0.1:$PORT/api/navigate" >/dev/null

# 10 秒挂机：startScreencast 不许重复重启
sleep 10
STARTS1="$(state | jq_get "d['screencast_starts']")"
eq "挂机 10s 不重复重启 startScreencast" "$STARTS1" "$STARTS0"

# 输入：滚轮 / 右键 / Ctrl 组合键
for body in \
  '{"type":"wheel","x":100,"y":100,"deltaY":320}' \
  '{"type":"mouse","event":"mousePressed","x":10,"y":12,"button":"right","buttons":2,"clickCount":1}' \
  '{"type":"key","event":"keyDown","key":"c","code":"KeyC","modifiers":2}'; do
  R="$(gcurl -s --max-time 5 -X POST -H 'content-type: application/json' -d "$body" "http://127.0.0.1:$PORT/api/input")"
  eq "输入 $(printf '%s' "$body" | cut -c1-28)" "$(printf '%s' "$R" | jq_get "d['ok']")" "True"
done

R="$(gcurl -s --max-time 5 -X POST -H 'content-type: application/json' -d '{"type":"mouse","event":"mouseMoved","x":20,"y":20,"buttons":1}' "http://127.0.0.1:$PORT/api/input")"
eq "mousemove buttons=1 透传 ok" "$(printf '%s' "$R" | jq_get "d['ok']")" "True"
R="$(gcurl -s --max-time 5 -X POST -H 'content-type: application/json' -d '{"x":40,"y":50}' "http://127.0.0.1:$PORT/api/ripple")"
eq "ripple ok" "$(printf '%s' "$R" | jq_get "d['ok']")" "True"

# ---- WS：hello / frame / ripple / event ----
PYTHONIOENCODING=utf-8 python - "$PORT" "$BIN" "$WORK" "$TOKEN" <<'PY'
import asyncio, json, sys, urllib.request
import websockets

port, bin_path, work, tok = sys.argv[1], sys.argv[2], sys.argv[3], sys.argv[4]
PASS = 0
FAIL = 0
def ok(n): 
    global PASS; PASS += 1; print(f"PASS  {n}")
def bad(n, extra=""):
    global FAIL; FAIL += 1; print(f"FAIL  {n}" + (f" — {extra}" if extra else ""))

def post(path, body):
    req = urllib.request.Request(f"http://127.0.0.1:{port}{path}", data=json.dumps(body).encode(),
                                 headers={"content-type": "application/json", "x-reticle-token": tok}, method="POST")
    with urllib.request.urlopen(req, timeout=5) as r:
        return json.loads(r.read())

async def main():
    async with websockets.connect(f"ws://127.0.0.1:{port}/ws?token={tok}", open_timeout=5) as ws:
        hello = json.loads(await asyncio.wait_for(ws.recv(), 5))
        ok("WS hello") if hello.get("type") == "hello" else bad("WS hello", str(hello)[:80])
        got_frame = False
        deadline = asyncio.get_event_loop().time() + 5
        while asyncio.get_event_loop().time() < deadline:
            msg = json.loads(await asyncio.wait_for(ws.recv(), 5))
            if msg.get("type") == "frame" and msg.get("data"):
                got_frame = True
                break
        ok("WS 收到帧") if got_frame else bad("WS 收到帧")
        post("/api/ripple", {"x": 12, "y": 34})
        got_ripple = False
        deadline = asyncio.get_event_loop().time() + 3
        while asyncio.get_event_loop().time() < deadline:
            msg = json.loads(await asyncio.wait_for(ws.recv(), 3))
            if msg.get("type") == "ripple":
                got_ripple = msg.get("x") == 12 and msg.get("y") == 34
                break
        ok("WS 收到涟漪") if got_ripple else bad("WS 收到涟漪")
        # 触发一条 console error（--observe 写入 events.jsonl，GUI tail 广播）
        import subprocess
        env = dict(__import__("os").environ)
        subprocess.run([bin_path, "--space", "gui1", "--observe", "evaluate", "console.error('gui-test-boom')"],
                       env=env, capture_output=True, timeout=30)
        got_event = False
        deadline = asyncio.get_event_loop().time() + 6
        while asyncio.get_event_loop().time() < deadline:
            try:
                msg = json.loads(await asyncio.wait_for(ws.recv(), 4))
            except asyncio.TimeoutError:
                break
            if msg.get("type") == "event" and "gui-test-boom" in str(msg.get("text", "")):
                got_event = bool(msg.get("bad"))
                break
        ok("WS 收到 console 错误事件（bad=true）") if got_event else bad("WS 事件流")

asyncio.run(main())
sys.exit(0 if FAIL == 0 else 1)
PY
WS_RC=$?
if [ "$WS_RC" = 0 ]; then ok "WS 子项全过"; else bad "WS 子项有失败"; fi

# ---- 切换 Space ----
"$BIN" --space gui2 --headless open "$URL_B" >/dev/null 2>&1
R="$(gcurl -s --max-time 30 -X POST -H 'content-type: application/json' -d '{"space":"gui2"}' "http://127.0.0.1:$PORT/api/switch")"
eq "switch ok" "$(printf '%s' "$R" | jq_get "d['ok']")" "True"
eq "state.space 变成 gui2" "$(state | jq_get "d['space']")" "gui2"
sleep 1.5
CODE="$(gcurl -s -o "$WORK/f2.jpg" -w '%{http_code}' --max-time 5 "http://127.0.0.1:$PORT/api/frame.jpg")"
eq "切换后 frame.jpg 200" "$CODE" "200"

# ---- 导航：goto / back / forward / reload（GUI 3.0 地址栏）----
R="$(gcurl -s --max-time 10 -X POST -H 'content-type: application/json' -d "{\"action\":\"goto\",\"url\":\"$URL_A\"}" "http://127.0.0.1:$PORT/api/navigate")"
eq "navigate goto ok" "$(printf '%s' "$R" | jq_get "d['ok']")" "True"
sleep 1.2
eq "goto 后 title=GUI-A" "$(state | jq_get "d['title']")" "GUI-A"
eq "goto 后 can_back=True" "$(state | jq_get "d['history']['can_back']")" "True"
R="$(gcurl -s --max-time 10 -X POST -H 'content-type: application/json' -d '{"action":"back"}' "http://127.0.0.1:$PORT/api/navigate")"
eq "navigate back ok" "$(printf '%s' "$R" | jq_get "d['ok']")" "True"
sleep 1.2
eq "back 后 title=GUI-B" "$(state | jq_get "d['title']")" "GUI-B"
R="$(gcurl -s --max-time 10 -X POST -H 'content-type: application/json' -d '{"action":"forward"}' "http://127.0.0.1:$PORT/api/navigate")"
eq "navigate forward ok" "$(printf '%s' "$R" | jq_get "d['ok']")" "True"
sleep 1.2
eq "forward 后 title=GUI-A" "$(state | jq_get "d['title']")" "GUI-A"
R="$(gcurl -s --max-time 10 -X POST -H 'content-type: application/json' -d '{"action":"reload"}' "http://127.0.0.1:$PORT/api/navigate")"
eq "navigate reload ok" "$(printf '%s' "$R" | jq_get "d['ok']")" "True"
sleep 1.0

# ---- 标签页：list / new / switch / close ----
T="$(gcurl -s --max-time 5 "http://127.0.0.1:$PORT/api/tabs")"
eq "tabs list ok" "$(printf '%s' "$T" | jq_get "d['ok']")" "True"
eq "tabs list count>=1" "$(printf '%s' "$T" | jq_get "1 if d['count'] >= 1 else 0")" "1"
R="$(gcurl -s --max-time 10 -X POST -H 'content-type: application/json' -d "{\"action\":\"new\",\"url\":\"$URL_B\"}" "http://127.0.0.1:$PORT/api/tabs")"
eq "tab new ok" "$(printf '%s' "$R" | jq_get "d['ok']")" "True"
eq "tab new 后 count=2" "$(printf '%s' "$R" | jq_get "len(d['tabs'])")" "2"
sleep 1.3
eq "新标签页成为当前（title=GUI-B）" "$(state | jq_get "d['title']")" "GUI-B"
OTHER="$(gcurl -s --max-time 5 "http://127.0.0.1:$PORT/api/tabs" | jq_get "[t['id'] for t in d['tabs'] if not t['current']][0]")"
R="$(gcurl -s --max-time 10 -X POST -H 'content-type: application/json' -d "{\"action\":\"switch\",\"id\":\"$OTHER\"}" "http://127.0.0.1:$PORT/api/tabs")"
eq "tab switch ok" "$(printf '%s' "$R" | jq_get "d['ok']")" "True"
sleep 1.3
eq "tab switch 后 title=GUI-A" "$(state | jq_get "d['title']")" "GUI-A"
CUR="$(gcurl -s --max-time 5 "http://127.0.0.1:$PORT/api/tabs" | jq_get "[t['id'] for t in d['tabs'] if t['current']][0]")"
R="$(gcurl -s --max-time 10 -X POST -H 'content-type: application/json' -d "{\"action\":\"close\",\"id\":\"$CUR\"}" "http://127.0.0.1:$PORT/api/tabs")"
eq "tab close ok" "$(printf '%s' "$R" | jq_get "d['ok']")" "True"
sleep 1.3
eq "close 当前页后落到剩余标签（GUI-B）" "$(state | jq_get "d['title']")" "GUI-B"

# ---- Aim 准星：/api/inspect 返回 ref/role/name/targets 链 ----
"$BIN" --space gui2 snapshot >/dev/null 2>&1
REF_B="$("$BIN" --space gui2 snapshot 2>/dev/null | grep '按钮B' | sed -n 's/.*ref=\([0-9]*\).*/\1/p' | head -1)"
RECT_JSON="$("$BIN" --space gui2 evaluate 'JSON.stringify((() => { const r = document.getElementById("bb").getBoundingClientRect(); return { x: Math.round(r.x + r.width / 2), y: Math.round(r.y + r.height / 2) }; })())' 2>/dev/null)"
IX="$(printf '%s' "$RECT_JSON" | jq_get "d['x']")"
IY="$(printf '%s' "$RECT_JSON" | jq_get "d['y']")"
R="$(gcurl -s --max-time 10 -X POST -H 'content-type: application/json' -d "{\"x\":$IX,\"y\":$IY}" "http://127.0.0.1:$PORT/api/inspect")"
eq "inspect ok" "$(printf '%s' "$R" | jq_get "d['ok']")" "True"
eq "inspect 命中 BUTTON" "$(printf '%s' "$R" | jq_get "d['info']['tag']")" "BUTTON"
eq "inspect role=button" "$(printf '%s' "$R" | jq_get "d['info']['role']")" "button"
eq "inspect name=按钮B" "$(printf '%s' "$R" | jq_get "d['info']['name']")" "按钮B"
eq "inspect 带回 snapshot ref" "$(printf '%s' "$R" | jq_get "str(d['info']['ref'])")" "$REF_B"
eq "inspect targets[0]=#bb" "$(printf '%s' "$R" | jq_get "d['info']['targets'][0]")" "#bb"
eq "inspect targets 含 role 链" "$(printf '%s' "$R" | jq_get "1 if any('role=button' in t for t in d['info']['targets']) else 0")" "1"
R="$(gcurl -s --max-time 5 -X POST "http://127.0.0.1:$PORT/api/inspect/clear")"
eq "inspect clear ok" "$(printf '%s' "$R" | jq_get "d['ok']")" "True"

# ---- Aim 检视卡：追加步骤到 flow.json ----
R="$(gcurl -s --max-time 5 -X POST -H 'content-type: application/json' -d '{"op":"click","targets":["#bb","role=button"]}' "http://127.0.0.1:$PORT/api/flow/append")"
eq "flow append ok" "$(printf '%s' "$R" | jq_get "d['ok']")" "True"
if [ -f "$RETICLE_HOME/flow.json" ] && grep -q '"op": "click"' "$RETICLE_HOME/flow.json"; then ok "flow.json 已落盘（含 click 步骤）"; else bad "flow.json 没写出来"; fi
C7="$(gcurl -s -o /dev/null -w '%{http_code}' --max-time 5 -X POST -H 'content-type: application/json' -d '{"op":"evaluate","targets":["#bb"]}' "http://127.0.0.1:$PORT/api/flow/append")"
eq "flow append 非法 op → 400 白名单" "$C7" "400"

# ---- 人工接管：Pause 阻塞 CLI 动作，Resume 立即放行 ----
"$BIN" --space gui2 snapshot >/dev/null 2>&1
REF="$("$BIN" --space gui2 snapshot 2>/dev/null | grep '按钮B' | sed -n 's/.*ref=\([0-9]*\).*/\1/p' | head -1)"
if [ -z "$REF" ]; then bad "拿不到 gui2 的按钮 ref"; else
  R="$(gcurl -s --max-time 5 -X POST -H 'content-type: application/json' -d '{"paused":true}' "http://127.0.0.1:$PORT/api/pause")"
  eq "pause ok" "$(printf '%s' "$R" | jq_get "d['paused']")" "True"
  eq "state.paused=true" "$(state | jq_get "d['paused']")" "True"
  [ -f "$RETICLE_HOME/spaces/gui2.paused" ] && ok "spaces/gui2.paused 已落盘" || bad "暂停标记没写"

  ( "$BIN" --space gui2 --json click "$REF" > "$WORK/click.json" 2>"$WORK/click.err"; echo $? > "$WORK/click.rc" ) &
  CLICK_JOB=$!
  sleep 1.5
  if kill -0 "$CLICK_JOB" 2>/dev/null; then ok "暂停期间 CLI 动作被挂起"; else bad "暂停期间 CLI 动作没有被挂起"; fi

  R="$(gcurl -s --max-time 5 -X POST -H 'content-type: application/json' -d '{"paused":false}' "http://127.0.0.1:$PORT/api/pause")"
  eq "resume ok" "$(printf '%s' "$R" | jq_get "d['paused']")" "False"
  WAITED=0
  while kill -0 "$CLICK_JOB" 2>/dev/null && [ "$WAITED" -lt 30 ]; do sleep 0.5; WAITED=$((WAITED + 1)); done
  if kill -0 "$CLICK_JOB" 2>/dev/null; then bad "交还后 CLI 动作仍未返回"; else
    wait "$CLICK_JOB" 2>/dev/null
    RC="$(cat "$WORK/click.rc" 2>/dev/null || echo 1)"
    eq "交还后 CLI 动作成功（rc=0）" "$RC" "0"
    eq "点击返回 ok" "$(cat "$WORK/click.json" 2>/dev/null | jq_get "d['ok']")" "True"
  fi
fi

# ---- 末标签保护：关最后一个标签时先开 about:blank 再关旧页 ----
CLOSED_OK=0
for i in 1 2 3 4; do
  CUR="$(gcurl -s --max-time 5 "http://127.0.0.1:$PORT/api/tabs" | jq_get "[t['id'] for t in d['tabs'] if t['current']][0]")"
  [ -z "$CUR" ] && break
  RC="$(gcurl -s --max-time 12 -X POST -H 'content-type: application/json' -d "{\"action\":\"close\",\"id\":\"$CUR\"}" "http://127.0.0.1:$PORT/api/tabs")"
  printf '%s' "$RC" | grep -q '"ok":true' && CLOSED_OK=$((CLOSED_OK + 1))
  sleep 0.7
  TCNT="$(gcurl -s --max-time 5 "http://127.0.0.1:$PORT/api/tabs" | jq_get "len(d['tabs'])")"
  [ "$TCNT" -le 1 ] && break
done
TCNT="$(gcurl -s --max-time 5 "http://127.0.0.1:$PORT/api/tabs" | jq_get "len(d['tabs'])")"
[ "$CLOSED_OK" -ge 1 ] && ok "至少一次关闭标签返回 ok（$CLOSED_OK 次）" || bad "关闭标签请求全部失败"
if [ "$TCNT" -ge 1 ] && [ "$CLOSED_OK" -ge 1 ]; then ok "关闭最后标签后仍有哨兵标签页（count=$TCNT）"; else bad "最后标签关闭后状态异常（count=$TCNT）"; fi
eq "关最后标签后 /api/state 仍 ok" "$(state | jq_get "d['ok']")" "True"

# ---- CLI：reticle gui 一键拉起同目录 reticle-gui.exe ----
taskkill //PID "$GUI_PID" //F >/dev/null 2>&1 || true
sleep 1
PORT_CLI="${GUI_CLI_PORT:-18397}"
"$BIN" --space gui2 gui --no-window --port "$PORT_CLI" >"$WORK/gui-cli.log" 2>&1 &
CLI_PID=$!
sleep 3
TOKEN="$(cat "$RETICLE_HOME/control/gui.token" 2>/dev/null)"
S2="$(gcurl -s --max-time 5 "http://127.0.0.1:$PORT_CLI/api/state")"
eq "reticle gui 拉起成功（/api/state ok）" "$(printf '%s' "$S2" | jq_get "d['ok']")" "True"
taskkill //PID "$CLI_PID" //T //F >/dev/null 2>&1 || true
for pid in $(netstat -ano 2>/dev/null | grep -E ":$PORT_CLI " | grep LISTENING | awk '{print $5}' | sort -u); do
  taskkill //PID "$pid" //F >/dev/null 2>&1 || true
done

echo
echo "gui: $pass passed, $fail failed"
[ "$fail" = 0 ]
