#!/usr/bin/env bash
# v011.sh — 0.11.0 Wave 1：Lite-First 引擎按需安装（engine install/remove chromium 真机隔离）、
#            旧 API 路由清除、tabs 统一走 run_op 等回归。
set -u
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
BIN="${RETICLE_BIN:-$ROOT/target/release/reticle.exe}"
WORK="$(mktemp -d 2>/dev/null || echo /tmp/reticle-v011.$$)"
export RETICLE_HOME="$(cygpath -m "$WORK/home" 2>/dev/null || echo "$WORK/home")"
unset RETICLE_KERNEL RETICLE_CHROME
mkdir -p "$RETICLE_HOME" "$WORK/stub"
# 允许直接调 rustc / cargo（Git Bash PATH 里可能没有 ~/.cargo/bin）
export PATH="$HOME/.cargo/bin:$PATH"
pass=0; fail=0
ok()  { pass=$((pass + 1)); echo "PASS  $1"; }
bad() { fail=$((fail + 1)); echo "FAIL  $1"; }
eq()  { if [ "$2" = "$3" ]; then ok "$1 ($2)"; else bad "$1 — want '$3' got '$2'"; fi; }
has() { if printf '%s' "$2" | grep -qF -- "$3"; then ok "$1"; else bad "$1 — missing: $3"; fi; }
jget() { PYTHONIOENCODING=utf-8 python -c "import json,sys;d=json.load(sys.stdin);print(eval(sys.argv[1]))" "$1"; }
SERVE_PID=""
stop_serve_18897() {
  if [ -n "$SERVE_PID" ]; then
    kill "$SERVE_PID" >/dev/null 2>&1 || true
    SERVE_PID=""
  fi
  for pid in $(netstat -ano 2>/dev/null | grep ":18897 " | grep LISTENING | awk '{print $5}' | sort -u); do
    taskkill //PID "$pid" //F >/dev/null 2>&1 || true
  done
}
cleanup() {
  stop_serve_18897
  "$BIN" --space v11 space close v11 >/dev/null 2>&1 || true
  rm -rf "$WORK"
}
trap cleanup EXIT

# ---- 1) engine install chromium --url <本地 stub zip> 端到端 ----
cat > "$WORK/stub/stub.rs" <<'RS'
fn main() { println!("Chromium 999.0.0.0 (reticle test stub)"); }
RS
if rustc -O "$WORK/stub/stub.rs" -o "$WORK/stub/chrome.exe" >/dev/null 2>&1; then
  ok "stub chrome.exe 编译成功（rustc）"
else
  bad "stub 编译失败（缺少 rustc？）"
fi
PYTHONIOENCODING=utf-8 python - "$WORK/stub/chrome.exe" "$WORK/chrome-stub.zip" <<'PY'
import sys, zipfile
with zipfile.ZipFile(sys.argv[2], "w", zipfile.ZIP_DEFLATED) as z:
    z.write(sys.argv[1], "chrome-win64/chrome.exe")
PY
ZIP_W="$(cygpath -w "$WORK/chrome-stub.zip")"
I="$("$BIN" --json engine install chromium --url "$ZIP_W" --version 999.0.0.0 2>/dev/null)"
eq "install chromium ok" "$(printf '%s' "$I" | jget "d['ok']")" "True"
eq "install chromium engine=chromium" "$(printf '%s' "$I" | jget "d['engine']")" "chromium"
eq "install chromium version 保留" "$(printf '%s' "$I" | jget "d['version']")" "999.0.0.0"
has "install chromium 实跑 --version 验收输出" "$(printf '%s' "$I" | jget "d['version_output']")" "Chromium 999.0.0.0"
eq "install chromium 落盘到 engines/chromium" "$(printf '%s' "$I" | jget "1 if 'engines' in d['path'].replace(chr(92),'/') and d['path'].replace(chr(92),'/').endswith('engines/chromium/chrome.exe') else 0")" "1"
has "version.txt 写入" "$(cat "$(cygpath -u "$RETICLE_HOME")/engines/chromium/version.txt" 2>/dev/null)" "chromium 999.0.0.0"
eq "install chromium 记录 icacls 字段" "$(printf '%s' "$I" | jget "1 if 'icacls' in d else 0")" "1"

# engine list：chrome 行优先指向托管引擎并读出 version.txt 版本
L="$("$BIN" --json engine list 2>/dev/null)"
eq "engine list: chrome 指向托管引擎目录" "$(printf '%s' "$L" | jget "1 if 'engines' in [e for e in d['engines'] if e['engine']=='chrome'][0]['path'].replace(chr(92),'/') and 'chromium' in [e for e in d['engines'] if e['engine']=='chrome'][0]['path'].replace(chr(92),'/') else 0")" "1"
eq "engine list: chrome 版本来自 version.txt = 999.0.0.0" "$(printf '%s' "$L" | jget "[e for e in d['engines'] if e['engine']=='chrome'][0]['version']")" "999.0.0.0"
D="$("$BIN" doctor 2>&1)"
has "doctor 内核行指向托管 engines/chromium" "$D" "engines"

# 卸载（第二次卸载幂等）
R="$("$BIN" --json engine remove chromium --yes 2>/dev/null)"
eq "remove chromium removed=true" "$(printf '%s' "$R" | jget "d['removed']")" "True"
eq "remove chromium 目录已删" "$([ -d "$(cygpath -u "$RETICLE_HOME")/engines/chromium" ] && echo still || echo gone)" "gone"
R2="$("$BIN" --json engine remove chromium --yes 2>/dev/null)"
eq "remove chromium 幂等（removed=false）" "$(printf '%s' "$R2" | jget "d['removed']")" "False"
L2="$("$BIN" --json engine list 2>/dev/null)"
eq "卸载后 chrome 回退系统浏览器（非 engines/chromium）" "$(printf '%s' "$L2" | jget "1 if 'engines' not in ([e for e in d['engines'] if e['engine']=='chrome'][0]['path'] or '') else 0")" "1"
"$BIN" --json engine install chromium --url "$(cygpath -w "$WORK/nope.zip")" >/dev/null 2>&1; eq "install chromium 不存在的本地包 → rc2" "$?" "2"
"$BIN" --json engine remove bogus --yes >/dev/null 2>&1; eq "engine remove 未知引擎 → rc2" "$?" "2"
"$BIN" --json engine install chromium --variant standard >/dev/null 2>&1; eq "chromium 传 --variant → rc2" "$?" "2"
"$BIN" --json engine install chromium --version "140/../../evil" >/dev/null 2>&1; eq "chromium 非法版本号（路径穿越）→ rc2" "$?" "2"

# ---- 2) 旧 API 路由已清除（/open /title /url → 404；/health 200；/cmd/* 仍在） ----
"$BIN" serve --port 18897 >/dev/null 2>&1 &
SERVE_PID=$!
for i in $(seq 1 30); do curl -s -o /dev/null --max-time 1 http://127.0.0.1:18897/health && break; sleep 0.2; done
eq "旧 POST /open → 404" "$(curl -s -o /dev/null -w '%{http_code}' --max-time 3 -X POST -H 'content-type: application/json' -d '{"url":"about:blank"}' http://127.0.0.1:18897/open)" "404"
eq "旧 GET /title → 404" "$(curl -s -o /dev/null -w '%{http_code}' --max-time 3 http://127.0.0.1:18897/title)" "404"
eq "旧 GET /url → 404" "$(curl -s -o /dev/null -w '%{http_code}' --max-time 3 http://127.0.0.1:18897/url)" "404"
eq "/health 仍 200" "$(curl -s -o /dev/null -w '%{http_code}' --max-time 3 http://127.0.0.1:18897/health)" "200"
CMDU="$(curl -s --max-time 10 -X POST -H 'content-type: application/json' -d '{"space":"v11","op":{"op":"url"}}' http://127.0.0.1:18897/cmd/url 2>/dev/null)"
eq "/cmd/{op} 仍可用（cmd/url ok）" "$(printf '%s' "$CMDU" | jget "d['ok']")" "True"
stop_serve_18897

# ---- 3) tabs 非 --json 收口 run_op（Chromium 上正常返回） ----
P="data:text/html,<title>TabsFix</title><h1>TF</h1><button id='go'>Go</button>"
"$BIN" --space v11 --headless open "$P" >/dev/null 2>&1
T="$("$BIN" --space v11 tabs 2>/dev/null)"
has "tabs 非 --json 输出含标签页标题/URL" "$T" "TabsFix"

# ---- 4) Wave 2 契约回归：--help-json / 分组命令 / flow run - / stale_ref / slim MCP ----
HJ="$("$BIN" --help-json 2>/dev/null)"
eq "--help-json ok" "$(printf '%s' "$HJ" | jget "d['ok']")" "True"
eq "--help-json root name" "$(printf '%s' "$HJ" | jget "d['command']['name']")" "reticle"
eq "--help-json 含分组 observe & assert" "$(printf '%s' "$HJ" | jget "1 if {'observe','assert'}.issubset({c['name'] for c in d['command']['subcommands']}) else 0")" "1"
eq "--help-json 隐藏旧别名 spaces/network/assert-text/script/profile" "$(printf '%s' "$HJ" | jget "1 if {'spaces','network','assert-text','script','profile'}.isdisjoint({c['name'] for c in d['command']['subcommands']}) else 0")" "1"
SHJ="$("$BIN" snapshot --help-json 2>/dev/null)"
eq "子命令 --help-json 返回 snapshot" "$(printf '%s' "$SHJ" | jget "d['command']['name']")" "snapshot"
SHJ2="$("$BIN" --space v11 snapshot --help-json 2>/dev/null)"
eq "带 --space 前缀的 --help-json 仍返回 snapshot" "$(printf '%s' "$SHJ2" | jget "d['command']['name']")" "snapshot"
"$BIN" bogus-subcmd --help-json >/dev/null 2>&1; eq "未知子命令 --help-json → rc2" "$?" "2"

# SSRF 防护：tab new 私网 URL 同样被 --block-private-network 拦截（退出码 5）
"$BIN" --space v11 --block-private-network tab new "http://127.0.0.1:9/" >/dev/null 2>&1
eq "tab new 私网 URL 被 --block-private-network 拦截 (rc5)" "$?" "5"

# 分组命令：observe & assert
OBS="$("$BIN" --space v11 --json observe network 2>/dev/null)"
eq "observe network --json ok" "$(printf '%s' "$OBS" | jget "d['ok']")" "True"
"$BIN" --space v11 assert text --text TF >/dev/null 2>&1; eq "assert text 分组命令 rc0" "$?" "0"
"$BIN" --space v11 assert url --contains TabsFix >/dev/null 2>&1; eq "assert url 分组命令 rc0" "$?" "0"
"$BIN" --space v11 assert selector h1 --state visible >/dev/null 2>&1; eq "assert selector 分组命令 rc0" "$?" "0"

# flow run - 直接跑 stdin 裸 op 数组
FR="$(printf '[{"op":"evaluate","expression":"6*7"}]' | "$BIN" --space v11 --json flow run - 2>/dev/null)"
eq "flow run - 裸 op 数组 ok" "$(printf '%s' "$FR" | jget "d['ok']")" "True"
eq "flow run - passed=1" "$(printf '%s' "$FR" | jget "d['passed']")" "1"

# stale_ref 机器错误码
REF="$("$BIN" --space v11 --json snapshot 2>/dev/null | jget "[n['ref'] for n in d['nodes'] if n.get('name')=='Go'][0]")"
"$BIN" --space v11 open "data:text/html,<title>Page2</title><h1>P2</h1>" >/dev/null 2>&1
STALE="$("$BIN" --space v11 --json click "$REF" 2>/dev/null)"; SRC=$?
eq "stale ref 退出码 4" "$SRC" "4"
eq "stale ref 机器码 code=stale_ref" "$(printf '%s' "$STALE" | jget "d.get('code')")" "stale_ref"

"$BIN" --space v11 space close v11 >/dev/null 2>&1 || true

echo ""
echo "v011: $pass passed, $fail failed"
[ "$fail" -eq 0 ]
