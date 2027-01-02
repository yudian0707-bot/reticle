#!/usr/bin/env bash
# v011.sh — 0.11.0 Wave 1：Lite-First 引擎按需安装（engine install/remove chromium 真机隔离）、
#            旧 API 路由清除、tabs 统一走 run_op 等回归。
set -u
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
BIN="${RETICLE_BIN:-$ROOT/target/release/reticle.exe}"
WORK="$(mktemp -d 2>/dev/null || echo /tmp/reticle-v011.$$)"
export RETICLE_HOME="$(cygpath -m "$WORK/home" 2>/dev/null || echo "$WORK/home")"
unset RETICLE_KERNEL RETICLE_CHROME
mkdir -p "$RETICLE_HOME" "$WORK/stub"
# 允许直接调 rustc / cargo（Git Bash PATH 里可能没有 ~/.cargo/bin）
export PATH="$HOME/.cargo/bin:$PATH"
pass=0; fail=0
ok()  { pass=$((pass + 1)); echo "PASS  $1"; }
bad() { fail=$((fail + 1)); echo "FAIL  $1"; }
eq()  { if [ "$2" = "$3" ]; then ok "$1 ($2)"; else bad "$1 — want '$3' got '$2'"; fi; }
has() { if printf '%s' "$2" | grep -qF -- "$3"; then ok "$1"; else bad "$1 — missing: $3"; fi; }
jget() { PYTHONIOENCODING=utf-8 python -c "import json,sys;d=json.load(sys.stdin);print(eval(sys.argv[1]))" "$1"; }
SERVE_PID=""
stop_serve_18897() {
  if [ -n "$SERVE_PID" ]; then
    kill "$SERVE_PID" >/dev/null 2>&1 || true
    SERVE_PID=""
  fi
  for pid in $(netstat -ano 2>/dev/null | grep ":18897 " | grep LISTENING | awk '{print $5}' | sort -u); do
    taskkill //PID "$pid" //F >/dev/null 2>&1 || true
  done
}
cleanup() {
  stop_serve_18897
  "$BIN" --space v11 space close v11 >/dev/null 2>&1 || true
  rm -rf "$WORK"
}
trap cleanup EXIT

# ---- 1) engine install chromium --url <本地 stub zip> 端到端 ----
cat > "$WORK/stub/stub.rs" <<'RS'
fn main() { println!("Chromium 999.0.0.0 (reticle test stub)"); }
RS
if rustc -O "$WORK/stub/stub.rs" -o "$WORK/stub/chrome.exe" >/dev/null 2>&1; then
  ok "stub chrome.exe 编译成功（rustc）"
else
  bad "stub 编译失败（缺少 rustc？）"
fi
PYTHONIOENCODING=utf-8 python - "$WORK/stub/chrome.exe" "$WORK/chrome-stub.zip" <<'PY'
import sys, zipfile
with zipfile.ZipFile(sys.argv[2], "w", zipfile.ZIP_DEFLATED) as z:
    z.write(sys.argv[1], "chrome-win64/chrome.exe")
PY
ZIP_W="$(cygpath -w "$WORK/chrome-stub.zip")"
I="$("$BIN" --json engine install chromium --url "$ZIP_W" --version 999.0.0.0 2>/dev/null)"
eq "install chromium ok" "$(printf '%s' "$I" | jget "d['ok']")" "True"
eq "install chromium engine=chromium" "$(printf '%s' "$I" | jget "d['engine']")" "chromium"
eq "install chromium version 保留" "$(printf '%s' "$I" | jget "d['version']")" "999.0.0.0"
has "install chromium 实跑 --version 验收输出" "$(printf '%s' "$I" | jget "d['version_output']")" "Chromium 999.0.0.0"
eq "install chromium 落盘到 engines/chromium" "$(printf '%s' "$I" | jget "1 if 'engines' in d['path'].replace(chr(92),'/') and d['path'].replace(chr(92),'/').endswith('engines/chromium/chrome.exe') else 0")" "1"
has "version.txt 写入" "$(cat "$(cygpath -u "$RETICLE_HOME")/engines/chromium/version.txt" 2>/dev/null)" "chromium 999.0.0.0"
eq "install chromium 记录 icacls 字段" "$(printf '%s' "$I" | jget "1 if 'icacls' in d else 0")" "1"

# engine list：chrome 行优先指向托管引擎并读出 version.txt 版本
L="$("$BIN" --json engine list 2>/dev/null)"
eq "engine list: chrome 指向托管引擎目录" "$(printf '%s' "$L" | jget "1 if 'engines' in [e for e in d['engines'] if e['engine']=='chrome'][0]['path'].replace(chr(92),'/') and 'chromium' in [e for e in d['engines'] if e['engine']=='chrome'][0]['path'].replace(chr(92),'/') else 0")" "1"
eq "engine list: chrome 版本来自 version.txt = 999.0.0.0" "$(printf '%s' "$L" | jget "[e for e in d['engines'] if e['engine']=='chrome'][0]['version']")" "999.0.0.0"
D="$("$BIN" doctor 2>&1)"
has "doctor 内核行指向托管 engines/chromium" "$D" "engines"

# 卸载（第二次卸载幂等）
R="$("$BIN" --json engine remove chromium --yes 2>/dev/null)"
eq "remove chromium removed=true" "$(printf '%s' "$R" | jget "d['removed']")" "True"
eq "remove chromium 目录已删" "$([ -d "$(cygpath -u "$RETICLE_HOME")/engines/chromium" ] && echo still || echo gone)" "gone"
R2="$("$BIN" --json engine remove chromium --yes 2>/dev/null)"
eq "remove chromium 幂等（removed=false）" "$(printf '%s' "$R2" | jget "d['removed']")" "False"
L2="$("$BIN" --json engine list 2>/dev/null)"
eq "卸载后 chrome 回退系统浏览器（非 engines/chromium）" "$(printf '%s' "$L2" | jget "1 if 'engines' not in ([e for e in d['engines'] if e['engine']=='chrome'][0]['path'] or '') else 0")" "1"
"$BIN" --json engine install chromium --url "$(cygpath -w "$WORK/nope.zip")" >/dev/null 2>&1; eq "install chromium 不存在的本地包 → rc2" "$?" "2"
"$BIN" --json engine remove bogus --yes >/dev/null 2>&1; eq "engine remove 未知引擎 → rc2" "$?" "2"
"$BIN" --json engine install chromium --variant standard >/dev/null 2>&1; eq "chromium 传 --variant → rc2" "$?" "2"
"$BIN" --json engine install chromium --version "140/../../evil" >/dev/null 2>&1; eq "chromium 非法版本号（路径穿越）→ rc2" "$?" "2"

# ---- 2) 旧 API 路由已清除（/open /title /url → 404；/health 200；/cmd/* 仍在） ----
"$BIN" serve --port 18897 >/dev/null 2>&1 &
SERVE_PID=$!
for i in $(seq 1 30); do curl -s -o /dev/null --max-time 1 http://127.0.0.1:18897/health && break; sleep 0.2; done
eq "旧 POST /open → 404" "$(curl -s -o /dev/null -w '%{http_code}' --max-time 3 -X POST -H 'content-type: application/json' -d '{"url":"about:blank"}' http://127.0.0.1:18897/open)" "404"
eq "旧 GET /title → 404" "$(curl -s -o /dev/null -w '%{http_code}' --max-time 3 http://127.0.0.1:18897/title)" "404"
eq "旧 GET /url → 404" "$(curl -s -o /dev/null -w '%{http_code}' --max-time 3 http://127.0.0.1:18897/url)" "404"
eq "/health 仍 200" "$(curl -s -o /dev/null -w '%{http_code}' --max-time 3 http://127.0.0.1:18897/health)" "200"
CMDU="$(curl -s --max-time 10 -X POST -H 'content-type: application/json' -d '{"space":"v11","op":{"op":"url"}}' http://127.0.0.1:18897/cmd/url 2>/dev/null)"
eq "/cmd/{op} 仍可用（cmd/url ok）" "$(printf '%s' "$CMDU" | jget "d['ok']")" "True"
stop_serve_18897

# ---- 3) tabs 非 --json 收口 run_op（Chromium 上正常返回） ----
P="data:text/html,<title>TabsFix</title><h1>TF</h1><button id='go'>Go</button>"
"$BIN" --space v11 --headless open "$P" >/dev/null 2>&1
T="$("$BIN" --space v11 tabs 2>/dev/null)"
has "tabs 非 --json 输出含标签页标题/URL" "$T" "TabsFix"

# ---- 4) Wave 2 契约回归：--help-json / 分组命令 / flow run - / stale_ref / slim MCP ----
HJ="$("$BIN" --help-json 2>/dev/null)"
eq "--help-json ok" "$(printf '%s' "$HJ" | jget "d['ok']")" "True"
eq "--help-json root name" "$(printf '%s' "$HJ" | jget "d['command']['name']")" "reticle"
eq "--help-json 含分组 observe & assert" "$(printf '%s' "$HJ" | jget "1 if {'observe','assert'}.issubset({c['name'] for c in d['command']['subcommands']}) else 0")" "1"
eq "--help-json 隐藏旧别名 spaces/network/assert-text/script/profile" "$(printf '%s' "$HJ" | jget "1 if {'spaces','network','assert-text','script','profile'}.isdisjoint({c['name'] for c in d['command']['subcommands']}) else 0")" "1"
SHJ="$("$BIN" snapshot --help-json 2>/dev/null)"
eq "子命令 --help-json 返回 snapshot" "$(printf '%s' "$SHJ" | jget "d['command']['name']")" "snapshot"
SHJ2="$("$BIN" --space v11 snapshot --help-json 2>/dev/null)"
eq "带 --space 前缀的 --help-json 仍返回 snapshot" "$(printf '%s' "$SHJ2" | jget "d['command']['name']")" "snapshot"
"$BIN" bogus-subcmd --help-json >/dev/null 2>&1; eq "未知子命令 --help-json → rc2" "$?" "2"

# SSRF 防护：tab new 私网 URL 同样被 --block-private-network 拦截（退出码 5）
"$BIN" --space v11 --block-private-network tab new "http://127.0.0.1:9/" >/dev/null 2>&1
eq "tab new 私网 URL 被 --block-private-network 拦截 (rc5)" "$?" "5"

# 分组命令：observe & assert
OBS="$("$BIN" --space v11 --json observe network 2>/dev/null)"
eq "observe network --json ok" "$(printf '%s' "$OBS" | jget "d['ok']")" "True"
"$BIN" --space v11 assert text --text TF >/dev/null 2>&1; eq "assert text 分组命令 rc0" "$?" "0"
"$BIN" --space v11 assert url --contains TabsFix >/dev/null 2>&1; eq "assert url 分组命令 rc0" "$?" "0"
"$BIN" --space v11 assert selector h1 --state visible >/dev/null 2>&1; eq "assert selector 分组命令 rc0" "$?" "0"

# flow run - 直接跑 stdin 裸 op 数组
FR="$(printf '[{"op":"evaluate","expression":"6*7"}]' | "$BIN" --space v11 --json flow run - 2>/dev/null)"
eq "flow run - 裸 op 数组 ok" "$(printf '%s' "$FR" | jget "d['ok']")" "True"
eq "flow run - passed=1" "$(printf '%s' "$FR" | jget "d['passed']")" "1"

# stale_ref 机器错误码
REF="$("$BIN" --space v11 --json snapshot 2>/dev/null | jget "[n['ref'] for n in d['nodes'] if n.get('name')=='Go'][0]")"
"$BIN" --space v11 open "data:text/html,<title>Page2</title><h1>P2</h1>" >/dev/null 2>&1
STALE="$("$BIN" --space v11 --json click "$REF" 2>/dev/null)"; SRC=$?
eq "stale ref 退出码 4" "$SRC" "4"
eq "stale ref 机器码 code=stale_ref" "$(printf '%s' "$STALE" | jget "d.get('code')")" "stale_ref"

# ---- 5) Wave 3 绝技验收：skills / memory / snapshot --root @ref / type --submit / extract / diff ----
SK="$("$BIN" --json skills get core 2>/dev/null)"
eq "skills get core ok" "$(printf '%s' "$SK" | jget "d['ok']")" "True"
has "skills get core 含 0.11.0 速查" "$(printf '%s' "$SK" | jget "d['content']")" "0.11.0"
SKM="$("$BIN" --json skills get mcp 2>/dev/null)"
has "skills get mcp 含 slim 档说明" "$(printf '%s' "$SKM" | jget "d['content']")" "slim"
SKA="$("$BIN" --json skills get all 2>/dev/null)"
has "skills get all 含 MCP 参考" "$(printf '%s' "$SKA" | jget "d['content']")" "reticle MCP Reference"
has "skills get all 含 Flow 参考" "$(printf '%s' "$SKA" | jget "d['content']")" "reticle Flow & Verification"
SK_DIR="$WORK/harness"
"$BIN" skills install --harness claude --global --dir "$(cygpath -w "$SK_DIR")" >/dev/null 2>&1; eq "skills install --global 与 --dir 冲突 → rc2" "$?" "2"
SKI="$("$BIN" --json skills install --harness all --dir "$(cygpath -w "$SK_DIR")" 2>/dev/null)"
eq "skills install --harness all 装 4 端" "$(printf '%s' "$SKI" | jget "d['count']")" "4"
eq "skills install claude SKILL.md 落盘" "$([ -f "$SK_DIR/.claude/skills/reticle/SKILL.md" ] && echo 1 || echo 0)" "1"
eq "skills install cursor reticle.mdc 落盘" "$([ -f "$SK_DIR/.cursor/rules/reticle.mdc" ] && echo 1 || echo 0)" "1"

# memory: save / show / list / append / clear / traversal reject
MS="$("$BIN" --json memory save "https://Docs.Example.COM/page" "selector=#main" 2>/dev/null)"
eq "memory save ok + 域名归一化" "$(printf '%s' "$MS" | jget "d['domain']")" "docs.example.com"
"$BIN" memory save docs.example.com "tip=avoid-modal" --append >/dev/null 2>&1
MSH="$("$BIN" --json memory show docs.example.com 2>/dev/null)"
has "memory show 保留原内容" "$(printf '%s' "$MSH" | jget "d['content']")" "selector=#main"
has "memory show 保留追加内容" "$(printf '%s' "$MSH" | jget "d['content']")" "tip=avoid-modal"
ML="$("$BIN" --json memory list 2>/dev/null)"
eq "memory list 计数=1" "$(printf '%s' "$ML" | jget "d['count']")" "1"
"$BIN" memory save "../evil" "bad" >/dev/null 2>&1; eq "memory 路径穿越拒绝 rc2" "$?" "2"
"$BIN" memory save "con.example.com" "bad" >/dev/null 2>&1; eq "memory Windows 保留设备名拒绝 rc2" "$?" "2"
"$BIN" --json memory clear docs.example.com >/dev/null 2>&1
eq "memory clear 后 found=False" "$("$BIN" --json memory show docs.example.com 2>/dev/null | jget "d['found']")" "False"

# snapshot --root @ref + type --submit + extract table(json/csv) & meta
cat > "$WORK/w3.html" <<'HTML'
<!doctype html><html lang="en"><head>
<meta charset="utf-8"><title>Wave3 Lab</title>
<meta name="description" content="Razor craft page">
<meta property="og:title" content="OG Wave3">
<link rel="canonical" href="https://example.com/w3">
<script type="application/ld+json">{"@type":"SoftwareApplication","name":"reticle"}</script>
</head><body>
<section id="box"><h2>Box</h2><button id="inside">InsideBtn</button></section>
<form id="f" onsubmit="event.preventDefault(); document.getElementById('out').textContent='SUBMIT:'+document.getElementById('q').value;">
  <input id="q" type="text"><div id="out"></div>
</form>
<form id="payform" onsubmit="event.preventDefault(); document.getElementById('pout').textContent='PAID';">
  <input id="amt" type="text"><button type="submit">Pay Now</button><div id="pout"></div>
</form>
<table id="t"><thead><tr><th>Name</th><th colspan="2">Score</th></tr></thead>
<tbody><tr><td rowspan="2">Alpha</td><td>10</td><td>20</td></tr><tr><td>30</td><td>40</td></tr></tbody></table>
</body></html>
HTML
W3_URL="file:///$(cygpath -m "$WORK/w3.html")"
"$BIN" --space v11 open "$W3_URL" >/dev/null 2>&1

# type --submit (and alias fill) + 高危表单审批闸门
TS="$("$BIN" --space v11 --json fill "#q" "hello-w3" --submit 2>/dev/null)"
eq "fill --submit ok + submitted=True" "$(printf '%s' "$TS" | jget "d['submitted']")" "True"
OUT_V="$("$BIN" --space v11 --json evaluate "document.getElementById('out').textContent" 2>/dev/null)"
eq "type --submit 实际触发表单提交" "$(printf '%s' "$OUT_V" | jget "d['value']")" "SUBMIT:hello-w3"
"$BIN" --space v11 type "#amt" "99" --submit >/dev/null 2>&1; eq "type --submit 高危付款表单未批准被拦 rc5" "$?" "5"
"$BIN" --space v11 type "#amt" "99" --submit --approve true >/dev/null 2>&1; eq "type --submit 高危表单 --approve 放行 rc0" "$?" "0"

# snapshot --root @ref（@ref 透传 + 子树限定）
BOX_REF="$("$BIN" --space v11 --json snapshot 2>/dev/null | jget "[n['ref'] for n in d['nodes'] if n.get('name')=='InsideBtn'][0]")"
RSNAP="$("$BIN" --space v11 snapshot --root "@$BOX_REF" 2>/dev/null)"
has "snapshot --root @ref 命中目标节点" "$RSNAP" "InsideBtn"

# extract table (colspan/rowspan JSON + 去重 records + CSV) & extract meta (OG + JSON-LD)
ET="$("$BIN" --space v11 --json extract table 2>/dev/null)"
eq "extract table count=1" "$(printf '%s' "$ET" | jget "d['count']")" "1"
eq "extract table rowspan 展开第2行第1列=Alpha" "$(printf '%s' "$ET" | jget "d['tables'][0]['rows'][1][0]")" "Alpha"
eq "extract table colspan 展开3列" "$(printf '%s' "$ET" | jget "d['tables'][0]['col_count']")" "3"
eq "extract table colspan 去重列名保留两列值 (Score=10, Score_2=20)" "$(printf '%s' "$ET" | jget "d['tables'][0]['records'][0]['Score']+':'+d['tables'][0]['records'][0]['Score_2']")" "10:20"
ECSV="$("$BIN" --space v11 extract table --format csv 2>/dev/null)"
has "extract table --format csv 输出表头与数据" "$ECSV" "Alpha,10,20"
EM="$("$BIN" --space v11 --json extract meta 2>/dev/null)"
eq "extract meta open_graph.title" "$(printf '%s' "$EM" | jget "d['open_graph']['title']")" "OG Wave3"
eq "extract meta json_ld[0].name" "$(printf '%s' "$EM" | jget "d['json_ld'][0]['name']")" "reticle"

# snapshot --root @stale & extract --root @stale 遵守 stale_ref 机器码契约
"$BIN" --space v11 open "data:text/html,<title>W3Nav</title><h1>Nav</h1>" >/dev/null 2>&1
SR_SNAP="$("$BIN" --space v11 --json snapshot --root "@$BOX_REF" 2>/dev/null)"; SR_RC=$?
eq "snapshot --root @stale 退出码 4" "$SR_RC" "4"
eq "snapshot --root @stale code=stale_ref" "$(printf '%s' "$SR_SNAP" | jget "d.get('code')")" "stale_ref"
SR_EXT="$("$BIN" --space v11 --json extract table --root "@$BOX_REF" 2>/dev/null)"; SE_RC=$?
eq "extract --root @stale 退出码 4" "$SE_RC" "4"
eq "extract --root @stale code=stale_ref" "$(printf '%s' "$SR_EXT" | jget "d.get('code')")" "stale_ref"

# --tab-group 隔离：挂接到运行中 v11 浏览器端口，新建独立 agent 标签页并阻止 tab switch 越界
V11_PORT="$("$BIN" --json space list 2>/dev/null | jget "[s['port'] for s in d['spaces'] if s['name']=='v11'][0]")"
TG_OUT="$("$BIN" --space v11-grp --json connect "$V11_PORT" --tab-group agent-x --tab-group-color blue 2>/dev/null)"
eq "connect --tab-group ok" "$(printf '%s' "$TG_OUT" | jget "d['ok']")" "True"
eq "connect --tab-group pinned=True" "$(printf '%s' "$TG_OUT" | jget "d['pinned']")" "True"
eq "connect --tab-group 记录 tab_group=agent-x" "$(printf '%s' "$TG_OUT" | jget "d['tab_group']")" "agent-x"
eq "connect --tab-group 不劫持原页（tabs>=2）" "$(printf '%s' "$TG_OUT" | jget "1 if d['tabs']>=2 else 0")" "1"
SL_TXT="$("$BIN" space list 2>/dev/null)"
has "space list 文本展示 group:agent-x" "$SL_TXT" "group:agent-x"
"$BIN" --space v11-grp tab switch W3Nav >/dev/null 2>&1; eq "--tab-group 拒绝 tab switch 切到用户原页 rc5" "$?" "5"
"$BIN" --space v11-grp tab close W3Nav >/dev/null 2>&1; eq "--tab-group 拒绝 tab close 关掉用户原页 rc5" "$?" "5"
"$BIN" --space v11-grp tab new "about:blank" >/dev/null 2>&1; eq "--tab-group 拒绝 tab new 绕过隔离 rc5" "$?" "5"
"$BIN" space close v11-grp >/dev/null 2>&1 || true

# diff: snapshot text files + visual PNG + --fail-on-diff
printf 'heading "A"\nbutton "Go" [ref=1001]\n' > "$WORK/s1.txt"
printf 'heading "A"\nbutton "Go" [ref=2001]\n' > "$WORK/s2.txt"
printf 'heading "A"\nbutton "Stop" [ref=2001]\n' > "$WORK/s3.txt"
D_SAME="$("$BIN" --json diff "$(cygpath -w "$WORK/s1.txt")" "$(cygpath -w "$WORK/s2.txt")" --fail-on-diff 2>/dev/null)"; RC=$?
eq "diff snapshot 忽略 ref 漂移 rc0" "$RC" "0"
eq "diff snapshot 同构 diff_pct=0" "$(printf '%s' "$D_SAME" | jget "d['diff_pct']")" "0.0"
"$BIN" --json diff "$(cygpath -w "$WORK/s1.txt")" "$(cygpath -w "$WORK/s3.txt")" --fail-on-diff >/dev/null 2>&1; eq "diff snapshot 差异触发 --fail-on-diff rc1" "$?" "1"
"$BIN" --json diff "$(cygpath -w "$WORK/s1.txt")" "$(cygpath -w "$WORK/s2.txt")" --out "$(cygpath -w "$WORK/nope.png")" >/dev/null 2>&1; eq "diff snapshot 传 --out 拒绝 rc2" "$?" "2"

# visual PNG diff (pure Rust, zero browser)
PYTHONIOENCODING=utf-8 python - "$WORK/va.png" "$WORK/vb.png" <<'PY'
import struct, sys, zlib
def write_png(path, px_fn):
    w, h = 8, 8
    raw = b"".join(b"\x00" + b"".join(bytes(px_fn(x, y)) for x in range(w)) for y in range(h))
    def chunk(tag, data):
        return struct.pack(">I", len(data)) + tag + data + struct.pack(">I", zlib.crc32(tag + data) & 0xffffffff)
    ihdr = struct.pack(">IIBBBBB", w, h, 8, 6, 0, 0, 0)
    with open(path, "wb") as f:
        f.write(b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", ihdr) + chunk(b"IDAT", zlib.compress(raw)) + chunk(b"IEND", b""))
write_png(sys.argv[1], lambda x, y: (30, 30, 30, 255))
write_png(sys.argv[2], lambda x, y: (255, 0, 0, 255) if (x, y) == (0, 0) else (30, 30, 30, 255))
PY
DV="$("$BIN" --json diff "$(cygpath -w "$WORK/va.png")" "$(cygpath -w "$WORK/vb.png")" --mode visual --out "$(cygpath -w "$WORK/vdiff.png")" --threshold 0.5 --fail-on-diff 2>/dev/null)"; RC=$?
eq "diff visual 超阈值触发 --fail-on-diff rc1" "$RC" "1"
eq "diff visual 精确检出 1/64 像素" "$(printf '%s' "$DV" | jget "d['diff_pixels']")" "1"
eq "diff visual 输出差异图存在" "$([ -f "$WORK/vdiff.png" ] && echo 1 || echo 0)" "1"

"$BIN" --space v11 space close v11 >/dev/null 2>&1 || true

echo ""
echo "v011: $pass passed, $fail failed"
[ "$fail" -eq 0 ]
