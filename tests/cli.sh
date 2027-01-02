#!/usr/bin/env bash
# cli.sh — 0.6.0 CLI「第一英里」与 doctor 验收
set -u
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
BIN="${RETICLE_BIN:-$ROOT/target/release/reticle.exe}"
WORK="$(mktemp -d 2>/dev/null || echo /tmp/cli.$$)"
export RETICLE_HOME="$(cygpath -m "$WORK/home" 2>/dev/null || echo "$WORK/home")"
mkdir -p "$RETICLE_HOME"
pass=0; fail=0
ok()  { pass=$((pass + 1)); echo "PASS  $1"; }
bad() { fail=$((fail + 1)); echo "FAIL  $1"; }
has() { if printf '%s' "$2" | grep -qF -- "$3"; then ok "$1"; else bad "$1 — missing: $3"; fi; }
no()  { if printf '%s' "$2" | grep -qF -- "$3"; then bad "$1 — unexpected: $3"; else ok "$1"; fi; }
eq()  { if [ "$2" = "$3" ]; then ok "$1 ($2)"; else bad "$1 — want '$3' got '$2'"; fi; }
cleanup() { rm -rf "$WORK"; }
trap cleanup EXIT
ansi_count() { PYTHONIOENCODING=utf-8 python -c "import sys;print(sys.stdin.buffer.read().count(b''))"; }

# ---- 零 ANSI 铁律：--json / 管道 / NO_COLOR ----
eq "ANSI: --json 零转义" "$(printf '%s' "$("$BIN" --json doctor 2>&1)" | ansi_count)" "0"
eq "ANSI: 非 TTY 管道零转义" "$(printf '%s' "$("$BIN" doctor 2>&1 | cat)" | ansi_count)" "0"
eq "ANSI: NO_COLOR 压过 FORCE_COLOR" "$(printf '%s' "$(RETICLE_FORCE_COLOR=1 NO_COLOR=1 "$BIN" doctor 2>&1)" | ansi_count)" "0"
FORCED="$(env -u NO_COLOR TERM=xterm-256color RETICLE_FORCE_COLOR=1 "$BIN" doctor 2>&1)"
if [ "$(printf '%s' "$FORCED" | ansi_count)" -gt 0 ]; then ok "ANSI: FORCE_COLOR 下 TTY 配色生效"; else bad "ANSI: FORCE_COLOR 没上色"; fi
has "ANSI: 精密体检表头" "$FORCED" "内核"
SPACES_FORCED="$(RETICLE_FORCE_COLOR=1 "$BIN" spaces 2>&1)"
has "space list 精密表头" "$SPACES_FORCED" "SPACES"

HELP="$("$BIN" --help 2>&1)"
has "--help 带一句话定位" "$HELP" "专供 AI agent 使用的浏览器外壳"
has "--help 带英文副标题" "$HELP" "The browser an agent can aim"
no  "--help 不再出现 reticle.exe" "$HELP" "reticle.exe"
has "--help 有「全局参数」分组" "$HELP" "全局参数"

# --approve 裸写：两种顺序都要解析成功（这里用空目标触发 bad_arg=2，而不是 clap 的 usage 错误）
for args in "--approve click" "click --approve" "--approve gui click" "--approve=true click"; do
  OUT="$("$BIN" $args --json 2>&1)"; RC=$?
  eq "approve 解析: reticle $args (rc)" "$RC" "2"
  no  "approve 解析: reticle $args (clap 没把 --approve 当未知参数)" "$OUT" "unexpected argument"
  if printf '%s' "$OUT" | grep -qE '<TARGET>|目标不能为空'; then
    ok "approve 解析: reticle $args (缺目标有明确提示)"
  else
    bad "approve 解析: reticle $args (缺目标提示缺失): $OUT"
  fi
done

# 默认 stderr 安静
ERR="$("$BIN" --version 2>&1 >/dev/null)"
eq "--version 默认 stderr 为空" "$ERR" ""

# doctor
DOC="$("$BIN" doctor 2>&1)"
case "$DOC" in *"全部通过"*|*"通过（"*|*"存在失败项"*) ok "doctor 三档结论";; *) bad "doctor 结论格式: $(printf '%s' "$DOC" | tail -1)";; esac
DJ="$("$BIN" --json doctor 2>&1)"
for key in status warn_count fail_count conclusion; do
  if printf '%s' "$DJ" | grep -q "\"$key\""; then ok "doctor --json 有 $key"; else bad "doctor --json 缺 $key"; fi
done

# space reap：默认表格 / --json JSONL
"$BIN" --space cli1 --headless open about:blank >/dev/null 2>&1
TBL="$("$BIN" space reap --once 2>&1)"
has "reap 默认是可读表格（ACTION 表头）" "$TBL" "ACTION"
has "reap 表格有 IDLE_MS 列" "$TBL" "IDLE_MS"
JS="$("$BIN" --json space reap --once 2>&1)"
has "reap --json 输出 JSONL" "$JS" '{"reap":'
"$BIN" --space cli1 space close cli1 >/dev/null 2>&1

# mcp --list 接入指引
ML="$("$BIN" mcp --list 2>&1 | tail -4)"
has "mcp --list 有接入指引" "$ML" "接入："
has "mcp --list 有档位说明" "$ML" "档位："

# 错误建议（human + json）
EO="$("$BIN" --space nope click '' 2>&1 >/dev/null)"; RC=$?
eq "坏参数退出码" "$RC" "2"
has "错误输出有「建议:」" "$EO" "建议:"
EJ="$("$BIN" --space nope --json click '' 2>&1)"
has "错误 JSON 有 advice" "$EJ" '"advice"'

# install.ps1 / README
has "install.ps1 结尾跑 doctor" "$(cat "$ROOT/install.ps1")" "reticle.exe') doctor"
has "README 有排查速查表" "$(cat "$ROOT/README.md")" "Troubleshooting quick table"
has "README.zh-CN 有排查速查表" "$(cat "$ROOT/README.zh-CN.md")" "常见排查速查表"

echo

# Wave A：负数参数（allow_hyphen_values）与 space close --json
"$BIN" --space cli1 --headless open about:blank >/dev/null 2>&1
"$BIN" --space cli1 --json scroll -300 >/dev/null 2>&1; RC=$?
eq "scroll -300 接受负号像素 rc" "$RC" "0"
EV="$("$BIN" --space cli1 --json evaluate "-1 + 2" 2>/dev/null)"
has "evaluate -1+2 接受前导负号" "$EV" '"value":1'
CJ="$("$BIN" --json space close cli1 2>&1)"; RC=$?
has "space close --json 输出结构化 JSON" "$CJ" '"ok":true'
has "space close --json 含 space 字段" "$CJ" '"space":"cli1"'

echo "cli: $pass passed, $fail failed"
[ "$fail" = 0 ]
