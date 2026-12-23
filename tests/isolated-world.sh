#!/usr/bin/env bash
# isolated-world.sh — isolated world 迁移的「新行为」断言
#
#   bash tests/isolated-world.sh
#
# 与 iw-golden.sh（迁移前后逐字节对拍）互补：这里测的是迁移后必须有、迁移前做不到的性质。
# 迁移前（v0.4.0）跑这个脚本，A、B 两节应当失败，这是预期；迁移后必须全绿。
#
# 覆盖：
#   A 主世界看不到引擎：window.__ab / __abRefs / __abQuery 均 undefined
#   B 投毒页免疫：页面伪造 window.__ab 不再影响 snapshot，页面自己的对象保持原样
#   C ref seed 跨文档递增（新文档 2000 起），旧 ref 报 ref-unknown
#   D 迁移后按 ref 动作照常（fill / click）
#   E highlight（若命令已存在）：不往页面塞节点
set -u
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
BIN="${RETICLE_BIN:-reticle}"
PORT="${IW_PORT_B:-8785}"
WORK="$(mktemp -d 2>/dev/null || echo /tmp/isolated-world.$$)"
export RETICLE_HOME="$(cygpath -m "$WORK/home" 2>/dev/null || echo "$WORK/home")"
mkdir -p "$RETICLE_HOME"
pass=0; fail=0
ok()  { pass=$((pass + 1)); echo "PASS  $1"; }
bad() { fail=$((fail + 1)); echo "FAIL  $1"; }
eq()  { if [ "$2" = "$3" ]; then ok "$1 ($2)"; else bad "$1 — want '$3' got '$2'"; fi; }
has() { if printf '%s' "$2" | grep -qF -- "$3"; then ok "$1"; else bad "$1 — missing: $3"; fi; }
hasnt(){ if printf '%s' "$2" | grep -qF -- "$3"; then bad "$1 — unexpected: $3"; else ok "$1"; fi; }

cleanup() {
  for s in iw iwseed iwact; do "$BIN" --space "$s" space close "$s" >/dev/null 2>&1 || true; done
  for pid in $(netstat -ano 2>/dev/null | grep ":$PORT " | grep LISTENING | awk '{print $5}' | sort -u); do
    taskkill //PID "$pid" //F >/dev/null 2>&1 || true
  done
  rm -rf "$WORK"
}
trap cleanup EXIT

python -m http.server "$PORT" --bind 127.0.0.1 --directory "$ROOT/tests/fixtures" >/dev/null 2>&1 &
sleep 1.2
U="http://127.0.0.1:$PORT"

snap() { "$BIN" --space iw snapshot 2>/dev/null; }
ev()   { "$BIN" --space iw evaluate "$1" 2>/dev/null | tr -d '\r'; }
refof(){ printf '%s' "$1" | grep -F -- "$2" | sed -n 's/.*ref=\([0-9][0-9]*\).*/\1/p' | head -1; }

# ---- A 主世界看不到引擎 ----
"$BIN" --space iw --headless open "$U/iw/seed-a.html" >/dev/null 2>&1
S="$(snap)"
eq "A 主世界 typeof window.__ab" "$(ev 'typeof window.__ab')" "undefined"
eq "A 主世界 typeof window.__abRefs" "$(ev 'typeof window.__abRefs')" "undefined"
eq "A 主世界 typeof window.__abQuery" "$(ev 'typeof window.__abQuery')" "undefined"

# ---- B 投毒页免疫 ----
"$BIN" --space iw open "$U/iw-immunity/poison.html" >/dev/null 2>&1
S="$(snap)"
has  "B 投毒页仍能快照出页面元素" "$S" "中毒页按钮"
hasnt "B 投毒页快照不采信伪造引擎" "$S" "fake"
eq "B 页面自己的 window.__ab 没被动" "$(ev 'window.__ab.snapshot().text')" "fake"

# ---- C ref seed 跨文档递增（独立 Space：新 Space 的 seed 从 1000 起）----
SP="iwseed"
"$BIN" --space "$SP" --headless open "$U/iw/seed-a.html" >/dev/null 2>&1
S="$("$BIN" --space "$SP" snapshot 2>/dev/null)"
has "C A 页 ref 从 1000 起" "$S" "ref=1000"
"$BIN" --space "$SP" open "$U/iw/seed-b.html" >/dev/null 2>&1
S="$("$BIN" --space "$SP" snapshot 2>/dev/null)"
has  "C B 页 ref 从 2000 起" "$S" "ref=2000"
hasnt "C B 页不出现 A 页 ref=1000" "$S" "ref=1000"
OUT="$("$BIN" --space "$SP" click 1000 2>&1)"; RC=$?
if [ "$RC" != 0 ]; then ok "C 旧 ref 被拒 (rc=$RC)"; else bad "C 旧 ref 被拒 — rc=0"; fi
has "C 旧 ref 报 ref-unknown" "$OUT" "ref-unknown"

# ---- D 按 ref 动作照常（form.html，独立 Space）----
SP="iwact"
"$BIN" --space "$SP" --headless open "$U/form.html" >/dev/null 2>&1
S="$("$BIN" --space "$SP" snapshot 2>/dev/null)"
NAME_REF="$(refof "$S" 'textbox "姓名 name"')"
GO_REF="$(refof "$S" 'button "提交"')"
if [ -n "$NAME_REF" ] && [ -n "$GO_REF" ]; then
  "$BIN" --space "$SP" type "$NAME_REF" "隔离世界" >/dev/null 2>&1
  "$BIN" --space "$SP" click "$GO_REF" >/dev/null 2>&1
  OUT2="$("$BIN" --space "$SP" evaluate 'document.getElementById("out").textContent' 2>/dev/null | tr -d '\r')"
  eq "D type+click 仍生效" "$OUT2" "submitted:隔离世界:"
else
  bad "D 没解析到 ref（snapshot: $(printf '%s' "$S" | head -c 200)）"
fi

# ---- E highlight（命令存在才测）----
if "$BIN" highlight --help >/dev/null 2>&1; then
  "$BIN" --space iw open "$U/iw/seed-a.html" >/dev/null 2>&1
  S="$(snap)"; R="$(refof "$S" 'button "甲按钮"')"
  N1="$(ev 'document.querySelectorAll("*").length')"
  "$BIN" --space iw highlight "$R" >/dev/null 2>&1
  N2="$(ev 'document.querySelectorAll("*").length')"
  eq "E highlight 不往页面塞节点" "$N2" "$N1"
else
  echo "SKIP  E highlight（命令尚不存在）"
fi

echo "isolated-world: $pass passed, $fail failed"
[ "$fail" = 0 ]
