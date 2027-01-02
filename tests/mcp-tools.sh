#!/usr/bin/env bash
# mcp-tools.sh — 0.9.0 MCP 工具面：三档（core 20 / full 26 / +attach 27）+ 新工具
#
#   bash tests/mcp-tools.sh
set -u
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
BIN="${RETICLE_BIN:-$ROOT/target/release/reticle.exe}"
PORT="${MT_PORT:-8787}"
WORK="$(mktemp -d 2>/dev/null || echo /tmp/mcp-tools.$$)"
export RETICLE_HOME="$(cygpath -m "$WORK/home" 2>/dev/null || echo "$WORK/home")"
mkdir -p "$RETICLE_HOME" "$WORK/site"
pass=0; fail=0
ok()  { pass=$((pass + 1)); echo "PASS  $1"; }
bad() { fail=$((fail + 1)); echo "FAIL  $1"; }
eq()  { if [ "$2" = "$3" ]; then ok "$1 ($2)"; else bad "$1 — want '$3' got '$2'"; fi; }
has() { if printf '%s' "$2" | grep -qF -- "$3"; then ok "$1"; else bad "$1 — missing: $3"; fi; }

cleanup() {
  "$BIN" --space mt space close mt >/dev/null 2>&1 || true
  for pid in $(netstat -ano 2>/dev/null | grep ":$PORT " | grep LISTENING | awk '{print $5}' | sort -u); do
    taskkill //PID "$pid" //F >/dev/null 2>&1 || true
  done
  rm -rf "$WORK"
}
trap cleanup EXIT

printf '<!doctype html><html><head><meta charset="utf-8"><title>mt</title></head><body><h1>MT</h1><button id="b">按钮</button></body></html>' > "$WORK/site/mt.html"
python -m http.server "$PORT" --bind 127.0.0.1 --directory "$WORK/site" >/dev/null 2>&1 &
sleep 1.2
U="http://127.0.0.1:$PORT/mt.html"

# ---- 四档工具表（静态） ----
eq "默认 slim = 12 工具" "$("$BIN" mcp --list 2>/dev/null | sed -n 's/.*（\([0-9]*\) 个.*/\1/p' | head -1)" "12"
eq "--tools minimal = 3 工具" "$("$BIN" mcp --list --tools minimal 2>/dev/null | sed -n 's/.*（\([0-9]*\) 个.*/\1/p' | head -1)" "3"
eq "--tools core = 20 工具" "$("$BIN" mcp --list --tools core 2>/dev/null | sed -n 's/.*（\([0-9]*\) 个.*/\1/p' | head -1)" "20"
eq "--tools full = 26 工具" "$("$BIN" mcp --list --tools full 2>/dev/null | sed -n 's/.*（\([0-9]*\) 个.*/\1/p' | head -1)" "26"
eq "--tools full --allow-attach = 27 工具" "$("$BIN" mcp --list --tools full --allow-attach 2>/dev/null | sed -n 's/.*（\([0-9]*\) 个.*/\1/p' | head -1)" "27"
if "$BIN" mcp --list --tools core 2>/dev/null | grep -q '^  connect'; then bad "core 档不应有 connect"; else ok "core 档没有 connect（安全边界）"; fi
if "$BIN" mcp --list 2>/dev/null | grep -q '^  connect'; then bad "默认不应有 connect"; else ok "默认档没有 connect（需 --allow-attach）"; fi
V="$("$BIN" mcp --validate 2>&1)"
eq "--validate 全过（28 个）" "$(printf '%s' "$V" | tail -1)" "结果: 28/28 工具 schema 通过结构校验"

# ---- stdio：新工具能不能真跑 ----
python - "$BIN" "$U" "$WORK" <<'PY'
import json, os, subprocess, sys, threading, time

BIN, URL, WORK = sys.argv[1], sys.argv[2], sys.argv[3]
PASS = 0
FAIL = 0

def ok(n, extra=""):
    global PASS
    PASS += 1
    print(f"PASS  {n}" + (f" ({extra})" if extra else ""))

def bad(n, extra=""):
    global FAIL
    FAIL += 1
    print(f"FAIL  {n}" + (f" — {extra}" if extra else ""))

class Mcp:
    def __init__(self, extra=None):
        env = dict(os.environ)
        env["RETICLE_HOME"] = os.path.join(WORK, "home")
        args = [BIN, "mcp", "--space", "mt"]
        if extra:
            args += extra
        self.proc = subprocess.Popen(args, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                     stderr=subprocess.DEVNULL, text=True, encoding="utf-8", bufsize=1, env=env)
        self.cv = threading.Condition()
        self.res = {}
        self.n = 0
        threading.Thread(target=self._reader, daemon=True).start()

    def _reader(self):
        for line in self.proc.stdout:
            line = line.strip()
            if not line:
                continue
            try:
                m = json.loads(line)
            except Exception:
                continue
            with self.cv:
                self.res.setdefault(str(m.get("id")), []).append(m)
                self.cv.notify_all()

    def send(self, obj):
        self.proc.stdin.write(json.dumps(obj, ensure_ascii=False) + "\n")
        self.proc.stdin.flush()

    def wait(self, rid, timeout=30):
        end = time.time() + timeout
        with self.cv:
            while str(rid) not in self.res:
                left = end - time.time()
                if left <= 0:
                    raise TimeoutError(str(rid))
                self.cv.wait(left)
            return self.res.pop(str(rid))[0]

    def call(self, name, args=None, timeout=60):
        self.n += 1
        rid = self.n
        self.send({"jsonrpc": "2.0", "id": rid, "method": "tools/call",
                   "params": {"name": name, "arguments": args or {}}})
        return self.wait(rid, timeout)

    def close(self):
        try:
            self.proc.terminate()
            self.proc.wait(timeout=5)
        except Exception:
            pass

def body(resp):
    try:
        return json.loads(resp["result"]["content"][0]["text"])
    except Exception:
        return {}

m = Mcp(["--tools", "full"])
try:
    m.send({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {"protocolVersion": "2026-07-28"}})
    m.wait(0)
    m.n = 10
    m.send({"jsonrpc": "2.0", "id": 10, "method": "tools/list"})
    lst = m.wait(10)
    tools_list = lst["result"]["tools"]
    names = [t["name"] for t in tools_list]
    if len(names) == 26 and "emulate" in names and "tab" in names and "observe_query" in names and "webmcp" in names and "highlight" in names and "read" in names:
        ok("stdio tools/list = 26（含 tab/observe_query/webmcp/highlight/read/emulate）", str(len(names)))
    else:
        bad("stdio tools/list 26", f"len={len(names)}")
    byname = {t["name"]: t for t in tools_list}
    if (
        byname["webmcp"]["annotations"]["readOnlyHint"] is False
        and byname["observe_query"]["annotations"]["readOnlyHint"] is True
        and byname["observe_query"]["annotations"]["destructiveHint"] is False
        and byname["highlight"]["annotations"]["readOnlyHint"] is True
    ):
        ok("webmcp(readOnly=false) / observe_query & highlight(readOnly=true)")
    else:
        bad(
            "webmcp/observe_query/highlight annotations",
            f"webmcp={byname['webmcp']['annotations']} obs={byname['observe_query']['annotations']} hl={byname['highlight']['annotations']}",
        )
    sp = byname["snapshot"]["inputSchema"]["properties"]
    if all(k in sp for k in ("raw_clickable", "root", "no_closed_shadow")):
        ok("snapshot schema 含 raw_clickable/root/no_closed_shadow")
    else:
        bad("snapshot schema 字段缺失", str(sorted(sp)))
    mx = byname["highlight"]["inputSchema"]["properties"]["duration_ms"].get("maximum")
    if mx == 10000:
        ok("highlight duration_ms maximum=10000")
    else:
        bad("highlight maximum", str(mx))
    ap = json.dumps(byname["click"]["inputSchema"]["properties"]["approve"])
    if '"gui"' in ap and "boolean" in ap:
        ok("approve schema 兼容 boolean 与 gui")
    else:
        bad("approve schema", ap)

    m.call("open", {"url": URL}, 120)
    r = m.call("tab", {"action": "list"})
    b = body(r)
    if b.get("ok") and b.get("count", 0) >= 1:
        ok("tab list", f"count={b.get('count')}")
    else:
        bad("tab list", json.dumps(b, ensure_ascii=False)[:160])

    r = m.call("tab", {"action": "new", "url": "about:blank"})
    b = body(r)
    if b.get("ok") and b.get("count") == 2:
        ok("tab new", f"count={b.get('count')}")
    else:
        bad("tab new", json.dumps(b, ensure_ascii=False)[:160])

    r = m.call("tab", {"action": "close"})
    b = body(r)
    if b.get("ok") and b.get("count") == 1:
        ok("tab close", f"count={b.get('count')}")
    else:
        bad("tab close", json.dumps(b, ensure_ascii=False)[:160])

    r = m.call("observe_query", {"kind": "network", "limit": 5})
    b = body(r)
    if b.get("ok") and b.get("kind") == "network":
        ok("observe_query network", f"count={b.get('count')}")
    else:
        bad("observe_query", json.dumps(b, ensure_ascii=False)[:160])

    r = m.call("highlight", {"target": "#b", "duration_ms": 300})
    b = body(r)
    if b.get("ok"):
        ok("highlight")
    else:
        bad("highlight", json.dumps(b, ensure_ascii=False)[:160])

    r = m.call("evaluate", {"expression": "1+1", "observe": True})
    b = body(r)
    if b.get("ok") and isinstance(b.get("observe"), dict) and "network_failed" in b["observe"]:
        ok("observe:true 附带摘要", json.dumps(b["observe"]))
    else:
        bad("observe:true", json.dumps(b, ensure_ascii=False)[:200])

    r = m.call("webmcp", {"action": "list"})
    b = body(r)
    if r.get("result", {}).get("isError") or b.get("ok") is False or b.get("ok") is True:
        ok("webmcp list 可用（无 API 时给出明确错误）")
    else:
        bad("webmcp list", json.dumps(r, ensure_ascii=False)[:160])
    r = m.call("read", {})
    b = body(r)
    if b.get("ok") and "MT" in (b.get("markdown") or ""):
        ok("read 工具返回干净 Markdown", f"total={b.get('total_chars')}")
    else:
        bad("read 工具", json.dumps(b, ensure_ascii=False)[:160])

    r = m.call("snapshot", {"format": "json", "interactive": True})
    b = body(r)
    nodes = b.get("nodes") or []
    if b.get("count", 0) >= 1 and all(n.get("ref", 0) > 0 or str(n.get("role", "")).startswith("heading") for n in nodes):
        ok("snapshot interactive 只留可交互+标题", f"nodes={len(nodes)}")
    else:
        bad("snapshot interactive", json.dumps(b, ensure_ascii=False)[:160])

    shot = os.path.join(WORK, "mcp-annot.png")
    r = m.call("screenshot", {"annotate": True, "out": shot})
    b = body(r)
    if b.get("ok") and b.get("count", 0) >= 1 and isinstance(b.get("annotations"), list) and os.path.getsize(shot) > 1000:
        ok("screenshot annotate 返回 annotations + PNG", f"count={b.get('count')}")
    else:
        bad("screenshot annotate", json.dumps(b, ensure_ascii=False)[:160])

    r = m.call("click", {"target": "#b", "delta": True})
    b = body(r)
    if b.get("ok") and isinstance(b.get("delta"), dict) and "added" in b["delta"]:
        ok("click delta 返回增量对象")
    else:
        bad("click delta", json.dumps(b, ensure_ascii=False)[:160])

    r = m.call("click", {"target": "#b", "action": "hover"})
    b = body(r)
    if b.get("ok"):
        ok("click(action=hover) 正常工作")
    else:
        bad("click(action=hover)", json.dumps(b, ensure_ascii=False)[:160])

    r = m.call("click", {"target": "#b", "action": "dblclick"})
    b = body(r)
    if b.get("ok"):
        ok("click(action=dblclick) 正常工作")
    else:
        bad("click(action=dblclick)", json.dumps(b, ensure_ascii=False)[:160])

finally:
    m.close()

slim = Mcp()
try:
    slim.send({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {"protocolVersion": "2026-07-28"}})
    slim.wait(0)
    slim.n = 5
    slim.send({"jsonrpc": "2.0", "id": 5, "method": "tools/list"})
    lst = slim.wait(5)
    tools_list = lst["result"]["tools"]
    names = [t["name"] for t in tools_list]
    chars = len(json.dumps(tools_list, ensure_ascii=False))
    if len(names) == 12 and chars < 7500:
        ok("默认 slim 档 12 工具且 schema 瘦身达标", f"chars={chars}")
    else:
        bad("slim 档校验", f"len={len(names)} chars={chars}")
    r = slim.call("observe_query", {"kind": "network"})
    if r.get("result", {}).get("isError"):
        ok("slim 档拒绝调用 observe_query")
    else:
        bad("slim 档应拒绝 observe_query", json.dumps(r, ensure_ascii=False)[:160])
finally:
    slim.close()

mini = Mcp(["--tools", "minimal"])
try:
    mini.send({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {"protocolVersion": "2026-07-28"}})
    mini.wait(0)
    mini.n = 5
    mini.send({"jsonrpc": "2.0", "id": 5, "method": "tools/list"})
    lst = mini.wait(5)
    tools_list = lst["result"]["tools"]
    names = [t["name"] for t in tools_list]
    chars = len(json.dumps(tools_list, ensure_ascii=False))
    if names == ["run", "snapshot", "read"] and chars < 2400:
        ok("minimal 档 3 工具（run/snapshot/read）且极低 token 税", f"chars={chars}")
    else:
        bad("minimal 档校验", f"names={names} chars={chars}")
    r = mini.call("run", {"op": "evaluate", "expression": "6*7"})
    b = body(r)
    if b.get("ok") and b.get("value") == 42:
        ok("minimal run 单 op 执行成功")
    else:
        bad("minimal run 单 op", json.dumps(b, ensure_ascii=False)[:160])
    r = mini.call("run", {"ops": [{"op": "evaluate", "expression": "2+3"}]})
    b = body(r)
    if b.get("ok") and b.get("count") == 1:
        ok("minimal run 批量 ops 执行成功")
    else:
        bad("minimal run 批量 ops", json.dumps(b, ensure_ascii=False)[:160])
    r = mini.call("click", {"target": "#b"})
    if r.get("result", {}).get("isError"):
        ok("minimal 档拒绝直接调用 click")
    else:
        bad("minimal 档应拒绝 click", json.dumps(r, ensure_ascii=False)[:160])
finally:
    mini.close()

core = Mcp(["--tools", "core"])
try:
    core.send({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {"protocolVersion": "2026-07-28"}})
    core.wait(0)
    core.n = 5
    core.send({"jsonrpc": "2.0", "id": 5, "method": "tools/list"})
    lst = core.wait(5)
    names = [t["name"] for t in lst["result"]["tools"]]
    if len(names) == 20 and "tab" not in names:
        ok("core 档 tools/list = 20（无 tab）", str(len(names)))
    else:
        bad("core 档 20", f"len={len(names)}")
    for tname in ("tab", "highlight", "observe_query", "webmcp"):
        r = core.call(tname, {})
        if r.get("result", {}).get("isError") or r.get("error"):
            ok(f"core 档拒绝调用 {tname}（ToolsTier 闸门）")
        else:
            bad(f"core 档应拒绝 {tname}", json.dumps(r, ensure_ascii=False)[:160])
finally:
    core.close()

print(f"\nmcp-tools: {PASS} passed, {FAIL} failed")
sys.exit(0 if FAIL == 0 else 1)
PY
