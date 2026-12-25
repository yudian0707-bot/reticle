#!/usr/bin/env bash
# profile-launch.sh — 0.6.0 `reticle profile launch`：持久化真浏览器 + 固定端口 + 自动 attach
#
#   bash tests/profile-launch.sh
#
# 覆盖：
#   A 首次 launch：mode=attached、profile 目录建在 <RETICLE_HOME>/user-profiles/<name>、端口固定
#   B 设置持久 cookie → 优雅关浏览器 → 同 profile 重启 → cookie 还在（登录态保留）
#   C `space reap --once` 不杀 attached Space
set -u
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
BIN="${RETICLE_BIN:-$ROOT/target/release/reticle.exe}"
PORT="${PL_PORT:-30210}"
DEBUG_PORT="${PL_DEBUG_PORT:-9334}"
NAME="${PL_NAME:-t-profile}"
WORK="$(mktemp -d 2>/dev/null || echo /tmp/pl.$$)"
export RETICLE_HOME="$(cygpath -m "$WORK/home" 2>/dev/null || echo "$WORK/home")"
mkdir -p "$RETICLE_HOME" "$WORK/site"
pass=0; fail=0
ok()  { pass=$((pass + 1)); echo "PASS  $1"; }
bad() { fail=$((fail + 1)); echo "FAIL  $1"; }
eq()  { if [ "$2" = "$3" ]; then ok "$1 ($2)"; else bad "$1 — want '$3' got '$2'"; fi; }

cleanup() {
  "$BIN" --space pl space close pl >/dev/null 2>&1 || true
  for pid in $(netstat -ano 2>/dev/null | grep -E ":($PORT|$DEBUG_PORT) " | grep LISTENING | awk '{print $5}' | sort -u); do
    taskkill //PID "$pid" //F >/dev/null 2>&1 || true
  done
  rm -rf "$WORK" 2>/dev/null || true
}
trap cleanup EXIT

printf '<!doctype html><html><head><meta charset="utf-8"><title>PL</title></head><body><h1>PL</h1></body></html>' > "$WORK/site/p.html"
python -m http.server "$PORT" --bind 127.0.0.1 --directory "$WORK/site" >/dev/null 2>&1 &
sleep 1.2
URL="http://127.0.0.1:$PORT/p.html"
jget() { PYTHONIOENCODING=utf-8 python -c "import json,sys;d=json.load(sys.stdin);print(eval(sys.argv[1]))" "$1"; }

# ---- A 首次 launch ----
A="$("$BIN" --space pl --json profile launch "$NAME" --port "$DEBUG_PORT" --url "$URL" 2>/dev/null)"
eq "launch ok" "$(printf '%s' "$A" | jget "d['ok']")" "True"
eq "Space 标成 attached" "$(printf '%s' "$A" | jget "d['mode']")" "attached"
eq "固定调试端口" "$(printf '%s' "$A" | jget "d['port']")" "$DEBUG_PORT"
DIR="$(printf '%s' "$A" | jget "d['dir']")"
if [ -d "$DIR" ]; then ok "profile 目录已创建（$DIR）"; else bad "profile 目录不存在: $DIR"; fi
case "$DIR" in *user-profiles*"$NAME") ok "目录在 <RETICLE_HOME>/user-profiles/<name>";; *) bad "目录位置不对: $DIR";; esac
eq "attach 报 mode=attached" "$(printf '%s' "$A" | jget "d['attach']['mode']")" "attached"
PID1="$(printf '%s' "$A" | jget "d['pid']")"

# ---- B 持久 cookie 跨重启 ----
"$BIN" --space pl evaluate 'document.cookie="persist=yes; path=/; expires=Fri, 01 Jan 2027 00:00:00 GMT"; document.cookie' >/dev/null 2>&1
BEFORE="$("$BIN" --space pl evaluate 'document.cookie' 2>/dev/null | tr -d '\r')"
case "$BEFORE" in *persist=yes*) ok "cookie 已写入";; *) bad "cookie 未写入: $BEFORE";; esac
# 优雅关浏览器（taskkill /F 不会给 Chrome flush cookie 的机会，真实用户是关窗口）
"$BIN" --space pl cdp-raw Browser.close --browser >/dev/null 2>&1
# 等端口真正释放（Browser.close 是异步的；不等就会「复用」旧浏览器，测不到重启）
for _ in $(seq 1 40); do
  if ! netstat -ano 2>/dev/null | grep -q ":$DEBUG_PORT .*LISTENING"; then break; fi
  sleep 0.25
done
sleep 0.5
B="$("$BIN" --space pl --json profile launch "$NAME" --port "$DEBUG_PORT" --url "$URL" 2>/dev/null)"
eq "重启后仍 attached" "$(printf '%s' "$B" | jget "d['mode']")" "attached"
AFTER="$("$BIN" --space pl evaluate 'document.cookie' 2>/dev/null | tr -d '\r')"
case "$AFTER" in *persist=yes*) ok "cookie 跨重启保留（登录态持久化）";; *) bad "cookie 丢了: $AFTER";; esac
PID2="$(printf '%s' "$B" | jget "d['pid']")"
if [ "$PID2" != "0" ] && [ "$PID2" != "$PID1" ]; then ok "第二次是新进程（pid $PID1 → $PID2）"; else bad "没有真正重启（pid1=$PID1 pid2=$PID2）"; fi

# ---- C space reap 不杀 attached ----
"$BIN" space reap --once >/dev/null 2>&1
ALIVE="$("$BIN" --space pl title 2>/dev/null; echo "rc=$?")"
case "$ALIVE" in *rc=0*) ok "space reap 后 attached Space 仍可用（skip_attached）";; *) bad "attached Space 被 reap 掉了: $ALIVE";; esac

tidy_pid() { [ -n "${1:-}" ] && [ "$1" != "0" ] && taskkill //PID "$1" //F >/dev/null 2>&1 || true; }
tidy_pid "$PID2"

echo
echo "profile-launch: $pass passed, $fail failed"
[ "$fail" = 0 ]
