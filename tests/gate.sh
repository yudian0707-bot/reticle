#!/usr/bin/env bash
# gate.sh — reticle 统一发版门禁：一条命令跑完全部验收脚本。
#
#   bash tests/gate.sh            # 全量（stress + attach + 全部）
#   bash tests/gate.sh --fast     # 跳过 stress / attach
#   RETICLE_BIN=/path/reticle.exe bash tests/gate.sh
#
# 规则：开头断言 $RETICLE_BIN --version == Cargo.toml 的 version（防跑旧 exe）；
#       全部脚本指向同一个 $RETICLE_BIN；任何一套失败 → 退出码非 0。
set -u
export LANG=C.UTF-8 LC_ALL=C.UTF-8

HERE="$(cd "$(dirname "$0")" && pwd)"
ROOT="$(cd "$HERE/.." && pwd)"
BIN="${RETICLE_BIN:-$ROOT/target/release/reticle.exe}"
FAST=0
[ "${1:-}" = "--fast" ] && FAST=1

# 0.11.0：默认 release 二进制不含 conformance 夹具/测试工具（≤600 行与瘦身铁律）。
# 门禁自建测试构建：reticle-cli 带 mcp-conformance + test-tools；GUI 单独构建（无 SQLite）。
if [ -z "${RETICLE_BIN:-}" ] && [ "${GATE_NO_BUILD:-0}" != "1" ]; then
  echo "gate: building release (cli + features, gui standalone) ..."
  ( cd "$ROOT" && cargo build --release -p reticle-cli --features mcp-conformance,test-tools && cargo build --release -p reticle-gui ) || {
    echo "GATE FAIL: cargo build 失败"
    exit 2
  }
fi

if [ ! -x "$BIN" ]; then
  echo "GATE FAIL: 找不到可执行文件 $BIN"
  exit 2
fi
BIN_WIN="$(cygpath -m "$BIN" 2>/dev/null || echo "$BIN")"

WANT="$(grep -m1 '^version' "$ROOT/Cargo.toml" | sed -E 's/.*"([^"]+)".*/\1/')"
GOT="$("$BIN" --version 2>&1 | head -1 | awk '{print $2}')"
if [ "$GOT" != "$WANT" ]; then
  echo "GATE FAIL: 二进制版本 ($GOT) != Cargo.toml ($WANT) — 先 cargo build --release"
  exit 2
fi
echo "gate: binary=$BIN_WIN version=$GOT"

if [ "$FAST" = 1 ]; then
  SUITES="iw-golden isolated-world mcp-mrtr mcp-http observe webmcp"
else
  SUITES="stress attach iw-golden isolated-world mcp-mrtr mcp-http observe webmcp"
fi

# 新增脚本自动纳入（除 gate.sh 与已知基线外，tests/*.sh 全都跑）
for f in "$HERE"/*.sh; do
  n="$(basename "$f" .sh)"
  [ "$n" = "gate" ] && continue
  case " $SUITES stress attach iw-golden isolated-world mcp-mrtr mcp-http observe webmcp " in
    *" $n "*) ;;
    *) SUITES="$SUITES $n" ;;
  esac
done

TOTAL=0; FAILED=0; FAILED_LIST=""
LOGDIR="$(mktemp -d 2>/dev/null || echo /tmp/reticle-gate.$$)"
cleanup() {
  # 只清测试残留：headless + 命令行含 reticle 的 chrome（绝不碰用户浏览器）。
  powershell -NoProfile -Command "Get-CimInstance Win32_Process | Where-Object { \$_.Name -eq 'chrome.exe' -and \$_.CommandLine -like '*--headless*' -and \$_.CommandLine -like '*reticle*' } | ForEach-Object { Stop-Process -Id \$_.ProcessId -Force -ErrorAction SilentlyContinue }" >/dev/null 2>&1 || true
  rm -rf "$LOGDIR" 2>/dev/null || true
}
trap cleanup EXIT
mkdir -p "$LOGDIR"
echo "gate: logs in $LOGDIR"
for s in $SUITES; do
  f="$HERE/$s.sh"
  if [ ! -f "$f" ]; then echo "SKIP  $s (no script)"; continue; fi
  TOTAL=$((TOTAL + 1))
  echo ""
  echo "======== $s"
  START=$(date +%s)
  RETICLE_BIN="$BIN" bash "$f" > "$LOGDIR/$s.log" 2>&1
  RC=$?
  END=$(date +%s)
  TAIL="$(tail -1 "$LOGDIR/$s.log")"
  echo "  $TAIL  [${RC} rc, $((END - START))s]"
  if [ "$RC" != 0 ]; then
    FAILED=$((FAILED + 1)); FAILED_LIST="$FAILED_LIST $s"
    echo "  --- last 15 lines ($LOGDIR/$s.log) ---"
    tail -15 "$LOGDIR/$s.log"
  fi
done
echo ""
echo "gate: $((TOTAL - FAILED))/$TOTAL suites passed"
[ "$FAILED" = 0 ] && exit 0
echo "gate: FAILED:$FAILED_LIST"
exit 1
