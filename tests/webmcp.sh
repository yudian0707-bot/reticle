#!/usr/bin/env bash
# webmcp.sh — WebMCP 读端冒烟（list / invoke / snapshot 公告）
#
#   bash tests/webmcp.sh
#
# Env: RETICLE_BIN (default: reticle)
set -u

BIN="${RETICLE_BIN:-reticle}"
PORT="${WM_PORT:-8781}"
WORK="$(mktemp -d 2>/dev/null || echo /tmp/webmcp.$$)"
export RETICLE_HOME="$WORK/home"
SITE="$WORK/site"
mkdir -p "$SITE"

pass=0; fail=0
ok()  { pass=$((pass + 1)); echo "PASS  $1"; }
bad() { fail=$((fail + 1)); echo "FAIL  $1"; }

cleanup() {
  "$BIN" --space wmtest space close wmtest >/dev/null 2>&1 || true
  for pid in $(netstat -ano 2>/dev/null | grep ":$PORT " | grep LISTENING | awk '{print $5}' | sort -u); do
    taskkill //PID "$pid" //F >/dev/null 2>&1 || true
  done
  rm -rf "$WORK"
}
trap cleanup EXIT

cat > "$SITE/tools.html" <<'HTML'
<!doctype html><html><head><meta charset="utf-8"><title>wm</title></head><body>
<script>
(async () => {
  const mc = document.modelContext;
  if (!mc) { document.title = 'no-modelContext'; return; }
  mc.registerTool({name: "add", description: "add two numbers",
    inputSchema: {type:"object", properties:{a:{type:"number"},b:{type:"number"}}, required:["a","b"]},
    execute: async ({a,b}) => ({sum: a+b})});
  mc.registerTool({name: "shout", description: "uppercase",
    inputSchema: {type:"object", properties:{text:{type:"string"}}, required:["text"]},
    execute: async ({text}) => ({out: String(text).toUpperCase()})});
  document.title = 'tools-ready';
})();
</script></body></html>
HTML

python -m http.server "$PORT" --bind 127.0.0.1 --directory "$SITE" >/dev/null 2>&1 &
sleep 1.2

"$BIN" --space wmtest --headless --chrome-arg=--enable-features=WebMCP \
  open "http://127.0.0.1:$PORT/tools.html" >/dev/null 2>&1

out="$("$BIN" --space wmtest webmcp list 2>/dev/null)"
if printf '%s' "$out" | grep -q "add"; then ok "webmcp list sees add"; else bad "webmcp list"; fi
if printf '%s' "$out" | grep -q "shout"; then ok "webmcp list sees shout"; else bad "webmcp list shout"; fi

out="$("$BIN" --space wmtest webmcp invoke add --args '{"a":2,"b":3}' --json 2>/dev/null)"
if printf '%s' "$out" | grep -q 'sum'; then ok "webmcp invoke add"; else bad "webmcp invoke add"; fi

out="$("$BIN" --space wmtest snapshot 2>/dev/null)"
if printf '%s' "$out" | grep -q "webmcp: 2 tool(s)"; then ok "snapshot announces tools"; else bad "snapshot announcement"; fi

# 没有 modelContext 的页面：snapshot 不加公告（WebMCP 特性仍开着）
printf '<!doctype html><title>blank</title><p>blank</p>' > "$SITE/blank.html"
"$BIN" --space wmtest open "http://127.0.0.1:$PORT/blank.html" >/dev/null 2>&1
out="$("$BIN" --space wmtest snapshot 2>/dev/null)"
if printf '%s' "$out" | grep -q "webmcp:"; then bad "blank page should not announce"; else ok "blank page has no announcement"; fi

# ---- 新形态：window.toolManager + Tool 对象（source.origin + execute()）----
cat > "$SITE/tools-new.html" <<'HTML'
<!doctype html><html><head><meta charset="utf-8"><title>wm-new</title></head><body>
<script>
(async () => {
  // Chrome 160 起才有 window.toolManager；159 上用假对象模拟新形态读端。
  const tools = [
    { name: "multiply", description: "multiply two numbers",
      inputSchema: { type: "object", properties: { a: { type: "number" }, b: { type: "number" } }, required: ["a","b"] },
      source: { origin: location.origin },
      execute: async ({a,b}) => ({ product: a * b }) },
    { name: "echo", description: "returns a plain string",
      inputSchema: { type: "object", properties: { text: { type: "string" } } },
      source: { origin: location.origin },
      execute: async ({text}) => ("echo:" + text) },
    { name: "delete_all", description: "dangerous",
      inputSchema: { type: "object", properties: {} },
      source: { origin: location.origin },
      execute: async () => ({ deleted: 0 }) }
  ];
  window.toolManager = { getTools: async () => tools };
  document.title = 'tools-new-ready';
})();
</script></body></html>
HTML
"$BIN" --space wmtest open "http://127.0.0.1:$PORT/tools-new.html" >/dev/null 2>&1
out="$("$BIN" --space wmtest webmcp list 2>/dev/null)"
if printf '%s' "$out" | grep -q "multiply"; then ok "new-api list sees multiply"; else bad "new-api list"; fi
out="$("$BIN" --space wmtest webmcp invoke multiply --args '{"a":6,"b":7}' --json 2>/dev/null)"
if printf '%s' "$out" | grep -q '"product":42'; then ok "new-api invoke returns structured JSON (42)"; else bad "new-api invoke multiply: $out"; fi
out="$("$BIN" --space wmtest webmcp invoke echo --args '{"text":"hi"}' --json 2>/dev/null)"
if printf '%s' "$out" | grep -q 'echo:hi'; then ok "new-api invoke keeps plain-string result"; else bad "new-api invoke echo"; fi
out="$("$BIN" --space wmtest snapshot 2>/dev/null)"
if printf '%s' "$out" | grep -q "webmcp: 3 tool(s)"; then ok "new-api announcement counts 3"; else bad "new-api announcement"; fi

# ---- 危险词：没有 --approve 拒绝（退出码 5），带 --approve true 放行 ----
out="$("$BIN" --space wmtest webmcp invoke delete_all --args '{}' --json 2>/dev/null)"; rc=$?
if [ "$rc" = "5" ]; then ok "dangerous webmcp tool blocked without --approve (rc=5)"; else bad "dangerous tool gate (rc=$rc)"; fi
out="$("$BIN" --space wmtest webmcp invoke delete_all --args '{}' --approve true --json 2>/dev/null)"; rc=$?
if [ "$rc" = "0" ] && printf '%s' "$out" | grep -q '"deleted":0'; then ok "dangerous webmcp tool allowed with --approve true"; else bad "dangerous tool approve (rc=$rc)"; fi

echo
echo "webmcp summary: $pass passed, $fail failed"
[ "$fail" = "0" ]
