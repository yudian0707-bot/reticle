#!/usr/bin/env bash
# iw-golden.sh — isolated world 迁移的字节级回归门禁
#
#   bash tests/iw-golden.sh                  # 默认用 PATH 里的 reticle
#   RETICLE_BIN=D:/…/reticle.exe bash tests/iw-golden.sh
#   bash tests/iw-golden.sh --update         # 重新生成金标（只在确认行为变更时用）
#
# 金标来源：v0.4.0 发布 exe（迁移前）在全新 RETICLE_HOME 下逐页抓的 snapshot 文本。
# 规范化只有两处：http://127.0.0.1:<PORT> → :PORT；frame=<8位 hex> → frame=<FRAME>
# （CDP frameId 的前 8 位每次浏览器会话随机）。其余逐字节比较（含 ref 号、顺序、截断）。
# 每页独立 RETICLE_HOME → 全新 Space → ref seed 固定为 1000，所以 ref 号也是确定的。
set -u
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
BIN="${RETICLE_BIN:-reticle}"
PORT="${IW_PORT:-8784}"
UPDATE=0
[ "${1:-}" = "--update" ] && UPDATE=1
FIX="$ROOT/tests/fixtures"
GOLD="$ROOT/tests/golden/isolated-world"
WORK="$(mktemp -d 2>/dev/null || echo /tmp/iw-golden.$$)"
pass=0; fail=0
ok()  { pass=$((pass + 1)); echo "PASS  $1"; }
bad() { fail=$((fail + 1)); echo "FAIL  $1"; }

cleanup() {
  for pid in $(netstat -ano 2>/dev/null | grep ":$PORT " | grep LISTENING | awk '{print $5}' | sort -u); do
    taskkill //PID "$pid" //F >/dev/null 2>&1 || true
  done
  rm -rf "$WORK"
}
trap cleanup EXIT

python -m http.server "$PORT" --bind 127.0.0.1 --directory "$FIX" >/dev/null 2>&1 &
sleep 1.2
norm() {
  sed -E -e "s#http://127\.0\.0\.1:[0-9]+#http://127.0.0.1:PORT#g" \
         -e "s/frame=[0-9A-Fa-f]{8}/frame=<FRAME>/g"
}
[ "$UPDATE" = 1 ] && mkdir -p "$GOLD"

for f in "$FIX"/iw/*.html; do
  p="$(basename "$f" .html)"
  H="$WORK/home-$p"; mkdir -p "$H"
  export RETICLE_HOME="$(cygpath -m "$H" 2>/dev/null || echo "$H")"
  "$BIN" --space iw --headless open "http://127.0.0.1:$PORT/iw/$p.html" >/dev/null 2>&1
  "$BIN" --space iw snapshot --raw-clickable 2>/dev/null | norm > "$WORK/$p.1.txt"
  "$BIN" --space iw snapshot --raw-clickable 2>/dev/null | norm > "$WORK/$p.2.txt"
  "$BIN" --space iw space close iw >/dev/null 2>&1
  if [ ! -s "$WORK/$p.1.txt" ]; then bad "$p snapshot empty (open/snapshot failed?)"; continue; fi
  if diff -q "$WORK/$p.1.txt" "$WORK/$p.2.txt" >/dev/null; then ok "$p 同一文档两次 snapshot 一致"; else bad "$p 同一文档两次 snapshot 不一致"; fi
  if [ "$UPDATE" = 1 ]; then cp "$WORK/$p.1.txt" "$GOLD/$p.txt"; ok "$p 金标已写入"; continue; fi
  if [ ! -f "$GOLD/$p.txt" ]; then bad "$p 缺金标"; continue; fi
  if diff -u "$GOLD/$p.txt" "$WORK/$p.1.txt" > "$WORK/$p.diff"; then ok "$p 字节一致"; else bad "$p 与金标不一致"; head -40 "$WORK/$p.diff"; fi
done

echo "iw-golden: $pass passed, $fail failed"
[ "$fail" = 0 ]
