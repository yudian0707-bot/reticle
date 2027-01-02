#!/usr/bin/env bash
# mcp-latency.sh — v0.5.1 A 支线硬指标（会话池 / 并发 / iframe / dialog）
#
#   bash tests/mcp-latency.sh
#
# 覆盖 4 条：
#   1) 同一 MCP stdio 会话连调 20 次 title / evaluate，p50 ≤ 15 ms（会话池复用连接）
#   2) 并发 wait_for(3s) + spaces：spaces < 200 ms 返回；notifications/cancelled → -32800
#   3) MCP snapshot + click 命中 iframe/OOPIF 内 ref（frame_refs 分发）
#   4) serve 下页面弹 confirm() 时并发 dialog accept < 500 ms（弹框快通道不抢会话锁）
set -u
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
BIN="${RETICLE_BIN:-$ROOT/target/release/reticle.exe}"
PORT="${MCP_LAT_PORT:-18792}"
SERVE_PORT="${MCP_LAT_SERVE_PORT:-18793}"
WORK="$(mktemp -d 2>/dev/null || echo /tmp/mcp-latency.$$)"
export RETICLE_HOME="$(cygpath -m "$WORK/home" 2>/dev/null || echo "$WORK/home")"
mkdir -p "$RETICLE_HOME" "$WORK/site"

cleanup() {
  for s in latml dlgml; do "$BIN" --space "$s" space close "$s" >/dev/null 2>&1 || true; done
  for pid in $(netstat -ano 2>/dev/null | grep -E ":($PORT|$SERVE_PORT) " | grep LISTENING | awk '{print $5}' | sort -u); do
    taskkill //PID "$pid" //F >/dev/null 2>&1 || true
  done
  rm -rf "$WORK"
}
trap cleanup EXIT

python - "$BIN" "$PORT" "$SERVE_PORT" "$WORK" <<'PY'
import json, os, re, statistics, subprocess, sys, threading, time, urllib.request
from http.server import ThreadingHTTPServer, SimpleHTTPRequestHandler

BIN, PORT, SERVE_PORT, WORK = sys.argv[1], int(sys.argv[2]), int(sys.argv[3]), sys.argv[4]
SITE = os.path.join(WORK, "site")
PASS = 0
FAIL = 0

def ok(name, extra=""):
    global PASS
    PASS += 1
    print(f"PASS  {name}{(' (' + extra + ')') if extra else ''}")

def bad(name, extra=""):
    global FAIL
    FAIL += 1
    print(f"FAIL  {name}{(' — ' + extra) if extra else ''}")

# ---------- fixtures ----------
INDEX = """<!doctype html><html><head><meta charset="utf-8"><title>lat</title></head><body>
<h1>latency fixture</h1>
<button id="plain">普通按钮</button>
</body></html>"""

FRAMES = """<!doctype html><html><head><meta charset="utf-8"><title>frames</title></head><body>
<iframe id="f1" srcdoc='<button id="b1">按钮甲</button><script>document.getElementById("b1").addEventListener("click", function(){ document.body.dataset.hit="1"; });</script>'></iframe>
<iframe id="f2" srcdoc='<button id="b2">按钮乙</button><script>document.getElementById("b2").addEventListener("click", function(){ document.body.dataset.hit="2"; });</script>'></iframe>
<iframe id="f3" src="http://localhost:%d/sub.html"></iframe>
<script>
window.hits = function () {
  var out = [];
  for (var i = 0; i < window.frames.length; i++) {
    try { out.push(window.frames[i].document.body.dataset.hit || ""); }
    catch (e) { out.push("x"); }
  }
  return out.join(",");
};
</script></body></html>""" % PORT

SUB = """<!doctype html><html><head><meta charset="utf-8"><title>sub</title></head><body>
<button id="b3">按钮丙</button>
<script>document.getElementById("b3").addEventListener("click", function () {
  document.body.dataset.hit = "3";
  document.getElementById("b3").textContent = "按钮丙已点";
});</script></body></html>"""

CONFIRM = """<!doctype html><html><head><meta charset="utf-8"><title>dlg</title></head><body>
<button id="btn" onclick="confirm('继续吗？')">确认框</button>
</body></html>"""

for name, body in [("index.html", INDEX), ("frames.html", FRAMES), ("sub.html", SUB), ("confirm.html", CONFIRM)]:
    with open(os.path.join(SITE, name), "w", encoding="utf-8") as f:
        f.write(body)

class Quiet(SimpleHTTPRequestHandler):
    def log_message(self, *a):
        pass

httpd = ThreadingHTTPServer(("127.0.0.1", PORT), lambda *a, **k: Quiet(*a, directory=SITE, **k))
threading.Thread(target=httpd.serve_forever, daemon=True).start()
BASE = f"http://127.0.0.1:{PORT}"

# ---------- MCP stdio client ----------
class Mcp:
    def __init__(self, space):
        env = dict(os.environ)
        env["RETICLE_HOME"] = os.path.join(WORK, "home")
        self.proc = subprocess.Popen(
            [BIN, "mcp", "--space", space, "--tools", "full"],
            stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
            text=True, encoding="utf-8", bufsize=1, env=env,
        )
        self.cv = threading.Condition()
        self.responses = {}
        self.next_id = 1
        threading.Thread(target=self._reader, daemon=True).start()

    def _reader(self):
        for line in self.proc.stdout:
            line = line.strip()
            if not line:
                continue
            try:
                msg = json.loads(line)
            except Exception:
                continue
            key = str(msg.get("id"))
            with self.cv:
                self.responses.setdefault(key, []).append(msg)
                self.cv.notify_all()

    def send(self, obj):
        self.proc.stdin.write(json.dumps(obj, ensure_ascii=False) + "\n")
        self.proc.stdin.flush()

    def wait(self, rid, timeout=30.0):
        key = str(rid)
        deadline = time.time() + timeout
        with self.cv:
            while key not in self.responses:
                left = deadline - time.time()
                if left <= 0:
                    raise TimeoutError(f"MCP response {rid} timeout")
                self.cv.wait(left)
            return self.responses[key].pop(0)

    def call(self, name, args=None, timeout=30.0):
        rid = self.next_id
        self.next_id += 1
        t0 = time.perf_counter()
        self.send({"jsonrpc": "2.0", "id": rid, "method": "tools/call",
                   "params": {"name": name, "arguments": args or {}}})
        resp = self.wait(rid, timeout)
        return (time.perf_counter() - t0) * 1000.0, resp

    def close(self):
        try:
            self.proc.terminate()
            self.proc.wait(timeout=5)
        except Exception:
            pass

def payload(resp):
    try:
        return json.loads(resp["result"]["content"][0]["text"])
    except Exception:
        return {}

def p50(samples):
    return statistics.median(samples)

def post(op, space, token=None):
    body = json.dumps({"space": space, "op": op}).encode("utf-8")
    req = urllib.request.Request(
        f"http://127.0.0.1:{SERVE_PORT}/cmd/{op['op']}", data=body,
        headers={"content-type": "application/json"},
        method="POST",
    )
    if token:
        req.add_header("authorization", f"Bearer {token}")
    with urllib.request.urlopen(req, timeout=30) as r:
        return r.status, json.loads(r.read().decode("utf-8"))

mcp = None
serve = None
try:
    mcp = Mcp("latml")
    mcp.send({"jsonrpc": "2.0", "id": 0, "method": "initialize",
              "params": {"protocolVersion": "2026-07-28"}})
    mcp.wait(0)
    ok("stdio initialize")

    ms, resp = mcp.call("open", {"url": f"{BASE}/index.html"}, timeout=120)
    ok("open 预热（首个调用会拉起内核）", f"{ms:.0f} ms")

    titles = []
    for _ in range(20):
        ms, resp = mcp.call("title")
        titles.append(ms)
    p = p50(titles)
    ok("20x title p50", f"{p:.1f} ms") if p <= 15 else bad("title p50 ≤ 15ms", f"{p:.1f} ms")

    evals = []
    for _ in range(20):
        ms, resp = mcp.call("evaluate", {"expression": "1+1"})
        evals.append(ms)
    p = p50(evals)
    ok("20x evaluate p50", f"{p:.1f} ms") if p <= 15 else bad("evaluate p50 ≤ 15ms", f"{p:.1f} ms")

    # ---- 并发：wait_for 正在跑时 spaces 不被阻塞 ----
    slow = mcp.next_id
    mcp.next_id += 1
    mcp.send({"jsonrpc": "2.0", "id": slow, "method": "tools/call",
              "params": {"name": "wait_for", "arguments": {"selector": "#never", "timeout_ms": 3000}}})
    time.sleep(0.2)
    ms, resp = mcp.call("spaces")
    ok("并发 wait_for 时 spaces 不被阻塞", f"{ms:.1f} ms") if ms < 200 else bad("spaces < 200ms", f"{ms:.1f} ms")
    mcp.wait(slow, timeout=15)

    # ---- notifications/cancelled ----
    victim = mcp.next_id
    mcp.next_id += 1
    mcp.send({"jsonrpc": "2.0", "id": victim, "method": "tools/call",
              "params": {"name": "wait_for", "arguments": {"selector": "#never", "timeout_ms": 5000}}})
    time.sleep(0.3)
    t0 = time.perf_counter()
    mcp.send({"jsonrpc": "2.0", "method": "notifications/cancelled",
              "params": {"requestId": victim}})
    resp = mcp.wait(victim, timeout=4)
    dt = (time.perf_counter() - t0) * 1000
    code = resp.get("error", {}).get("code")
    if code == -32800 and dt < 1500:
        ok("notifications/cancelled → -32800", f"{dt:.0f} ms")
    else:
        bad("cancelled → -32800", f"code={code} dt={dt:.0f}ms")

    # ---- iframe / OOPIF ----
    ms, resp = mcp.call("open", {"url": f"{BASE}/frames.html"}, timeout=120)
    ms, resp = mcp.call("snapshot", {"format": "text"})
    text = payload(resp).get("text", "")
    r1 = re.search(r'按钮甲"\s*\[ref=(\d+)\]', text)
    r3 = re.search(r'按钮丙"\s*\[ref=(\d+)\]', text)
    if r1 and r3:
        _, resp = mcp.call("click", {"target": r1.group(1)})
        ok1 = payload(resp).get("ok") is True
        _, resp = mcp.call("click", {"target": r3.group(1)})
        ok3 = payload(resp).get("ok") is True
        _, resp = mcp.call("evaluate", {"expression": "window.hits()"})
        hits = payload(resp).get("value")
        _, resp = mcp.call("snapshot", {"format": "text"})
        text2 = payload(resp).get("text", "")
        if ok1 and ok3 and hits == "1,,x" and "按钮丙已点" in text2:
            ok("MCP click 命中 srcdoc iframe + OOPIF ref", f"hits={hits}")
        else:
            bad("iframe ref 分发", f"ok1={ok1} ok3={ok3} hits={hits} text2_has={'按钮丙已点' in text2}")
    else:
        bad("解析 iframe ref", f"r1={bool(r1)} r3={bool(r3)}")

    # ---- serve：confirm() 弹框 + dialog 快通道 ----
    env = dict(os.environ)
    env["RETICLE_HOME"] = os.path.join(WORK, "home")
    serve = subprocess.Popen(
        [BIN, "serve", "--port", str(SERVE_PORT), "--token", "lat-token"],
        env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
    )
    time.sleep(1.6)
    try:
        status, _ = post({"op": "open", "url": f"{BASE}/confirm.html"}, "dlgml", "lat-token")
        if status != 200:
            bad("serve open confirm 页", f"status={status}")
        else:
            state = {}

            def do_click():
                try:
                    state["v"] = post({"op": "click", "target": "#btn"}, "dlgml", "lat-token")
                except Exception as e:  # 弹框被 accept 后 click 可能正常返回，也可能报超时
                    state["err"] = str(e)

            th = threading.Thread(target=do_click, daemon=True)
            th.start()
            time.sleep(0.6)
            t0 = time.perf_counter()
            try:
                status, _ = post({"op": "dialog", "action": "accept"}, "dlgml", "lat-token")
                dt = (time.perf_counter() - t0) * 1000
                if status == 200 and dt < 500:
                    ok("serve dialog accept 不被会话锁阻塞", f"{dt:.0f} ms")
                else:
                    bad("dialog accept < 500ms", f"status={status} dt={dt:.0f}ms")
            except Exception as e:
                bad("dialog accept", str(e))
            th.join(timeout=15)
    finally:
        if serve is not None:
            serve.terminate()
            try:
                serve.wait(timeout=5)
            except Exception:
                pass
finally:
    if mcp is not None:
        mcp.close()
    try:
        httpd.shutdown()
    except Exception:
        pass

print(f"\nmcp-latency: {PASS} passed, {FAIL} failed")
sys.exit(0 if FAIL == 0 else 1)
PY
