#!/usr/bin/env bash
# mcp-mrtr.sh — MRTR 审批（SEP-2322）+ Skills over MCP（SEP-2640）冒烟（HTTP，2026-07-28）
#
#   bash tests/mcp-mrtr.sh
#
# Env: RETICLE_BIN（默认 reticle）、MRTR_PORT（默认 8897）
# 覆盖：
#   skills/list & skills/get & resources/read skill://…（digest / size / frontmatter）
#   危险 click：无 elicitation 能力 → blocked（退出码 5，兼容老客户端）
#              有 elicitation 能力 → input_required + requestState → approve 重试真的点下去
#              篡改 requestState → -32602；decline → blocked 不点
#   conformance 夹具（RETICLE_MCP_TEST_FIXTURES=1）：elicitation 两轮 / tampered / capability-check / prompts/get
set -u

BIN="${RETICLE_BIN:-reticle}"
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
PORT="${MRTR_PORT:-8897}"
TOKEN="mrtr-secret-$$"
WORK="$(mktemp -d 2>/dev/null || echo /tmp/mcp-mrtr.$$)"
LOG="$WORK/server.log"
mkdir -p "$WORK"
export RETICLE_HOME="$WORK/home"
export RETICLE_MCP_TEST_FIXTURES=1

pass=0; fail=0
ok()  { pass=$((pass + 1)); echo "PASS  $1"; }
bad() { fail=$((fail + 1)); echo "FAIL  $1"; }
check() { if [ "$2" = "$3" ]; then ok "$1 ($2)"; else bad "$1 — want '$3' got '$2'"; fi; }
has()  { if printf '%s' "$2" | grep -qF -- "$3"; then ok "$1"; else bad "$1 — missing: $3"; fi; }
hasnt(){ if printf '%s' "$2" | grep -qF -- "$3"; then bad "$1 — unexpected: $3"; else ok "$1"; fi; }

cleanup() {
  for pid in $(netstat -ano 2>/dev/null | grep ":$PORT " | grep LISTENING | awk '{print $5}' | sort -u); do
    taskkill //PID "$pid" //F >/dev/null 2>&1 || true
  done
  "$BIN" --space mrtr space close mrtr >/dev/null 2>&1 || true
  rm -rf "$WORK"
}
trap cleanup EXIT

# 读 JSON 文件里的点路径（数组用下标）
jq_get() {
  PYTHONIOENCODING=utf-8 python - "$1" "$2" <<'PY'
import json, sys
with open(sys.argv[1], encoding='utf-8') as fh:
    data = json.load(fh)
for part in sys.argv[2].split('.'):
    if isinstance(data, list):
        try:
            data = data[int(part)]
        except Exception:
            data = None
    elif isinstance(data, dict):
        data = data.get(part)
    else:
        data = None
    if data is None:
        break
if data is None:
    print('')
elif isinstance(data, (dict, list)):
    print(json.dumps(data, ensure_ascii=False))
else:
    print(data)
PY
}

URL="http://127.0.0.1:$PORT/mcp"
META_NOCAP='"_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28","io.modelcontextprotocol/clientCapabilities":{}}'
META_ELICIT='"_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28","io.modelcontextprotocol/clientCapabilities":{"elicitation":{}}}'

# 发一条 JSON-RPC：$1 method，$2 Mcp-Name（可空），$3 body 文件；响应写 $WORK/resp.json
rpc() {
  local method="$1" name="$2" body="$3"
  curl -s -X POST "$URL" -H "Authorization: Bearer $TOKEN" \
    -H "MCP-Protocol-Version: 2026-07-28" -H "Mcp-Method: $method" \
    ${name:+-H "Mcp-Name: $name"} -H "content-type: application/json" \
    -d @"$body" > "$WORK/resp.json"
  cat "$WORK/resp.json"
}

cat > "$WORK/pay.html" <<'HTML'
<!DOCTYPE html>
<html lang="zh-CN"><head><meta charset="utf-8"><title>MRTR</title></head>
<body>
  <h1>MRTR</h1>
  <button id="pay" onclick="document.getElementById('out').textContent='paid'">付款</button>
  <button id="plain" onclick="document.getElementById('out').textContent='plain'">普通按钮</button>
  <div id="out"></div>
</body></html>
HTML
PAGE_URL="file:///$(cygpath -m "$WORK/pay.html" 2>/dev/null || echo "$WORK/pay.html")"

RPC_ID=1
"$BIN" --space mrtr --headless mcp --http --port "$PORT" --token "$TOKEN" >"$LOG" 2>&1 &
up=0
for _ in $(seq 1 12); do
  cat > "$WORK/req.json" <<EOF
{"jsonrpc":"2.0","id":0,"method":"server/discover","params":{$META_NOCAP}}
EOF
  code="$(curl -s -o /dev/null -w '%{http_code}' -X POST "$URL" \
    -H "Authorization: Bearer $TOKEN" -H "MCP-Protocol-Version: 2026-07-28" \
    -H "Mcp-Method: server/discover" -H "content-type: application/json" \
    -d @"$WORK/req.json" 2>/dev/null)"
  if [ "$code" = "200" ]; then up=1; break; fi
  sleep 0.5
done
if [ "$up" = "1" ]; then ok "server up on $PORT"; else bad "server did not start"; cat "$LOG"; exit 1; fi

# discover：声明了 skills 扩展，且同时声明 resources
cat > "$WORK/req.json" <<EOF
{"jsonrpc":"2.0","id":1,"method":"server/discover","params":{$META_NOCAP}}
EOF
rpc server/discover "" "$WORK/req.json" >/dev/null
BODY="$(cat "$WORK/resp.json")"
has "discover declares skills extension" "$BODY" 'io.modelcontextprotocol/skills'
has "discover keeps resources capability" "$BODY" '"resources"'

# 打开页面并拿 ref
RPC_ID=$((RPC_ID+1))
cat > "$WORK/req.json" <<EOF
{"jsonrpc":"2.0","id":$RPC_ID,"method":"tools/call","params":{"name":"open","arguments":{"url":"$PAGE_URL"},$META_NOCAP}}
EOF
rpc tools/call open "$WORK/req.json" >/dev/null
check "open ok" "$(jq_get "$WORK/resp.json" result.isError)" "False"

RPC_ID=$((RPC_ID+1))
cat > "$WORK/req.json" <<EOF
{"jsonrpc":"2.0","id":$RPC_ID,"method":"tools/call","params":{"name":"snapshot","arguments":{"format":"text"},$META_NOCAP}}
EOF
rpc tools/call snapshot "$WORK/req.json" >/dev/null
SNAP="$(jq_get "$WORK/resp.json" result.structuredContent.text)"
PAY_REF="$(printf '%s' "$SNAP" | grep -F 'button "付款"' | grep -o 'ref=[0-9]*' | head -1 | cut -d= -f2)"
PLAIN_REF="$(printf '%s' "$SNAP" | grep -F 'button "普通按钮"' | grep -o 'ref=[0-9]*' | head -1 | cut -d= -f2)"
if [ -n "$PAY_REF" ]; then ok "付款按钮有 ref ($PAY_REF)"; else bad "没解析到付款按钮 ref"; fi

# 兼容路径：客户端没声明 elicitation → 直接 blocked（退出码 5），不发 input_required
RPC_ID=$((RPC_ID+1))
cat > "$WORK/req.json" <<EOF
{"jsonrpc":"2.0","id":$RPC_ID,"method":"tools/call","params":{"name":"click","arguments":{"target":"$PAY_REF"},$META_NOCAP}}
EOF
rpc tools/call click "$WORK/req.json" >/dev/null
check "no-capability click isError" "$(jq_get "$WORK/resp.json" result.isError)" "True"
check "no-capability click exit_code" "$(jq_get "$WORK/resp.json" result.structuredContent.exit_code)" "5"
hasnt "no-capability click 不发 input_required" "$(cat "$WORK/resp.json")" 'input_required'

# 普通按钮（不危险）自动放行，不用审批
if [ -n "$PLAIN_REF" ]; then
  RPC_ID=$((RPC_ID+1))
  cat > "$WORK/req.json" <<EOF
{"jsonrpc":"2.0","id":$RPC_ID,"method":"tools/call","params":{"name":"click","arguments":{"target":"$PLAIN_REF"},$META_NOCAP}}
EOF
  rpc tools/call click "$WORK/req.json" >/dev/null
  check "safe click executes without approval" "$(jq_get "$WORK/resp.json" result.isError)" "False"
fi

# 有 elicitation 能力：第一轮回 input_required + requestState
RPC_ID=$((RPC_ID+1))
cat > "$WORK/req.json" <<EOF
{"jsonrpc":"2.0","id":$RPC_ID,"method":"tools/call","params":{"name":"click","arguments":{"target":"$PAY_REF"},$META_ELICIT}}
EOF
rpc tools/call click "$WORK/req.json" >/dev/null
BODY="$(cat "$WORK/resp.json")"
has "round1 resultType input_required" "$BODY" 'input_required'
has "round1 has approval elicitation" "$BODY" 'elicitation/create'
STATE="$(jq_get "$WORK/resp.json" result.requestState)"
if [ -n "$STATE" ]; then ok "round1 requestState present"; else bad "round1 requestState missing"; fi

# 第二轮：带 inputResponses + 原样 requestState（新的 JSON-RPC id）→ 真的点下去
RPC_ID=$((RPC_ID+1))
cat > "$WORK/req.json" <<EOF
{"jsonrpc":"2.0","id":$RPC_ID,"method":"tools/call","params":{"name":"click","arguments":{"target":"$PAY_REF"},"inputResponses":{"approval":{"action":"accept","content":{"approve":true}}},"requestState":"$STATE",$META_ELICIT}}
EOF
rpc tools/call click "$WORK/req.json" >/dev/null
check "approved click isError" "$(jq_get "$WORK/resp.json" result.isError)" "False"

RPC_ID=$((RPC_ID+1))
cat > "$WORK/req.json" <<EOF
{"jsonrpc":"2.0","id":$RPC_ID,"method":"tools/call","params":{"name":"evaluate","arguments":{"expression":"document.getElementById('out').textContent"},$META_NOCAP}}
EOF
rpc tools/call evaluate "$WORK/req.json" >/dev/null
check "approved click actually clicked" "$(jq_get "$WORK/resp.json" result.structuredContent.value)" "paid"

# 篡改 requestState → -32602，不执行
RPC_ID=$((RPC_ID+1))
cat > "$WORK/req.json" <<EOF
{"jsonrpc":"2.0","id":$RPC_ID,"method":"tools/call","params":{"name":"click","arguments":{"target":"$PAY_REF"},"inputResponses":{"approval":{"action":"accept","content":{"approve":true}}},"requestState":"${STATE}-TAMPERED",$META_ELICIT}}
EOF
curl -s -X POST "$URL" -H "Authorization: Bearer $TOKEN" -H "MCP-Protocol-Version: 2026-07-28" \
  -H "Mcp-Method: tools/call" -H "Mcp-Name: click" -H "content-type: application/json" \
  -d @"$WORK/req.json" > "$WORK/resp.json"
check "tampered state -> -32602" "$(jq_get "$WORK/resp.json" error.code)" "-32602"

# 单次 requestState 重放（上面 approve 已消费过）→ -32602，不执行
RPC_ID=$((RPC_ID+1))
cat > "$WORK/req.json" <<EOF
{"jsonrpc":"2.0","id":$RPC_ID,"method":"tools/call","params":{"name":"click","arguments":{"target":"$PAY_REF"},"inputResponses":{"approval":{"action":"accept","content":{"approve":true}}},"requestState":"$STATE",$META_ELICIT}}
EOF
rpc tools/call click "$WORK/req.json" >/dev/null
check "replayed requestState -> -32602" "$(jq_get "$WORK/resp.json" error.code)" "-32602"

# 拒绝（decline）→ blocked，不执行（jti 单次使用：这里重新取一份新的 requestState）
RPC_ID=$((RPC_ID+1))
cat > "$WORK/req.json" <<EOF
{"jsonrpc":"2.0","id":$RPC_ID,"method":"tools/call","params":{"name":"click","arguments":{"target":"$PAY_REF"},$META_ELICIT}}
EOF
rpc tools/call click "$WORK/req.json" >/dev/null
STATE2="$(jq_get "$WORK/resp.json" result.requestState)"
RPC_ID=$((RPC_ID+1))
cat > "$WORK/req.json" <<EOF
{"jsonrpc":"2.0","id":$RPC_ID,"method":"tools/call","params":{"name":"click","arguments":{"target":"$PAY_REF"},"inputResponses":{"approval":{"action":"decline"}},"requestState":"$STATE2",$META_ELICIT}}
EOF
rpc tools/call click "$WORK/req.json" >/dev/null
check "declined click isError" "$(jq_get "$WORK/resp.json" result.isError)" "True"
check "declined click exit_code" "$(jq_get "$WORK/resp.json" result.structuredContent.exit_code)" "5"

# approve:true 直接执行（不需要 MRTR）
RPC_ID=$((RPC_ID+1))
cat > "$WORK/req.json" <<EOF
{"jsonrpc":"2.0","id":$RPC_ID,"method":"tools/call","params":{"name":"click","arguments":{"target":"$PAY_REF","approve":true},$META_NOCAP}}
EOF
rpc tools/call click "$WORK/req.json" >/dev/null
check "approve:true click" "$(jq_get "$WORK/resp.json" result.isError)" "False"

# ---- Skills over MCP（SEP-2640）----
RPC_ID=$((RPC_ID+1))
cat > "$WORK/req.json" <<EOF
{"jsonrpc":"2.0","id":$RPC_ID,"method":"skills/list","params":{$META_NOCAP}}
EOF
rpc skills/list "" "$WORK/req.json" >/dev/null
BODY="$(cat "$WORK/resp.json")"
has "skills/list has manifest uri" "$BODY" 'skill://reticle/SKILL.md'
check "skills/list resultType" "$(jq_get "$WORK/resp.json" result.resultType)" "complete"
check "skills/list frontmatter.name" "$(jq_get "$WORK/resp.json" result.skills.0.frontmatter.name)" "reticle"
EXPECT_SHA="sha256:$(sha256sum "$ROOT/skills/reticle/SKILL.md" 2>/dev/null | awk '{print $1}')"
if [ -z "${EXPECT_SHA#sha256:}" ]; then
  EXPECT_SHA="sha256:$(cd "$ROOT" && sha256sum skills/reticle/SKILL.md | awk '{print $1}')"
fi
check "skills/list digest" "$(jq_get "$WORK/resp.json" result.skills.0.resources.0.digest)" "$EXPECT_SHA"
check "skills/list size" "$(jq_get "$WORK/resp.json" result.skills.0.resources.0.size)" "$(wc -c < "$ROOT/skills/reticle/SKILL.md" | tr -d ' ')"

RPC_ID=$((RPC_ID+1))
cat > "$WORK/req.json" <<EOF
{"jsonrpc":"2.0","id":$RPC_ID,"method":"skills/get","params":{"uri":"skill://reticle/SKILL.md",$META_NOCAP}}
EOF
rpc skills/get "" "$WORK/req.json" >/dev/null
check "skills/get entry uri" "$(jq_get "$WORK/resp.json" result.skill.uri)" "skill://reticle/SKILL.md"

RPC_ID=$((RPC_ID+1))
cat > "$WORK/req.json" <<EOF
{"jsonrpc":"2.0","id":$RPC_ID,"method":"skills/get","params":{"uri":"skill://nope/SKILL.md",$META_NOCAP}}
EOF
rpc skills/get "" "$WORK/req.json" >/dev/null
check "skills/get unknown -> -32602" "$(jq_get "$WORK/resp.json" error.code)" "-32602"

RPC_ID=$((RPC_ID+1))
cat > "$WORK/req.json" <<EOF
{"jsonrpc":"2.0","id":$RPC_ID,"method":"resources/read","params":{"uri":"skill://reticle/SKILL.md",$META_NOCAP}}
EOF
rpc resources/read "skill://reticle/SKILL.md" "$WORK/req.json" >/dev/null
check "resources/read manifest mime" "$(jq_get "$WORK/resp.json" result.contents.0.mimeType)" "text/markdown"
if [ -n "$(jq_get "$WORK/resp.json" result.contents.0.text)" ]; then ok "resources/read manifest text"; else bad "resources/read manifest text"; fi

# 旧 URI 仍可读（0.4.0 兼容）
RPC_ID=$((RPC_ID+1))
cat > "$WORK/req.json" <<EOF
{"jsonrpc":"2.0","id":$RPC_ID,"method":"resources/read","params":{"uri":"reticle://skill/SKILL.md",$META_NOCAP}}
EOF
rpc resources/read "reticle://skill/SKILL.md" "$WORK/req.json" >/dev/null
check "legacy resource still readable" "$(jq_get "$WORK/resp.json" result.contents.0.mimeType)" "text/markdown"

# ---- conformance 夹具：elicitation 两轮 ----
RPC_ID=$((RPC_ID+1))
cat > "$WORK/req.json" <<EOF
{"jsonrpc":"2.0","id":$RPC_ID,"method":"tools/call","params":{"name":"test_input_required_result_elicitation","arguments":{},$META_ELICIT}}
EOF
rpc tools/call test_input_required_result_elicitation "$WORK/req.json" >/dev/null
has "fixture elicitation round1 input_required" "$(cat "$WORK/resp.json")" 'input_required'
has "fixture elicitation round1 user_name" "$(cat "$WORK/resp.json")" 'user_name'

RPC_ID=$((RPC_ID+1))
cat > "$WORK/req.json" <<EOF
{"jsonrpc":"2.0","id":$RPC_ID,"method":"tools/call","params":{"name":"test_input_required_result_elicitation","arguments":{},"inputResponses":{"user_name":{"action":"accept","content":{"name":"Alice"}}},$META_ELICIT}}
EOF
rpc tools/call test_input_required_result_elicitation "$WORK/req.json" >/dev/null
check "fixture elicitation round2 text" "$(jq_get "$WORK/resp.json" result.content.0.text)" "Hello, Alice!"

# 夹具：tampered state → -32602
RPC_ID=$((RPC_ID+1))
cat > "$WORK/req.json" <<EOF
{"jsonrpc":"2.0","id":$RPC_ID,"method":"tools/call","params":{"name":"test_input_required_result_tampered_state","arguments":{},$META_ELICIT}}
EOF
rpc tools/call test_input_required_result_tampered_state "$WORK/req.json" >/dev/null
FSTATE="$(jq_get "$WORK/resp.json" result.requestState)"
if [ -n "$FSTATE" ]; then ok "fixture tampered round1 state"; else bad "fixture tampered round1 state"; fi

RPC_ID=$((RPC_ID+1))
cat > "$WORK/req.json" <<EOF
{"jsonrpc":"2.0","id":$RPC_ID,"method":"tools/call","params":{"name":"test_input_required_result_tampered_state","arguments":{},"inputResponses":{"confirm":{"action":"accept","content":{"ok":true}}},"requestState":"${FSTATE}x",$META_ELICIT}}
EOF
rpc tools/call test_input_required_result_tampered_state "$WORK/req.json" >/dev/null
check "fixture tampered -> -32602" "$(jq_get "$WORK/resp.json" error.code)" "-32602"

# 夹具：capability-check（只声明 sampling → 只能出 sampling 请求）
META_SAMPLING='"_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28","io.modelcontextprotocol/clientCapabilities":{"sampling":{}}}'
RPC_ID=$((RPC_ID+1))
cat > "$WORK/req.json" <<EOF
{"jsonrpc":"2.0","id":$RPC_ID,"method":"tools/call","params":{"name":"test_input_required_result_capabilities","arguments":{},$META_SAMPLING}}
EOF
rpc tools/call test_input_required_result_capabilities "$WORK/req.json" >/dev/null
BODY="$(cat "$WORK/resp.json")"
has "fixture capability-check samples" "$BODY" 'sampling/createMessage'
hasnt "fixture capability-check no elicitation" "$BODY" 'elicitation/create'

# 夹具：prompts/get 上的 MRTR 两轮
RPC_ID=$((RPC_ID+1))
cat > "$WORK/req.json" <<EOF
{"jsonrpc":"2.0","id":$RPC_ID,"method":"prompts/get","params":{"name":"test_input_required_result_prompt",$META_ELICIT}}
EOF
rpc prompts/get "test_input_required_result_prompt" "$WORK/req.json" >/dev/null
has "fixture prompt round1 input_required" "$(cat "$WORK/resp.json")" 'input_required'

RPC_ID=$((RPC_ID+1))
cat > "$WORK/req.json" <<EOF
{"jsonrpc":"2.0","id":$RPC_ID,"method":"prompts/get","params":{"name":"test_input_required_result_prompt","inputResponses":{"user_context":{"action":"accept","content":{"context":"test context"}}},$META_ELICIT}}
EOF
rpc prompts/get "test_input_required_result_prompt" "$WORK/req.json" >/dev/null
if [ -n "$(jq_get "$WORK/resp.json" result.messages.0.content.text)" ]; then ok "fixture prompt round2 messages"; else bad "fixture prompt round2 messages"; fi

# 夹具：validate-input（数字而不是对象 → JSON-RPC error，不是 complete）
RPC_ID=$((RPC_ID+1))
cat > "$WORK/req.json" <<EOF
{"jsonrpc":"2.0","id":$RPC_ID,"method":"tools/call","params":{"name":"test_input_required_result_elicitation","arguments":{},"inputResponses":{"user_name":12345},$META_ELICIT}}
EOF
rpc tools/call test_input_required_result_elicitation "$WORK/req.json" >/dev/null
check "fixture validate-input -> error" "$(jq_get "$WORK/resp.json" error.code)" "-32602"

# 工具表：默认 full 档 24；夹具开关打开 = 24 + 8 = 32
LIST_JSON="$("$BIN" mcp --list --json 2>/dev/null)"
WITH_FIX="$(printf '%s' "$LIST_JSON" | python -c "import sys,json;print(json.load(sys.stdin)['count'])" 2>/dev/null)"
check "tools count with fixtures" "$WITH_FIX" "32"
LIST_JSON="$(env -u RETICLE_MCP_TEST_FIXTURES "$BIN" mcp --list --json 2>/dev/null)"
WITHOUT_FIX="$(printf '%s' "$LIST_JSON" | python -c "import sys,json;print(json.load(sys.stdin)['count'])" 2>/dev/null)"
check "tools count without fixtures" "$WITHOUT_FIX" "24"

echo "mcp-mrtr summary: $pass passed, $fail failed"
[ "$fail" = 0 ]
