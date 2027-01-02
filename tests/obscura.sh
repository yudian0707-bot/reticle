#!/usr/bin/env bash
# obscura.sh — 0.10.0 Wave 1：双引擎底座（Chromium + Obscura）+ auto 回退 + reticle engine
#   真机跑（本机装了 obscura.exe 时）；未装时优雅 skip。
set -u
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
BIN="${RETICLE_BIN:-$ROOT/target/release/reticle.exe}"
REAL_OB="${OBSCURA_EXE:-$LOCALAPPDATA/reticle/engines/obscura/obscura.exe}"
WORK="$(mktemp -d 2>/dev/null || echo /tmp/reticle-obscura.$$)"
pass=0; fail=0
ok()  { pass=$((pass + 1)); echo "PASS  $1"; }
bad() { fail=$((fail + 1)); echo "FAIL  $1"; }
eq()  { if [ "$2" = "$3" ]; then ok "$1 ($2)"; else bad "$1 — want '$3' got '$2'"; fi; }
has() { if printf '%s' "$2" | grep -qF -- "$3"; then ok "$1"; else bad "$1 — missing: $3"; fi; }
jget() { PYTHONIOENCODING=utf-8 python -c "import json,sys;d=json.load(sys.stdin);print(eval(sys.argv[1]))" "$1"; }

if [ ! -f "$REAL_OB" ]; then
  # 未安装 = 整套跳过（gate 里仍 rc0，但 0 passed / 0 failed，绝不伪装成检查通过）。
  echo "SKIP  obscura.sh — 本机未安装 Obscura（$REAL_OB），跳过真机双引擎套件"
  echo "obscura: 0 passed, 0 failed (skipped: engine not installed)"
  exit 0
fi

export RETICLE_HOME="$(cygpath -m "$WORK/home" 2>/dev/null || echo "$WORK/home")"
export RETICLE_OBSCURA="$REAL_OB"
H2="$(cygpath -m "$WORK/home2" 2>/dev/null || echo "$WORK/home2")"
mkdir -p "$RETICLE_HOME" "$H2"
HNORM="$(printf '%s' "$RETICLE_HOME" | tr '\\' '/' | tr 'A-Z' 'a-z')"

kill_serve() {
  local home="$1"
  local pid
  pid="$(PYTHONIOENCODING=utf-8 python -c "import json,os,sys;p=os.path.join(sys.argv[1],'serve.json');print(json.load(open(p,encoding='utf-8'))['pid'] if os.path.exists(p) else '')" "$home" 2>/dev/null)"
  if [ -n "$pid" ]; then taskkill //PID "$pid" //F >/dev/null 2>&1 || true; fi
}
cleanup() {
  for sp in obs flt1 auto1 fb1 r1; do "$BIN" --space "$sp" space close "$sp" >/dev/null 2>&1 || true; done
  kill_serve "$RETICLE_HOME"
  kill_serve "$H2"
  rm -rf "$WORK"
}
trap cleanup EXIT

# ---- 1) engine list / doctor ----
L="$("$BIN" --json engine list 2>/dev/null)"
eq "engine list: obscura installed" "$(printf '%s' "$L" | jget "[e['installed'] for e in d['engines'] if e['engine']=='obscura'][0]")" "True"
eq "engine list: obscura 版本非空" "$(printf '%s' "$L" | jget "1 if [e['version'] for e in d['engines'] if e['engine']=='obscura'][0] else 0")" "1"
eq "engine list: obscura caps.true_isolated_world=false" "$(printf '%s' "$L" | jget "[e['caps']['true_isolated_world'] for e in d['engines'] if e['engine']=='obscura'][0]")" "False"
DOC="$(NO_COLOR=1 "$BIN" doctor 2>&1)"
has "doctor 显示 Obscura 引擎体检行" "$DOC" "Obscura"
L2="$(env -u RETICLE_OBSCURA "$BIN" --json engine list 2>/dev/null)"
eq "隔离 RETICLE_HOME 下 obscura 未安装" "$(printf '%s' "$L2" | jget "[e['installed'] for e in d['engines'] if e['engine']=='obscura'][0]")" "False"

# ---- 2) Obscura 跨 CLI 进程持久化（auto-serve 桥） ----
URL='data:text/html,<h1>Obs</h1><button id=b onclick="this.textContent=&quot;clicked&quot;">Go</button>'
O="$("$BIN" --space obs --engine obscura --headless --json open "$URL" 2>/dev/null)"
eq "obscura open ok" "$(printf '%s' "$O" | jget "d['ok']")" "True"
eq "obscura open engine 字段=obscura" "$(printf '%s' "$O" | jget "d.get('engine')")" "obscura"
S="$("$BIN" --space obs --json snapshot -i 2>/dev/null)"
eq "跨进程 snapshot -i 页面仍在（按钮 Go）" "$(printf '%s' "$S" | jget "1 if any(n.get('name')=='Go' and n.get('role')=='button' for n in d['nodes']) else 0")" "1"
REF="$(printf '%s' "$S" | jget "[n['ref'] for n in d['nodes'] if n.get('name')=='Go'][0]")"
eq "snapshot 附带 engine=obscura" "$(printf '%s' "$S" | jget "d.get('engine')")" "obscura"
# 0.11.0 回归：非 --json 的 tabs 也经 serve 桥（以前直连另开会话，Obscura 下只能看到空白 isolate）
TABS="$("$BIN" --space obs tabs 2>/dev/null)"
has "非 --json tabs 走 serve 桥（看到 Agent 页面而非空白 isolate）" "$TABS" "data:text/html"
C="$("$BIN" --space obs --json click "@$REF" 2>/dev/null)"
eq "跨进程 click @ref ok" "$(printf '%s' "$C" | jget "d['ok']")" "True"
E="$("$BIN" --space obs --json evaluate "document.getElementById('b').textContent" 2>/dev/null)"
eq "click 生效（DOM 文本变为 clicked）" "$(printf '%s' "$E" | jget "d['value']")" "clicked"
R="$("$BIN" --space obs --json read 2>/dev/null)"
eq "obscura read 含标题" "$(printf '%s' "$R" | jget "1 if 'Obs' in d.get('markdown','') else 0")" "1"
A="$("$BIN" --space obs --json screenshot --annotate -o "$(cygpath -m "$WORK/a.png")" 2>/dev/null)"
eq "obscura screenshot --annotate 标注数≥1" "$(printf '%s' "$A" | jget "1 if d.get('count',0)>=1 else 0")" "1"
[ -s "$WORK/a.png" ] && ok "annotate PNG 落盘非空" || bad "annotate PNG 没写出来"
P="$("$BIN" --space obs --json pdf "$(cygpath -m "$WORK/o.pdf")" 2>/dev/null)"
eq "obscura pdf ok" "$(printf '%s' "$P" | jget "d['ok']")" "True"
[ -s "$WORK/o.pdf" ] && ok "PDF 落盘非空" || bad "PDF 没写出来"
SL="$("$BIN" --space obs --json space list 2>/dev/null)"
eq "space list 显示 obs=obscura" "$(printf '%s' "$SL" | jget "[s['engine'] for s in d['spaces'] if s['name']=='obs'][0]")" "obscura"

# ---- 2b) Chromium 专属 flag 被过滤（--proxy-server / --block-private-network 会让 obscura rc=2 退出） ----
FL="$("$BIN" --space flt1 --engine obscura --headless --chrome-arg=--proxy-server=http://127.0.0.1:1 --chrome-arg=--block-private-network --chrome-arg=--allow-private-network --chrome-arg=--headless=new --json open 'data:text/html,<h1>Flt</h1>' 2>/dev/null)"
eq "Chromium 专属 --chrome-arg 会被过滤（obscura 仍能启动）" "$(printf '%s' "$FL" | jget "d['ok']")" "True"
"$BIN" --space flt1 space close flt1 >/dev/null 2>&1 || true

# ---- 3) auto：新 Space 优先 Obscura ----
AU="$("$BIN" --space auto1 --engine auto --headless --json open 'data:text/html,<h1>Auto</h1>' 2>/dev/null)"
eq "auto 新 Space 选 Obscura" "$(printf '%s' "$AU" | jget "d.get('engine')")" "obscura"
"$BIN" --space auto1 space close auto1 >/dev/null 2>&1 || true

# ---- 4) auto：Obscura 启动失败 → 透明回退 Chromium ----
mkdir -p "$WORK/stub"
cp /c/Windows/System32/where.exe "$WORK/stub/obscura.exe" 2>/dev/null || cp "$(command -v where.exe 2>/dev/null || echo /c/Windows/System32/where.exe)" "$WORK/stub/obscura.exe"
FB="$("$BIN" --space fb1 --engine auto --obscura "$(cygpath -m "$WORK/stub/obscura.exe")" --headless --json open 'data:text/html,<h1>FB</h1>' 2>/dev/null)"
eq "auto 回退后 ok" "$(printf '%s' "$FB" | jget "d['ok']")" "True"
eq "auto 回退 engine=chrome" "$(printf '%s' "$FB" | jget "d.get('engine')")" "chrome"
eq "auto 回退 fallback_from=obscura" "$(printf '%s' "$FB" | jget "d.get('fallback_from')")" "obscura"
eq "回退后 Space 落盘为 chrome" "$("$BIN" --space fb1 --json space list 2>/dev/null | jget "[s['engine'] for s in d['spaces'] if s['name']=='fb1'][0]")" "chrome"
"$BIN" --space fb1 space close fb1 >/dev/null 2>&1 || true

# ---- 5) engine remove：运行中的 Obscura Space 需 --yes；关闭后进程归零 ----
"$BIN" --space obs space close obs >/dev/null 2>&1 || true
"$BIN" --space r1 --engine obscura --headless open 'data:text/html,<h1>R1</h1>' >/dev/null 2>&1
"$BIN" engine remove obscura >"$WORK/rm_no.txt" 2>&1; RC=$?
eq "remove 无 --yes 且有运行中 Space → rc2" "$RC" "2"
has "remove 无 --yes 提示 --yes" "$(cat "$WORK/rm_no.txt")" "--yes"
RM="$("$BIN" --json engine remove obscura --yes 2>/dev/null)"
eq "remove --yes 停掉 1 个 Obscura Space" "$(printf '%s' "$RM" | jget "d.get('stopped_spaces')")" "1"
[ ! -f "$RETICLE_HOME/spaces/r1.json" ] && ok "r1 state 已删除" || bad "r1 state 还在"
LEFT="$(powershell -NoProfile -Command "(Get-CimInstance Win32_Process -Filter \"Name='obscura.exe'\" | Where-Object { \$_.CommandLine -and \$_.CommandLine.ToLower().Contains('$HNORM') } | Measure-Object).Count" 2>/dev/null | tr -d '\r\n ')"
eq "space close 后本 home 的 obscura 进程归零" "$LEFT" "0"

# ---- 6) engine install obscura --url <local zip> 端到端（隔离 home2） ----
mkdir -p "$WORK/stubpack"
powershell -NoProfile -Command "Add-Type -OutputAssembly '$(cygpath -m "$WORK/stubpack/obscura.exe")' -TypeDefinition 'public class P { public static int Main(string[] a) { System.Console.WriteLine(\"obscura 0.3.0-stub\"); return 0; } }' -OutputType ConsoleApplication; Compress-Archive -Path '$(cygpath -m "$WORK/stubpack/obscura.exe")' -DestinationPath '$(cygpath -m "$WORK/stub.zip")' -Force" >/dev/null 2>&1
INST="$(env -u RETICLE_OBSCURA RETICLE_HOME="$H2" "$BIN" --json engine install obscura --url "$(cygpath -m "$WORK/stub.zip")" --version v0.3.0-stub 2>/dev/null)"
eq "engine install --url ok" "$(printf '%s' "$INST" | jget "d['ok']")" "True"
eq "engine install version=0.3.0-stub" "$(printf '%s' "$INST" | jget "d.get('version')")" "0.3.0-stub"
[ -f "$WORK/home2/engines/obscura/obscura.exe" ] && ok "隔离 home2 落盘 obscura.exe" || bad "home2 没有 obscura.exe"
IL="$(env -u RETICLE_OBSCURA RETICLE_HOME="$H2" "$BIN" --json engine list 2>/dev/null)"
eq "home2 engine list 显示已安装 0.3.0-stub" "$(printf '%s' "$IL" | jget "[e['version'] for e in d['engines'] if e['engine']=='obscura'][0]")" "0.3.0-stub"
RMO="$(env -u RETICLE_OBSCURA RETICLE_HOME="$H2" "$BIN" --json engine remove obscura --yes 2>/dev/null)"
eq "home2 remove --yes removed=True" "$(printf '%s' "$RMO" | jget "d.get('removed')")" "True"
[ ! -d "$WORK/home2/engines/obscura" ] && ok "home2 engines/obscura 目录已删" || bad "home2 engines/obscura 还在"

echo ""
echo "obscura: $pass passed, $fail failed"
[ "$fail" -eq 0 ]
