#!/usr/bin/env bash
# mcp-http.sh — MCP 2026-07-28 Streamable HTTP 冒烟（Git Bash on Windows）
#
#   bash tests/mcp-http.sh
#
# Env: RETICLE_BIN (default: reticle)
# 覆盖：server/discover、鉴权 401、镜像头校验 -32020、GET 405、tools/list 注解、
#       resources/read、老版 initialize 兼容。
set -u

BIN="${RETICLE_BIN:-reticle}"
PORT="${MCP_HTTP_PORT:-8898}"
TOKEN="test-secret-$$"
WORK="$(mktemp -d 2>/dev/null || echo /tmp/mcp-http.$$)"
LOG="$WORK/server.log"
mkdir -p "$WORK"

pass=0; fail=0
ok()   { pass=$((pass + 1)); echo "PASS  $1"; }
bad()  { fail=$((fail + 1)); echo "FAIL  $1"; }
check() { if [ "$2" = "$3" ]; then ok "$1 ($2)"; else bad "$1 — want $3 got $2"; fi; }

SERVER_PID=""
cleanup() {
  if [ -n "$SERVER_PID" ]; then
    kill "$SERVER_PID" >/dev/null 2>&1 || true
  fi
  if command -v taskkill >/dev/null 2>&1; then
    for pid in $(netstat -ano 2>/dev/null | grep ":$PORT " | grep LISTENING | awk '{print $5}' | sort -u); do
      taskkill //PID "$pid" //F >/dev/null 2>&1 || true
    done
  fi
  rm -rf "$WORK"
}
trap cleanup EXIT

"$BIN" mcp --http --port "$PORT" --token "$TOKEN" >"$LOG" 2>&1 &
SERVER_PID=$!
sleep 1

META='"params":{"_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28","io.modelcontextprotocol/clientCapabilities":{}}}'
URL="http://127.0.0.1:$PORT/mcp"

# 等服务起来（最多 ~5s）
up=0
for _ in $(seq 1 10); do
  code="$(curl -s -o /dev/null -w '%{http_code}' -X POST "$URL" \
    -H "Authorization: Bearer $TOKEN" -H "MCP-Protocol-Version: 2026-07-28" \
    -H "Mcp-Method: server/discover" -H "content-type: application/json" \
    -d "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"server/discover\",$META}" 2>/dev/null)"
  if [ "$code" = "200" ]; then up=1; break; fi
  sleep 0.5
done
if [ "$up" = "1" ]; then ok "server up on $PORT"; else bad "server did not start (log: $LOG)"; cat "$LOG"; exit 1; fi

echo "server.log: $LOG"

# 1) discover 带版本列表
BODY="$(curl -s -X POST "$URL" -H "Authorization: Bearer $TOKEN" \
  -H "MCP-Protocol-Version: 2026-07-28" -H "Mcp-Method: server/discover" \
  -H "content-type: application/json" \
  -d "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"server/discover\",$META}")"
if printf '%s' "$BODY" | grep -q '2026-07-28'; then ok "discover lists 2026-07-28"; else bad "discover missing version"; fi
if printf '%s' "$BODY" | grep -q '"resultType":"complete"'; then ok "discover resultType"; else bad "discover resultType"; fi

# 2) 无 token → 401
code="$(curl -s -o /dev/null -w '%{http_code}' -X POST "$URL" -H "content-type: application/json" \
  -d "{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"server/discover\",$META}")"
check "no token -> 401" "$code" "401"

# 3) 缺 Mcp-Method → 400 + -32020
BODY="$(curl -s -X POST "$URL" -H "Authorization: Bearer $TOKEN" \
  -H "MCP-Protocol-Version: 2026-07-28" -H "content-type: application/json" \
  -d "{\"jsonrpc\":\"2.0\",\"id\":3,\"method\":\"server/discover\",$META}")"
code="$(curl -s -o /dev/null -w '%{http_code}' -X POST "$URL" -H "Authorization: Bearer $TOKEN" \
  -H "MCP-Protocol-Version: 2026-07-28" -H "content-type: application/json" \
  -d "{\"jsonrpc\":\"2.0\",\"id\":3,\"method\":\"server/discover\",$META}")"
check "missing Mcp-Method -> 400" "$code" "400"
if printf '%s' "$BODY" | grep -q '\-32020'; then ok "HeaderMismatch code"; else bad "HeaderMismatch code missing"; fi

# 4) GET → 405
code="$(curl -s -o /dev/null -w '%{http_code}' "$URL")"
check "GET -> 405" "$code" "405"

# 5) tools/list：默认 slim 档 12 个工具、全部有 annotations
BODY="$(curl -s -X POST "$URL" -H "Authorization: Bearer $TOKEN" \
  -H "MCP-Protocol-Version: 2026-07-28" -H "Mcp-Method: tools/list" \
  -H "content-type: application/json" \
  -d "{\"jsonrpc\":\"2.0\",\"id\":4,\"method\":\"tools/list\",$META}")"
count="$(printf '%s' "$BODY" | grep -o '"inputSchema"' | wc -l | tr -d ' ')"
ann="$(printf '%s' "$BODY" | grep -o '"readOnlyHint"' | wc -l | tr -d ' ')"
check "tools count" "$count" "12"
check "annotations count" "$ann" "12"

# 6) resources/read
BODY="$(curl -s -X POST "$URL" -H "Authorization: Bearer $TOKEN" \
  -H "MCP-Protocol-Version: 2026-07-28" -H "Mcp-Method: resources/read" \
  -H "Mcp-Name: reticle://skill/SKILL.md" -H "content-type: application/json" \
  -d "{\"jsonrpc\":\"2.0\",\"id\":5,\"method\":\"resources/read\",\"params\":{\"uri\":\"reticle://skill/SKILL.md\",\"_meta\":{\"io.modelcontextprotocol/protocolVersion\":\"2026-07-28\",\"io.modelcontextprotocol/clientCapabilities\":{}}}}")"
if printf '%s' "$BODY" | grep -q 'text/markdown'; then ok "resources/read skill"; else bad "resources/read skill"; fi

# 7) 2026-07-28 已移除 initialize：HTTP 上必须 404（老客户端走 stdio）
code="$(curl -s -o /dev/null -w '%{http_code}' -X POST "$URL" -H "Authorization: Bearer $TOKEN" -H "content-type: application/json" \
  -d '{"jsonrpc":"2.0","id":6,"method":"initialize","params":{"protocolVersion":"2024-11-05","capabilities":{},"clientInfo":{"name":"old","version":"0"}}}')"
check "HTTP initialize removed -> 404" "$code" "404"

# 8) 缺 clientCapabilities → 400 -32602
BODY="$(curl -s -X POST "$URL" -H "Authorization: Bearer $TOKEN" \
  -H "MCP-Protocol-Version: 2026-07-28" -H "Mcp-Method: server/discover" \
  -H "content-type: application/json" \
  -d '{"jsonrpc":"2.0","id":7,"method":"server/discover","params":{"_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28"}}}')"
if printf '%s' "$BODY" | grep -q '\-32602'; then ok "missing clientCapabilities -> -32602"; else bad "missing clientCapabilities"; fi

# 9) stdio 仍保留 initialize（老宿主兼容）
BODY="$(printf '%s\n' '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2024-11-05","capabilities":{},"clientInfo":{"name":"old","version":"0"}}}' | "$BIN" mcp 2>/dev/null)"
if printf '%s' "$BODY" | grep -q '"protocolVersion":"2024-11-05"'; then ok "stdio legacy initialize"; else bad "stdio legacy initialize"; fi

# 10) prompts/list 为空但带缓存提示；templates/list 同理
BODY="$(curl -s -X POST "$URL" -H "Authorization: Bearer $TOKEN" \
  -H "MCP-Protocol-Version: 2026-07-28" -H "Mcp-Method: prompts/list" \
  -H "content-type: application/json" \
  -d "{\"jsonrpc\":\"2.0\",\"id\":8,\"method\":\"prompts/list\",$META}")"
if printf '%s' "$BODY" | grep -q '"prompts":\[\]'; then ok "prompts/list empty + hints"; else bad "prompts/list"; fi

echo

# 11) Origin 严格校验：后缀伪装 / userinfo / 非 UTF-8 → 403；合法 loopback → 放行
check "Origin localhost.evil.com -> 403" "$(curl -s -o /dev/null -w '%{http_code}' -X POST "$URL" -H "Authorization: Bearer $TOKEN" -H "Origin: http://localhost.evil.com" -H 'content-type: application/json' -d '{"jsonrpc":"2.0","id":91,"method":"ping"}')" "403"
check "Origin userinfo localhost@evil -> 403" "$(curl -s -o /dev/null -w '%{http_code}' -X POST "$URL" -H "Authorization: Bearer $TOKEN" -H "Origin: http://localhost@evil.com" -H 'content-type: application/json' -d '{"jsonrpc":"2.0","id":92,"method":"ping"}')" "403"
C_OK="$(curl -s -o /dev/null -w '%{http_code}' -X POST "$URL" -H "Authorization: Bearer $TOKEN" -H "Origin: http://localhost:3000" -H 'content-type: application/json' -d '{"jsonrpc":"2.0","id":93,"method":"ping"}')"
if [ "$C_OK" != "403" ]; then ok "Origin http://localhost:3000 放行 ($C_OK)"; else bad "Origin localhost:3000 被误拦"; fi
PYTHON_BIN=""
for cand in python3 python; do
  if command -v "$cand" >/dev/null 2>&1 && "$cand" -c "import sys" >/dev/null 2>&1; then
    PYTHON_BIN="$cand"; break
  fi
done
PYTHONIOENCODING=utf-8 "${PYTHON_BIN:-python}" - "$PORT" "$TOKEN" > "$WORK/origin_raw.out" 2>&1 <<'PY'
import socket, sys
port, token = int(sys.argv[1]), sys.argv[2]
body = b'{"jsonrpc":"2.0","id":94,"method":"ping"}'
req = (b"POST /mcp HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer " + token.encode() +
       b"\r\nOrigin: http://localhost" + bytes([0xff]) + b"\r\nContent-Type: application/json\r\nContent-Length: "
       + str(len(body)).encode() + b"\r\nConnection: close\r\n\r\n" + body)
s = socket.create_connection(("127.0.0.1", port), timeout=5)
s.sendall(req)
data = b""
while True:
    chunk = s.recv(4096)
    if not chunk:
        break
    data += chunk
s.close()
code = data.split(b" ")[1].decode()
print(code)
sys.exit(0 if code == "403" else 1)
PY
RC=$?
if [ "$RC" = "0" ]; then ok "非 UTF-8 Origin -> 403 ($(cat "$WORK/origin_raw.out"))"; else bad "非 UTF-8 Origin 未拒绝 ($(cat "$WORK/origin_raw.out"))"; fi

echo "mcp-http summary: $pass passed, $fail failed"
[ "$fail" = "0" ]
