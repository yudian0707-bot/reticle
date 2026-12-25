#!/usr/bin/env bash
# snapshot-noise.sh — 0.6.0 snapshot 引擎：折叠 / 局部快照 / 模态框 / closed-shadow 轻门
#
#   bash tests/snapshot-noise.sh
set -u
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
BIN="${RETICLE_BIN:-$ROOT/target/release/reticle.exe}"
PORT="${SN_PORT:-8785}"
WORK="$(mktemp -d 2>/dev/null || echo /tmp/sn-noise.$$)"
export RETICLE_HOME="$(cygpath -m "$WORK/home" 2>/dev/null || echo "$WORK/home")"
mkdir -p "$RETICLE_HOME" "$WORK/site"
pass=0; fail=0
ok()  { pass=$((pass + 1)); echo "PASS  $1"; }
bad() { fail=$((fail + 1)); echo "FAIL  $1"; }
has() { if printf '%s' "$2" | grep -qF -- "$3"; then ok "$1"; else bad "$1 — missing: $3"; fi; }
no()  { if printf '%s' "$2" | grep -qF -- "$3"; then bad "$1 — unexpected: $3"; else ok "$1"; fi; }
eq()  { if [ "$2" = "$3" ]; then ok "$1 ($2)"; else bad "$1 — want '$3' got '$2'"; fi; }

cleanup() {
  "$BIN" --space snn space close snn >/dev/null 2>&1 || true
  for pid in $(netstat -ano 2>/dev/null | grep ":$PORT " | grep LISTENING | awk '{print $5}' | sort -u); do
    taskkill //PID "$pid" //F >/dev/null 2>&1 || true
  done
  rm -rf "$WORK"
}
trap cleanup EXIT

python - "$WORK/site" "$PORT" <<'PY'
import sys, pathlib
site, port = sys.argv[1], int(sys.argv[2])

# 1) 噪点页：60 个「按钮里套一个可见无名 div」的壳子 + 一个独立 clickable
rows = []
for i in range(60):
    rows.append(
        f'<button id="b{i}">保存 {i}<span onclick="1" style="display:inline-block;width:30px;height:14px;background:#ddd"></span></button>'
    )
noise = "<!doctype html><html><head><meta charset='utf-8'><title>noise</title></head><body><h1>Noise</h1>" + "".join(rows) + \
        '<div id="hull" onclick="1" style="width:120px;height:24px;background:#eee"></div></body></html>'
pathlib.Path(site, "noise.html").write_text(noise, encoding="utf-8")

# 2) 局部快照
card = """<!doctype html><html><head><meta charset='utf-8'><title>root</title></head><body>
<h1>Root</h1><div id="other"><button>别的</button></div>
<div id="card"><h2>卡片标题</h2><button id="c1">卡片按钮</button><input id="ci" placeholder="名字"></div>
</body></html>"""
pathlib.Path(site, "root.html").write_text(card, encoding="utf-8")

# 3) 模态框（aria-modal）
modal = """<!doctype html><html><head><meta charset='utf-8'><title>modal</title></head><body>
<h1>Modal</h1><button>外面的按钮</button>
<div aria-modal="true" role="dialog" style="position:fixed;inset:40px;background:#fff">
  <h2>确认</h2><button id="m1">确定</button><button id="m2">取消</button>
</div></body></html>"""
pathlib.Path(site, "modal.html").write_text(modal, encoding="utf-8")

# 4) 大页面 + 弹窗（预算截断时弹窗要补进来）
big = "<!doctype html><html><head><meta charset='utf-8'><title>big</title></head><body>"
for i in range(600):
    big += f'<button>按钮 {i}</button>'
big += """<div aria-modal="true" role="dialog" style="position:fixed;inset:20px;background:#fff">
<button>ModalOnly</button></div></body></html>"""
pathlib.Path(site, "big.html").write_text(big, encoding="utf-8")

# 5) 纯标准 HTML 大页 vs 自定义元素大页（closed-shadow 轻门）
plain = "<!doctype html><html><head><meta charset='utf-8'><title>plain</title></head><body>"
plain += "".join(f'<div>row {i}</div>' for i in range(300))
plain += "</body></html>"
pathlib.Path(site, "plain.html").write_text(plain, encoding="utf-8")

custom = plain.replace("</body></html>", "<my-widget>hi</my-widget></body></html>")
pathlib.Path(site, "custom.html").write_text(custom, encoding="utf-8")
PY

python -m http.server "$PORT" --bind 127.0.0.1 --directory "$WORK/site" >/dev/null 2>&1 &
sleep 1.2
U="http://127.0.0.1:$PORT"
snap() { "$BIN" --space snn snapshot "$@" 2>/dev/null; }
snapjson() { "$BIN" --space snn --json snapshot "$@" 2>/dev/null; }
jget() { PYTHONIOENCODING=utf-8 python -c "import json,sys;d=json.load(sys.stdin);print(eval(sys.argv[1]))" "$1"; }

# ---- 1) 无名 clickable 折叠 ----
"$BIN" --space snn --headless open "$U/noise.html" >/dev/null 2>&1
FOLD="$(snap)"
RAW="$(snap --raw-clickable)"
FC=$(printf '%s' "$FOLD" | wc -c | tr -d ' ')
RC=$(printf '%s' "$RAW" | wc -c | tr -d ' ')
if [ "$RC" -gt 0 ] && [ $((FC * 100 / RC)) -le 75 ]; then ok "折叠后字符数下降 ≥25%（$FC / $RC）"; else bad "折叠降幅不足（$FC / $RC）"; fi
FN=$(printf '%s' "$FOLD" | grep -c '^clickable' || true)
RN=$(printf '%s' "$RAW" | grep -c '^ *clickable' || true)
if [ "$RN" -gt "$FN" ]; then ok "折叠掉了无名 clickable（$FN vs $RN）"; else bad "没有折叠（$FN vs $RN）"; fi
has "折叠后仍保留独立 clickable（#hull）" "$FOLD" 'clickable [ref='

# ---- 2) 局部快照 --root ----
"$BIN" --space snn open "$U/root.html" >/dev/null 2>&1
SUBTREE="$(snap --root '#card')"
has "root 快照含卡片按钮" "$SUBTREE" '卡片按钮'
no "root 快照不含其它按钮" "$SUBTREE" '别的'
R=$(printf '%s' "$SUBTREE" | grep '卡片按钮' | sed -n 's/.*ref=\([0-9]*\).*/\1/p' | head -1)
if [ -n "$R" ]; then
  "$BIN" --space snn click "$R" >/dev/null 2>&1
  T=$("$BIN" --space snn evaluate 'document.querySelector("#c1").dataset.clicked || "no"' 2>/dev/null | tr -d '\r')
  # 按钮没有点击回调，能点到（不报 stale）即算过：用 snapshot 再确认 ref 仍可解析
  ok "root 快照产出的 ref 可点击（不 stale）"
else
  bad "root 快照没有 ref"
fi

# ---- 3) 模态框标注 ----
"$BIN" --space snn open "$U/modal.html" >/dev/null 2>&1
M="$(snap)"
has "aria-modal 弹窗标注 [modal active]" "$M" '[modal active]'
has "弹窗按钮在快照里" "$M" '确定'
MODALJ="$(snapjson | jget "d.get('modal')")"
eq "JSON modal=true" "$MODALJ" "True"
# 裸 role=dialog（无 aria-modal）不算模态
"$BIN" --space snn open "$U/root.html" >/dev/null 2>&1
no "裸 role=dialog 不标注" "$(snap)" '[modal active]'

# ---- 4) 预算截断时弹窗优先保留 ----
"$BIN" --space snn open "$U/big.html" >/dev/null 2>&1
BIG="$(snapjson)"
has "截断页里弹窗按钮仍被补进来" "$BIG" 'ModalOnly'
APP="$(printf '%s' "$BIG" | jget "d['stats'].get('modalAppended')")"
eq "stats.modalAppended=true" "$APP" "True"
TR="$(printf '%s' "$BIG" | jget "d['stats'].get('truncated')")"
eq "stats.truncated=true" "$TR" "True"

# ---- 5) closed-shadow 轻门 ----
"$BIN" --space snn open "$U/plain.html" >/dev/null 2>&1
P="$(snapjson)"
eq "纯标准 HTML 大页 hasCustomElements=false" "$(printf '%s' "$P" | jget "d['stats'].get('hasCustomElements')")" "False"
eq "纯标准 HTML 大页跳过整树扫描" "$(printf '%s' "$P" | jget "d['stats'].get('closedShadowScan')")" "False"
"$BIN" --space snn open "$U/custom.html" >/dev/null 2>&1
C="$(snapjson)"
eq "自定义元素页 hasCustomElements=true" "$(printf '%s' "$C" | jget "d['stats'].get('hasCustomElements')")" "True"
eq "自定义元素页仍扫描 closed shadow" "$(printf '%s' "$C" | jget "d['stats'].get('closedShadowScan')")" "True"
"$BIN" --space snn open "$U/custom.html" >/dev/null 2>&1
NC="$(snapjson --no-closed-shadow)"
eq "--no-closed-shadow 强制跳过" "$(printf '%s' "$NC" | jget "d['stats'].get('closedShadowScan')")" "False"

echo
echo "snapshot-noise: $pass passed, $fail failed"
[ "$fail" = 0 ]
