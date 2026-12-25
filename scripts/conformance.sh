#!/usr/bin/env bash
# conformance.sh — 官方 MCP conformance 0.2.0 完整复跑（含 --force）
#
#   bash scripts/conformance.sh            # 默认端口 8899
#   CONF_PORT=8900 bash scripts/conformance.sh
#
# 起一个带 conformance 夹具的 `reticle mcp --http`，跑官方套件，结果写到
# reports/conformance-latest.txt（尾部打汇总）。不进 gate.sh（依赖 npx 网络）。
set -u
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
BIN="${RETICLE_BIN:-$ROOT/target/release/reticle.exe}"
PORT="${CONF_PORT:-8899}"
LOG="$ROOT/reports/conformance-latest.txt"
mkdir -p "$ROOT/reports"
export RETICLE_MCP_TEST_FIXTURES=1

"$BIN" mcp --http --port "$PORT" >/tmp/reticle-conf-mcp.log 2>&1 &
SRV=$!
cleanup() { kill "$SRV" >/dev/null 2>&1 || true; wait "$SRV" 2>/dev/null || true; }
trap cleanup EXIT

for _ in $(seq 1 40); do
  if curl -s -o /dev/null "http://127.0.0.1:$PORT/api/state" || netstat -ano 2>/dev/null | grep -q ":$PORT .*LISTENING"; then
    break
  fi
  sleep 0.25
done

set -o pipefail
npx -y @modelcontextprotocol/conformance@0.2.0 server \
  --url "http://127.0.0.1:$PORT/mcp" \
  --spec-version 2026-07-28 \
  --force 2>&1 | tee "$LOG" | tail -6
RC=${PIPESTATUS[0]}
echo "conformance 结果: $LOG（rc=$RC）"
exit "$RC"
