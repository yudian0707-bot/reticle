#!/usr/bin/env bash
# v010.sh — 0.10.0 Wave 2：block-trackers / SSRF / emulate / links / batch / scoop。
set -u
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
BIN="${RETICLE_BIN:-$ROOT/target/release/reticle.exe}"
WORK="$(mktemp -d 2>/dev/null || echo /tmp/reticle-v010.$$)"
export RETICLE_HOME="$(cygpath -m "$WORK/home" 2>/dev/null || echo "$WORK/home")"
mkdir -p "$RETICLE_HOME"
REAL_OB="${OBSCURA_EXE:-$LOCALAPPDATA/reticle/engines/obscura/obscura.exe}"
HAVE_OB=0; [ -f "$REAL_OB" ] && { HAVE_OB=1; export RETICLE_OBSCURA="$REAL_OB"; }
PORT="${V010_PORT:-8796}"
pass=0; fail=0
ok()  { pass=$((pass + 1)); echo "PASS  $1"; }
bad() { fail=$((fail + 1)); echo "FAIL  $1"; }
eq()  { if [ "$2" = "$3" ]; then ok "$1 ($2)"; else bad "$1 — want '$3' got '$2'"; fi; }
has() { if printf '%s' "$2" | grep -qF -- "$3"; then ok "$1"; else bad "$1 — missing: $3"; fi; }
nhas(){ if printf '%s' "$2" | grep -qF -- "$3"; then bad "$1 — found: $3"; else ok "$1"; fi; }
jget() { PYTHONIOENCODING=utf-8 python -c "import json,sys;d=json.load(sys.stdin);print(eval(sys.argv[1]))" "$1"; }

# ---- python 夹具服务器（链接 / 追踪脚本 / 302→私网 / 计数）----
cat > "$WORK/srv.py" <<'PY'
import http.server, json, sys, threading, urllib.parse
PORT = int(sys.argv[1])
LOCK = threading.Lock()
HITS = {"hit": 0, "gtag": 0, "pixel": 0}
LINKS = """<!doctype html><html><head><meta charset=utf-8><meta name=viewport content="width=device-width,initial-scale=1"><title>Links</title></head><body>
<a href="/a">A</a>
<a href="/b" rel="nofollow" title="Bee">B rel</a>
<a href="/a">A dup</a>
<a href="https://external.example/x">Ex</a>
<a href="#frag">Frag</a>
<a href="javascript:void(0)">J</a>
<div id="scope"><a href="/scoped1">S1</a><a href="/scoped2">S2</a></div>
</body></html>"""
TRACKER = """<!doctype html><html><head><meta charset=utf-8><title>Trackers</title>
<script src="/app-ok.js"></script><script src="/gtag/js?id=G-TEST"></script></head>
<body><h1>Trackers</h1><img src="/pixel.gif" width=1 height=1></body></html>"""
PAGE = '<!doctype html><html><head><meta charset=utf-8><title>{t}</title></head><body><h1>Page {t}</h1><p>{body}</p><a href="/p2">to two</a></body></html>'
class H(http.server.BaseHTTPRequestHandler):
    def log_message(self, *a): pass
    def _send(self, code, body, ctype="text/html; charset=utf-8", extra=None):
        b = body.encode("utf-8") if isinstance(body, str) else body
        self.send_response(code)
        self.send_header("Content-Type", ctype)
        self.send_header("Content-Length", str(len(b)))
        self.send_header("Access-Control-Allow-Origin", "*")
        for k, v in (extra or {}).items(): self.send_header(k, v)
        self.end_headers(); self.wfile.write(b)
    def do_GET(self):
        p = urllib.parse.urlparse(self.path).path
        if p == "/links.html": return self._send(200, LINKS)
        if p == "/tracker.html": return self._send(200, TRACKER)
        if p == "/app-ok.js": return self._send(200, "window.__appHit=1;", "application/javascript")
        if p == "/gtag/js":
            with LOCK: HITS["gtag"] += 1
            return self._send(200, "window.__trackerHit=1;", "application/javascript")
        if p == "/pixel.gif":
            with LOCK: HITS["pixel"] += 1
            return self._send(200, b"GIF89a", "image/gif")
        if p == "/p1": return self._send(200, PAGE.format(t="One", body="alpha one unique"))
        if p == "/p2": return self._send(200, PAGE.format(t="Two", body="beta two unique"))
        if p == "/p3": return self._send(200, PAGE.format(t="Three", body="gamma three unique"))
        if p == "/json": return self._send(200, json.dumps({"ok": 1}), "application/json")
        if p == "/hits": return self._send(200, json.dumps(HITS), "application/json")
        if p == "/redir-private":
            return self._send(302, "", "text/plain", {"Location": "http://127.0.0.1:%d/hit" % PORT})
        if p == "/slow":
            import time as _t; _t.sleep(3)
            return self._send(200, "<html><body>slow</body></html>")
        if p == "/hit":
            with LOCK: HITS["hit"] += 1
            return self._send(200, "hit", "text/plain")
        return self._send(404, "nf", "text/plain")
http.server.ThreadingHTTPServer(("127.0.0.1", PORT), H).serve_forever()
PY
python "$WORK/srv.py" "$PORT" >/dev/null 2>&1 &
SRV=$!
U="http://127.0.0.1:$PORT"
for i in $(seq 1 40); do curl -s --max-time 1 "$U/hits" >/dev/null 2>&1 && break; sleep 0.2; done
hits() { curl -s --max-time 2 "$U/hits" | jget "d['$1']"; }
cleanup() {
  for sp in lk tk tkob bp bpr bpf bo1 bo2 em1 fl fl2; do "$BIN" --space "$sp" space close "$sp" >/dev/null 2>&1 || true; done
  local pid
  pid="$(PYTHONIOENCODING=utf-8 python -c "import json,os,sys;p=os.path.join(sys.argv[1],'serve.json');print(json.load(open(p,encoding='utf-8'))['pid'] if os.path.exists(p) else '')" "$RETICLE_HOME" 2>/dev/null)"
  [ -n "$pid" ] && taskkill //PID "$pid" //F >/dev/null 2>&1 || true
  kill $SRV 2>/dev/null || true
  rm -rf "$WORK"
}
trap cleanup EXIT

# ============ 1) reticle links ============
"$BIN" --space lk --headless open "$U/links.html" >/dev/null 2>&1
L="$("$BIN" --space lk --json links 2>/dev/null)"
eq "links 去重后 count=6" "$(printf '%s' "$L" | jget "d['count']")" "6"
eq "links 首个 href 绝对化" "$(printf '%s' "$L" | jget "d['links'][0]['href']")" "$U/a"
eq "links 去重（/a 只出现 1 次）" "$(printf '%s' "$L" | jget "sum(1 for x in d['links'] if x['href']=='$U/a')")" "1"
eq "links external 标记" "$(printf '%s' "$L" | jget "[x['external'] for x in d['links'] if 'external.example' in x['href']][0]")" "True"
eq "links rel/title 保留" "$(printf '%s' "$L" | jget "[(x['rel'],x['title']) for x in d['links'] if x['href']=='$U/b'][0]")" "('nofollow', 'Bee')"
eq "links --root #scope count=2" "$("$BIN" --space lk --json links --root '#scope' 2>/dev/null | jget "d['count']")" "2"
eq "links --same-origin count=5" "$("$BIN" --space lk --json links --same-origin 2>/dev/null | jget "d['count']")" "5"
eq "links --limit 2 count=2" "$("$BIN" --space lk --json links --limit 2 2>/dev/null | jget "d['count']")" "2"
has "links 人类输出表头" "$("$BIN" --space lk links 2>/dev/null)" "LINKS"
"$BIN" --space lk --json links --limit 0 >/dev/null 2>&1; eq "links --limit 0 → rc2" "$?" "2"
"$BIN" --space lk space close lk >/dev/null 2>&1 || true

# ============ 2) --block-trackers（Chromium）============
O="$("$BIN" --space tk --headless --block-trackers --json open "$U/tracker.html" 2>/dev/null)"
eq "block-trackers open ok" "$(printf '%s' "$O" | jget "d['ok']")" "True"
eq "open --json 开启时附 block_trackers:true" "$(printf '%s' "$O" | jget "d.get('block_trackers')")" "True"
EV="$("$BIN" --space tk --json evaluate "JSON.stringify([typeof window.__trackerHit, window.__appHit])" 2>/dev/null | jget "d['value']")"
eq "追踪脚本被拦、同页正常脚本照跑" "$EV" '["undefined",1]'
O2="$("$BIN" --space tk --headless --json open "$U/tracker.html" 2>/dev/null)"
eq "未开时 open --json 不含 block_trackers" "$(printf '%s' "$O2" | jget "1 if 'block_trackers' in d else 0")" "0"
eq "同 Space 再次不带 flag → 拦截列表已清空" "$("$BIN" --space tk --json evaluate "window.__trackerHit" 2>/dev/null | jget "d['value']")" "1"
"$BIN" --space tk space close tk >/dev/null 2>&1 || true

# ============ 3) --block-private-network ============
for bad in "http://127.0.0.1:$PORT/p1" "http://localhost:$PORT/p1" "http://169.254.169.254/latest/meta-data/" \
           "http://[::1]:$PORT/p1" "http://[::ffff:127.0.0.1]:$PORT/p1" "file:///C:/Windows/win.ini"; do
  OUT="$("$BIN" --space bp --headless --block-private-network --json open "$bad" 2>&1)"; RC=$?
  if [ "$RC" = "5" ] && printf '%s' "$OUT" | grep -q "block-private-network"; then ok "SSRF 拦截 $bad"; else bad "SSRF 未拦 $bad (rc=$RC)"; fi
done
OUT="$("$BIN" --space bpz --headless --block-private-network --json open "http://127.0.0.1:$PORT/p1" 2>&1)"; RC=$?
[ "$RC" = "5" ] && ok "SSRF 预检在起浏览器前拒绝" || bad "SSRF 预检 rc=$RC"
if [ ! -f "$RETICLE_HOME/spaces/bpz.json" ]; then ok "被拒 URL 未新建 Space（无 bpz.json）"; else bad "被拒 URL 仍留下 Space 状态"; fi
LEFTBPZ="$(powershell -NoProfile -Command "(Get-CimInstance Win32_Process -Filter \"Name='chrome.exe'\" | Where-Object { \$_.CommandLine -like '*bpz*' } | Measure-Object).Count" 2>/dev/null | tr -cd '0-9')"
eq "被拒 URL 未起浏览器进程" "$LEFTBPZ" "0"
O="$("$BIN" --space bp --headless --block-private-network --json open about:blank 2>/dev/null)"
eq "block-private-network 放行 about:blank" "$(printf '%s' "$O" | jget "d['ok']")" "True"
eq "open 开启时附 block_private_network:true" "$(printf '%s' "$O" | jget "d.get('block_private_network')")" "True"
OUT="$("$BIN" --space bp --block-private-network --json fetch "http://127.0.0.1:$PORT/json" 2>&1)"; RC=$?
[ "$RC" = "5" ] && has "fetch 初始 URL 私网 → Policy" "$OUT" "block-private-network" || bad "fetch 初始私网未拦 rc=$RC"
"$BIN" --space bp space close bp >/dev/null 2>&1 || true

OUT="$("$BIN" --space bpr --headless --block-private-network --chrome-arg='--host-resolver-rules=MAP example.com 127.0.0.1' --json open "http://example.com:$PORT/redir-private" 2>&1)"; RC=$?
[ "$RC" = "5" ] && has "open 302→私网 导航落点复核" "$OUT" "block-private-network" || bad "open 302→私网 未拦 rc=$RC"
"$BIN" --space bpr space close bpr >/dev/null 2>&1 || true

"$BIN" --space bpf --headless --block-private-network --chrome-arg='--host-resolver-rules=MAP example.com 127.0.0.1' open "http://example.com:$PORT/links.html" >/dev/null 2>&1
F1="$("$BIN" --space bpf --block-private-network --json fetch "http://example.com:$PORT/json" 2>/dev/null)"
eq "fetch 经逐跳校验放行公网 URL" "$(printf '%s' "$F1" | jget "d['ok']")" "True"
H0="$(hits hit)"
OUT="$("$BIN" --space bpf --block-private-network --json fetch "http://example.com:$PORT/redir-private" 2>&1)"; RC=$?
[ "$RC" = "5" ] && has "fetch 302→私网 逐跳拦截" "$OUT" "block-private-network" || bad "fetch 302→私网 未拦 rc=$RC"
eq "被拦的 302 目标未收到请求（hit 计数不变）" "$(hits hit)" "$H0"
"$BIN" --space bpf space close bpf >/dev/null 2>&1 || true

if [ "$HAVE_OB" = "1" ]; then
  # Obscura：--block-private-network 时不传 --allow-private-network；私网 open 静态拦截
  "$BIN" --space bo1 --engine obscura --block-private-network --headless open about:blank >/dev/null 2>&1
  CL1="$(powershell -NoProfile -Command "(Get-CimInstance Win32_Process -Filter \"Name='obscura.exe'\" | Where-Object { \$_.CommandLine -like '*profiles*bo1*' } | Select-Object -First 1).CommandLine" 2>/dev/null)"
  nhas "Obscura 开启 SSRF：启动参数不含 --allow-private-network" "$CL1" "--allow-private-network"
  "$BIN" --space bo2 --engine obscura --headless open about:blank >/dev/null 2>&1
  CL2="$(powershell -NoProfile -Command "(Get-CimInstance Win32_Process -Filter \"Name='obscura.exe'\" | Where-Object { \$_.CommandLine -like '*profiles*bo2*' } | Select-Object -First 1).CommandLine" 2>/dev/null)"
  has "Obscura 默认（不带 flag）仍传 --allow-private-network" "$CL2" "--allow-private-network"
  OUT="$("$BIN" --space bo1 --engine obscura --block-private-network --json open "http://127.0.0.1:$PORT/p1" 2>&1)"; RC=$?
  [ "$RC" = "5" ] && has "Obscura 下私网 URL 被 SSRF 拦截" "$OUT" "block-private-network" || bad "Obscura 私网未拦 rc=$RC"
  "$BIN" --space bo1 space close bo1 >/dev/null 2>&1 || true
  "$BIN" --space bo2 space close bo2 >/dev/null 2>&1 || true
  # Obscura 上 --block-trackers
  "$BIN" --space tkob --engine obscura --headless --block-trackers open "$U/tracker.html" >/dev/null 2>&1
  EVO="$("$BIN" --space tkob --json evaluate "JSON.stringify([typeof window.__trackerHit, window.__appHit])" 2>/dev/null | jget "d['value']")"
  eq "Obscura 上 --block-trackers 拦截追踪脚本" "$EVO" '["undefined",1]'
  "$BIN" --space tkob space close tkob >/dev/null 2>&1 || true
fi

# ============ 4) emulate（Chromium，经 serve 池持久）============
E="$("$BIN" --space em1 --headless --json emulate --device iphone 2>/dev/null)"
eq "emulate iphone viewport 390" "$(printf '%s' "$E" | jget "d['viewport']['width']")" "390"
eq "emulate iphone dpr 3.0" "$(printf '%s' "$E" | jget "d['dpr']")" "3.0"
eq "emulate iphone ua 含 iPhone" "$(printf '%s' "$E" | jget "1 if 'iPhone' in d.get('ua','') else 0")" "1"
VM="$("$BIN" --space em1 --json evaluate "JSON.stringify([screen.width,screen.height,devicePixelRatio,navigator.maxTouchPoints>0])" 2>/dev/null | jget "d['value']")"
eq "emulate iphone 跨 CLI 生效" "$VM" "[390,844,3,true]"
eq "emulate android 412x839@2.625" "$("$BIN" --space em1 --json emulate --device android 2>/dev/null | jget "str(d['viewport']['width'])+'x'+str(d['viewport']['height'])+'@'+str(d['dpr'])")" "412x839@2.625"
eq "emulate tablet 820x1180@2.0" "$("$BIN" --space em1 --json emulate --device tablet 2>/dev/null | jget "str(d['viewport']['width'])+'x'+str(d['viewport']['height'])+'@'+str(d['dpr'])")" "820x1180@2.0"
"$BIN" --space em1 --json emulate --viewport 1280x720 --dpr 2 >/dev/null 2>&1
eq "emulate --viewport/--dpr 覆盖生效" "$("$BIN" --space em1 --json evaluate "JSON.stringify([screen.width,screen.height,devicePixelRatio])" 2>/dev/null | jget "d['value']")" "[1280,720,2]"
"$BIN" --space em1 --json emulate --color-scheme dark >/dev/null 2>&1
eq "emulate --color-scheme dark → matchMedia true" "$("$BIN" --space em1 --json evaluate "matchMedia('(prefers-color-scheme: dark)').matches" 2>/dev/null | jget "d['value']")" "True"
"$BIN" --space em1 --json emulate --reduced-motion reduce >/dev/null 2>&1
eq "emulate --reduced-motion reduce → matchMedia true" "$("$BIN" --space em1 --json evaluate "matchMedia('(prefers-reduced-motion: reduce)').matches" 2>/dev/null | jget "d['value']")" "True"
"$BIN" --space em1 --json emulate --ua 'ReticleTestUA/1.0' >/dev/null 2>&1
eq "emulate --ua 生效" "$("$BIN" --space em1 --json evaluate "navigator.userAgent" 2>/dev/null | jget "d['value']")" "ReticleTestUA/1.0"
"$BIN" --space em1 --json emulate --reset >/dev/null 2>&1
eq "emulate --reset 清媒体特性" "$("$BIN" --space em1 --json evaluate "matchMedia('(prefers-color-scheme: dark)').matches" 2>/dev/null | jget "d['value']")" "False"
eq "emulate --reset 还原 DPR" "$("$BIN" --space em1 --json evaluate "devicePixelRatio" 2>/dev/null | jget "d['value']")" "1"
"$BIN" --space em1 --json emulate --device bogus >/dev/null 2>&1; eq "emulate 未知 device → rc2" "$?" "2"
"$BIN" --space em1 --json emulate --dpr 9 >/dev/null 2>&1; eq "emulate --dpr 越界 → rc2" "$?" "2"
"$BIN" --space em1 --json emulate --color-scheme blue >/dev/null 2>&1; eq "emulate --color-scheme 非法 → rc2" "$?" "2"
"$BIN" --space em1 --json emulate --viewport 50x50 >/dev/null 2>&1; eq "emulate --viewport 越界 → rc2" "$?" "2"
"$BIN" --space em1 space close em1 >/dev/null 2>&1 || true

# Flow：--record 录 emulate → flow.json 含 emulate 步骤 → 回放 rc0
FL="$WORK/flow_em.json"
"$BIN" --space fl --headless --record "$FL" emulate --device iphone >/dev/null 2>&1
has "flow 录制含 emulate 步骤" "$(cat "$FL" 2>/dev/null)" '"op": "emulate"'
has "flow 录制保留 device=iphone" "$(cat "$FL" 2>/dev/null)" 'iphone'
"$BIN" --space fl2 --headless flow run "$FL" >/dev/null 2>&1; eq "flow 回放 emulate rc0" "$?" "0"
"$BIN" --space fl space close fl >/dev/null 2>&1 || true
"$BIN" --space fl2 space close fl2 >/dev/null 2>&1 || true

# MCP emulate（stdio JSON-RPC 真调）
PYTHONIOENCODING=utf-8 python - "$BIN" "$U/p1" <<'PY' > "$WORK/mcp_em.txt" 2>&1
import json, subprocess, sys
b, url = sys.argv[1], sys.argv[2]
p = subprocess.Popen([b, "mcp", "--space", "mcpem", "--tools", "full"], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True, encoding="utf-8")
def call(mid, method, params):
    p.stdin.write(json.dumps({"jsonrpc":"2.0","id":mid,"method":method,"params":params})+"\n"); p.stdin.flush()
    while True:
        line = p.stdout.readline()
        if not line: return {}
        try: m = json.loads(line)
        except Exception: continue
        if m.get("id") == mid: return m
call(1, "initialize", {"protocolVersion":"2026-07-28","capabilities":{},"clientInfo":{"name":"v010","version":"1"}})
p.stdin.write(json.dumps({"jsonrpc":"2.0","method":"notifications/initialized"})+"\n"); p.stdin.flush()
r1 = call(2, "tools/call", {"name":"open","arguments":{"url":url}})
r2 = call(3, "tools/call", {"name":"emulate","arguments":{"device":"iphone"}})
r3 = call(4, "tools/call", {"name":"evaluate","arguments":{"expression":"screen.width+'x'+screen.height+'@'+devicePixelRatio"}})
def val(r):
    try: return json.loads(r["result"]["content"][0]["text"]).get("value")
    except Exception: return None
print("mcp_emulate=", val(r3), "emulate_ok=", not r2.get("result",{}).get("isError",True))
p.stdin.close()
try: p.wait(timeout=5)
except Exception: p.kill()
PY
has "MCP emulate：screen.width 390x844@3" "$(cat "$WORK/mcp_em.txt")" "mcp_emulate= 390x844@3"
has "MCP emulate：调用无错" "$(cat "$WORK/mcp_em.txt")" "emulate_ok= True"
"$BIN" --space mcpem space close mcpem >/dev/null 2>&1 || true

# ============ 5) reticle batch ============
B="$("$BIN" batch --mode read --concurrency 3 "$U/p1" "$U/p2" "$U/p3" 2>"$WORK/b.err")"
eq "batch 输出 3 行 NDJSON" "$(printf '%s\n' "$B" | grep -c .)" "3"
eq "batch 顺序保持（index 0/1/2）" "$(printf '%s\n' "$B" | PYTHONIOENCODING=utf-8 python -c "import json,sys;print(','.join(str(json.loads(l)['index']) for l in sys.stdin if l.strip()))")" "0,1,2"
eq "batch read 内容对应输入顺序" "$(printf '%s\n' "$B" | PYTHONIOENCODING=utf-8 python -c "import json,sys;d=[json.loads(l) for l in sys.stdin if l.strip()];print(','.join('yes' if w in x.get('content','') else 'no' for x,w in zip(d,['alpha one unique','beta two unique','gamma three unique'])))")" "yes,yes,yes"
eq "batch 每行带 engine=chrome" "$(printf '%s\n' "$B" | head -1 | jget "d['engine']")" "chrome"
has "batch stderr 汇总" "$(cat "$WORK/b.err")" "3/3 ok"
printf '# comment\n%s\n\n%s\n%s\n' "$U/p1" "$U/p2" "$U/p3" > "$WORK/urls.txt"
BF="$("$BIN" batch --mode read --file "$WORK/urls.txt" 2>/dev/null)"
eq "batch --file 忽略注释与空行" "$(printf '%s\n' "$BF" | grep -c .)" "3"
"$BIN" batch --mode read "$U/p1" "$U/p2" --json > "$WORK/bj.json" 2>/dev/null
eq "batch --json 数组长度 2" "$(jget "len(d['results'])" < "$WORK/bj.json")" "2"
"$BIN" batch --mode read --output "$WORK/out.ndjson" "$U/p1" "$U/p2" >/dev/null 2>&1
eq "batch --output 写 NDJSON 2 行" "$(grep -c . "$WORK/out.ndjson")" "2"
eq "batch links 模式含链接" "$("$BIN" batch --mode links "$U/p1" 2>/dev/null | jget "1 if any('/p2' in x['href'] for x in d['links']) else 0")" "1"
eq "batch text 模式含正文" "$("$BIN" batch --mode text "$U/p1" 2>/dev/null | jget "1 if 'alpha one unique' in d['value'] else 0")" "1"
eq "batch eval 模式 --expr 取值" "$("$BIN" batch --mode eval --expr 'document.title' "$U/p1" 2>/dev/null | jget "d['value']")" "One"
"$BIN" batch --mode eval "$U/p1" >/dev/null 2>&1; eq "batch eval 缺 --expr → rc2" "$?" "2"
"$BIN" batch --mode read --expr '1+1' "$U/p1" >/dev/null 2>&1; eq "batch 非 eval 传 --expr → rc2" "$?" "2"
"$BIN" batch --mode nope "$U/p1" >/dev/null 2>&1; eq "batch 未知 mode → rc2" "$?" "2"
"$BIN" batch --concurrency 0 "$U/p1" >/dev/null 2>&1; eq "batch --concurrency 0 → rc2" "$?" "2"
FAIL1="$("$BIN" batch --concurrency 2 --timeout-ms 3000 "$U/p1" "http://127.0.0.1:1/x" "$U/p2" 2>/dev/null)"
eq "batch 单项失败不拖垮其它（ok 2/3）" "$(printf '%s\n' "$FAIL1" | PYTHONIOENCODING=utf-8 python -c "import json,sys;print(sum(1 for l in sys.stdin if l.strip() and json.loads(l).get('ok')))")" "2"
eq "batch 失败项带 error 字段" "$(printf '%s\n' "$FAIL1" | sed -n '2p' | jget "1 if d.get('error') else 0")" "1"
TMO="$("$BIN" batch --concurrency 2 --timeout-ms 2500 "$U/slow" "$U/p1" 2>/dev/null)"
eq "batch 超时项 ok=false 且带超时说明" "$(printf '%s
' "$TMO" | sed -n '1p' | jget "1 if (not d['ok']) and ('超时' in d.get('error','')) else 0")" "1"
eq "batch 超时后其它项仍成功" "$(printf '%s
' "$TMO" | sed -n '2p' | jget "d['ok']")" "True"
LEFTCH="$(powershell -NoProfile -Command "(Get-CimInstance Win32_Process -Filter \"Name='chrome.exe'\" | Where-Object { \$_.CommandLine -like '*batch-*' } | Measure-Object).Count" 2>/dev/null | tr -d '\r\n ')"
eq "batch 跑完 Chromium 临时 Space 零残留" "$LEFTCH" "0"
eq "batch 临时 Space 已从 space list 消失" "$("$BIN" --json space list 2>/dev/null | jget "sum(1 for s in d['spaces'] if s['name'].startswith('batch-'))")" "0"

if [ "$HAVE_OB" = "1" ]; then
  BO="$("$BIN" batch --engine obscura --mode text --concurrency 2 "$U/p1" "$U/p2" 2>/dev/null)"
  eq "batch Obscura 双条 ok" "$(printf '%s\n' "$BO" | PYTHONIOENCODING=utf-8 python -c "import json,sys;d=[json.loads(l) for l in sys.stdin if l.strip()];print(sum(1 for x in d if x.get('ok')))")" "2"
  eq "batch Obscura engine 标注" "$(printf '%s\n' "$BO" | head -1 | jget "d['engine']")" "obscura"
  LEFT_OB="$(powershell -NoProfile -Command "(Get-CimInstance Win32_Process -Filter \"Name='obscura.exe'\" | Where-Object { \$_.CommandLine -like '*batch-*' } | Measure-Object).Count" 2>/dev/null | tr -d '\r\n ')"
  eq "batch 跑完 Obscura 零残留进程" "$LEFT_OB" "0"
fi

# ============ 6) scoop manifest ============
PYTHONIOENCODING=utf-8 python - "$ROOT/scoop/reticle.json" <<'PY' > "$WORK/scoop.txt" 2>&1
import json, sys
d = json.load(open(sys.argv[1], encoding="utf-8"))
arch = d["architecture"]["64bit"]
ok = (d["license"] == "MIT" and arch["url"].endswith("reticle-win-x64.zip")
      and len(arch["hash"]) == 64 and "reticle.exe" in d["bin"] and "reticle-gui.exe" in d["bin"]
      and d.get("checkver") == "github" and "autoupdate" in d)
print("scoop_ok=", ok)
PY
has "scoop/reticle.json 结构校验" "$(cat "$WORK/scoop.txt")" "scoop_ok= True"

echo ""
echo "v010: $pass passed, $fail failed"
[ "$fail" -eq 0 ]
