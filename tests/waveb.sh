#!/usr/bin/env bash
# waveb.sh — 0.9.0 Wave B：snapshot -i/--depth、read、screenshot --annotate/--target、
#             --delta、back/forward/reload/pdf、CLI assert-*、@file 体验
set -u
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
BIN="${RETICLE_BIN:-$ROOT/target/release/reticle.exe}"
PORT="${WB_PORT:-8794}"
WORK="$(mktemp -d 2>/dev/null || echo /tmp/waveb.$$)"
export RETICLE_HOME="$(cygpath -m "$WORK/home" 2>/dev/null || echo "$WORK/home")"
mkdir -p "$RETICLE_HOME" "$WORK/site"
pass=0; fail=0
ok()  { pass=$((pass + 1)); echo "PASS  $1"; }
bad() { fail=$((fail + 1)); echo "FAIL  $1"; }
eq()  { if [ "$2" = "$3" ]; then ok "$1 ($2)"; else bad "$1 — want '$3' got '$2'"; fi; }
has() { if printf '%s' "$2" | grep -qF -- "$3"; then ok "$1"; else bad "$1 — missing: $3"; fi; }
nhas(){ if printf '%s' "$2" | grep -qF -- "$3"; then bad "$1 — found: $3"; else ok "$1"; fi; }
jget() { PYTHONIOENCODING=utf-8 python -c "import json,sys;d=json.load(sys.stdin);print(eval(sys.argv[1]))" "$1"; }
cleanup() {
  "$BIN" --space wb space close wb >/dev/null 2>&1 || true
  for pid in $(netstat -ano 2>/dev/null | grep ":$PORT " | grep LISTENING | awk '{print $5}' | sort -u); do
    taskkill //PID "$pid" //F >/dev/null 2>&1 || true
  done
  rm -rf "$WORK"
}
trap cleanup EXIT

PYTHONIOENCODING=utf-8 python - "$WORK/site" <<'PY'
import sys, os
d = sys.argv[1]
paras = "\n".join(f"<p>段落 {i}：这是一段内容密集的正文说明文字，用来制造 token 压力并验证正文抽取与交互快照的压缩效果。</p>" for i in range(1, 41))
rich = f"""<!doctype html><html><head><meta charset="utf-8"><title>Rich 文档</title></head><body>
<header><nav><a href="/home">首页导航</a><a href="/docs">文档导航</a></nav></header>
<main><article><header><h1>光学仪器手册</h1></header>
<h2>第一章 准星校准</h2>
{paras}
<ul><li>列表项甲</li><li>列表项乙</li></ul>
<table><tr><th>型号</th><th>口径</th></tr><tr><td>R30</td><td>30mm</td></tr></table>
<pre><code>reticle snapshot -i</code></pre>
<p>参考链接：<a href="https://example.com/spec">规格书</a></p>
<div style="display:none">隐藏文字不该出现</div>
</article></main>
<aside>侧栏广告</aside>
<footer>页脚版权</footer>
<script>var secret = "脚本不该出现";</script>
</body></html>"""
open(os.path.join(d, "rich.html"), "w", encoding="utf-8").write(rich)
app = """<!doctype html><html><head><meta charset="utf-8"><title>App</title></head><body>
<h1>控制台</h1>
<button id="add" onclick="var p=document.createElement('p');p.textContent='新增第'+(document.querySelectorAll('#log p').length+1)+'行';document.getElementById('log').appendChild(p)">添加</button>
<input id="q" oninput="document.getElementById('out').textContent='输入:'+this.value">
<div id="out">空</div>
<select id="s" onchange="document.getElementById('selout').textContent='选:'+this.value"><option value="a">甲</option><option value="b">乙</option></select>
<div id="selout">未选</div>
<div id="log"></div>
</body></html>"""
open(os.path.join(d, "app.html"), "w", encoding="utf-8").write(app)
open(os.path.join(d, "b.html"), "w", encoding="utf-8").write("<!doctype html><html><body><h1>Page B</h1></body></html>")
tall = """<!doctype html><html><head><meta charset="utf-8"><title>Tall</title></head><body>
<div style="height:1200px">占位</div>
<button id="tallbtn" style="width:160px;height:48px">Below Fold</button>
<div style="height:800px"></div></body></html>"""
open(os.path.join(d, "tall.html"), "w", encoding="utf-8").write(tall)
print("fixtures ok")
PY

python -m http.server "$PORT" --bind 127.0.0.1 --directory "$WORK/site" >/dev/null 2>&1 &
sleep 1.2
RICH="http://127.0.0.1:$PORT/rich.html"
APP="http://127.0.0.1:$PORT/app.html"

# ---- 1) snapshot -i 极致压缩 + ref 仍可点 + --depth ----
"$BIN" --space wb --headless open "$RICH" >/dev/null 2>&1
FULL="$("$BIN" --space wb snapshot 2>/dev/null)"
INT="$("$BIN" --space wb snapshot -i 2>/dev/null)"
FL=${#FULL}; IL=${#INT}
echo "  snapshot 压缩：full=$FL chars / -i=$IL chars"
if [ "$IL" -lt $((FL / 2)) ]; then ok "snapshot -i 字符数 < full 的一半"; else bad "snapshot -i 压缩不足（full=$FL i=$IL）"; fi
has "-i 保留标题上下文" "$INT" "光学仪器手册"
nhas "-i 去掉正文段落" "$INT" "段落 1："
FULLJ="$("$BIN" --space wb --json snapshot 2>/dev/null)"
INTJ="$("$BIN" --space wb --json snapshot -i 2>/dev/null)"
eq "full snapshot ref 数大于 -i 之前同样" "$(printf '%s' "$FULLJ" | jget "d['stats']['refs'] > 0")" "True"
eq "-i snapshot refs 仍 > 0" "$(printf '%s' "$INTJ" | jget "d['stats']['refs'] > 0")" "True"
D1J="$("$BIN" --space wb --json snapshot --depth 1 2>/dev/null)"
eq "--depth 1 只留顶层节点" "$(printf '%s' "$D1J" | jget "all(n.get('depth',0)==0 for n in d['nodes'])")" "True"
if [ "$(printf '%s' "$D1J" | jget "len(d['nodes'])")" -lt "$(printf '%s' "$FULLJ" | jget "len(d['nodes'])")" ]; then ok "--depth 1 节点数少于全量"; else bad "--depth 1 没减少节点"; fi
"$BIN" --space wb --json snapshot --depth 0 >/dev/null 2>&1; eq "--depth 0 参数错 rc" "$?" "2"

# -i 给出的 ref 仍可直接点击（app.html）
"$BIN" --space wb --json open "$APP" >/dev/null 2>&1
IJ="$("$BIN" --space wb --json snapshot -i 2>/dev/null)"
AREF="$(printf '%s' "$IJ" | jget "[n['ref'] for n in d['nodes'] if n.get('name')=='添加'][0]")"
"$BIN" --space wb click "@$AREF" >/dev/null 2>&1; eq "-i 的 ref 可直接 click" "$?" "0"
"$BIN" --space wb --json evaluate "document.querySelectorAll('#log p').length" 2>/dev/null | grep -q '"value":1' && ok "点击真的生效" || bad "点击未生效"

# ---- 2) reticle read：干净 Markdown 正文抽取 ----
"$BIN" --space wb --json open "$RICH" >/dev/null 2>&1
N0="$("$BIN" --space wb --json evaluate "document.getElementsByTagName('*').length" 2>/dev/null | jget "d['value']")"
RJ="$("$BIN" --space wb --json read 2>/dev/null)"
MD="$(printf '%s' "$RJ" | jget "d['markdown']")"
has "read 顶部有标题元数据" "$MD" "# Rich 文档"
has "read 顶部有 URL 元数据" "$MD" "$RICH"
has "read 输出 H1" "$MD" "# 光学仪器手册"
has "read 输出列表" "$MD" "- 列表项甲"
has "read 输出表格" "$MD" "| 型号 | 口径 |"
has "read 输出代码块" "$MD" '```'
has "read 链接 markdown" "$MD" "[规格书](https://example.com/spec)"
nhas "read 过滤 nav" "$MD" "首页导航"
nhas "read 过滤 footer" "$MD" "页脚版权"
nhas "read 过滤隐藏元素" "$MD" "隐藏文字不该出现"
nhas "read 过滤脚本" "$MD" "脚本不该出现"
eq "read 容器为 article" "$(printf '%s' "$RJ" | jget "d['container']")" "article"
eq "read 小页不截断" "$(printf '%s' "$RJ" | jget "d['truncated']")" "False"
RT="$("$BIN" --space wb --json read --max-chars 300 2>/dev/null)"
eq "read 超长截断 truncated" "$(printf '%s' "$RT" | jget "d['truncated']")" "True"
TOT="$(printf '%s' "$RT" | jget "d['total_chars']")"
if [ "$TOT" -gt 1000 ]; then ok "read total_chars 记录原文长度 ($TOT)"; else bad "read total_chars 不对 ($TOT)"; fi
if [ "$(printf '%s' "$RT" | jget "len(d['content'])")" -lt 400 ]; then ok "read 截断后字符数受限"; else bad "read 截断无效"; fi
"$BIN" --space wb --json read --max-chars 50 >/dev/null 2>&1; eq "read max-chars 过小 rc" "$?" "2"
N1="$("$BIN" --space wb --json evaluate "document.getElementsByTagName('*').length" 2>/dev/null | jget "d['value']")"
eq "read 零 DOM 注入（节点数不变）" "$N1" "$N0"
eq "主世界看不到 __ab（isolated）" "$("$BIN" --space wb --json evaluate "typeof window.__ab" 2>/dev/null | jget "d['value']")" "undefined"

# ---- 3) screenshot --annotate（Rust 端光学标注）+ --target ----
"$BIN" --space wb --json open "$APP" >/dev/null 2>&1
"$BIN" --space wb --json snapshot >/dev/null 2>&1
SHOT="$WORK/annot.png"
AJ="$("$BIN" --space wb --json screenshot --annotate -o "$(cygpath -m "$SHOT")" 2>/dev/null)"
eq "annotate ok" "$(printf '%s' "$AJ" | jget "d['ok']")" "True"
CNT="$(printf '%s' "$AJ" | jget "d['count']")"
if [ "$CNT" -ge 3 ]; then ok "annotate 收集到交互元素 ($CNT)"; else bad "annotate 数量太少 ($CNT)"; fi
has "annotate 返回坐标映射" "$AJ" '"annotations"'
has "annotate 映射含 ref 字段" "$AJ" '"ref":'
if [ -s "$SHOT" ]; then ok "annotate PNG 已落盘"; else bad "annotate PNG 缺失"; fi
PYTHONIOENCODING=utf-8 python - "$SHOT" > "$WORK/px.out" 2>&1 <<'PY'
import sys
from PIL import Image
im = Image.open(sys.argv[1]).convert("RGB")
w, h = im.size
px = im.load()
amber = ink = 0
for y in range(0, h, 2):
    for x in range(0, w, 2):
        r, g, b = px[x, y]
        if r > 180 and 130 < g < 195 and b < 120: amber += 1
        if r < 40 and g < 40 and b < 45: ink += 1
print(f"{w}x{h} amber={amber} ink={ink}")
assert amber > 40, "amber annotation pixels missing"
assert ink > 20, "ink pill pixels missing"
PY
if [ $? -eq 0 ]; then ok "PNG 含琥珀标注 + 黑曜石胶囊 ($(cat "$WORK/px.out"))"; else bad "annotate 像素校验失败: $(cat "$WORK/px.out")"; fi
"$BIN" --space wb --json screenshot --target '#add' -o "$(cygpath -m "$WORK/btn.png")" > "$WORK/btn.json" 2>/dev/null
eq "screenshot --target ok" "$(cat "$WORK/btn.json" | jget "d['ok']")" "True"
PYTHONIOENCODING=utf-8 python - "$WORK/btn.png" > "$WORK/sz.out" 2>&1 <<'PY'
import sys
from PIL import Image
w, h = Image.open(sys.argv[1]).size
print(f"{w}x{h}")
assert 20 <= w <= 600 and 10 <= h <= 300, f"element clip size unexpected: {w}x{h}"
PY
if [ $? -eq 0 ]; then ok "元素截屏尺寸合理 ($(cat "$WORK/sz.out"))"; else bad "元素截屏尺寸异常: $(cat "$WORK/sz.out")"; fi
"$BIN" --space wb --json screenshot --annotate --target '#add' -o "$(cygpath -m "$WORK/conflict.png")" >/dev/null 2>&1; eq "annotate+target 互斥 rc" "$?" "2"
# 滚动后（首屏外）的 --target 仍按文档坐标精准裁剪
"$BIN" --space wb --json open "http://127.0.0.1:$PORT/tall.html" >/dev/null 2>&1
"$BIN" --space wb --json evaluate "window.scrollTo(0, 900)" >/dev/null 2>&1
"$BIN" --space wb --json screenshot --target '#tallbtn' -o "$(cygpath -m "$WORK/tall.png")" >/dev/null 2>&1
PYTHONIOENCODING=utf-8 python - "$WORK/tall.png" > "$WORK/tall.out" 2>&1 <<'PYT'
import sys
from PIL import Image
w, h = Image.open(sys.argv[1]).size
print(f"{w}x{h}")
assert 160 <= w <= 176 and 48 <= h <= 64, f"scrolled clip mismatch: {w}x{h}"
PYT
if [ $? -eq 0 ]; then ok "滚动后 --target 裁剪尺寸仍精准 ($(cat "$WORK/tall.out"))"; else bad "滚动后 --target 裁剪错位: $(cat "$WORK/tall.out")"; fi

# ---- 4) --delta：动作后增量快照 ----
"$BIN" --space wb --json open "$APP" >/dev/null 2>&1
DJ="$("$BIN" --space wb --json click '#add' --delta 2>/dev/null)"
eq "click --delta ok" "$(printf '%s' "$DJ" | jget "d['ok']")" "True"
eq "delta.url_changed=false" "$(printf '%s' "$DJ" | jget "d['delta']['url_changed']")" "False"
has "delta.added 含新增行" "$(printf '%s' "$DJ" | jget "'|'.join(d['delta']['added'])")" "新增第1行"
eq "delta.removed 为空" "$(printf '%s' "$DJ" | jget "len(d['delta']['removed'])")" "0"
has "原动作字段保留（mode）" "$DJ" '"mode"'
TJ="$("$BIN" --space wb --json type '#q' 'abc' --delta 2>/dev/null)"
has "type --delta 含输出变化" "$(printf '%s' "$TJ" | jget "'|'.join(d['delta']['added'])")" "输入:abc"
SJ="$("$BIN" --space wb --json select '#s' 'b' --delta 2>/dev/null)"
has "select --delta 含输出变化" "$(printf '%s' "$SJ" | jget "'|'.join(d['delta']['added'])")" "选:b"
PJ="$("$BIN" --space wb --json press Enter --delta 2>/dev/null)"
eq "press --delta 带 delta 对象" "$(printf '%s' "$PJ" | jget "'delta' in d")" "True"

# ---- 5) back / forward / reload / pdf ----
B="http://127.0.0.1:$PORT/b.html"
"$BIN" --space wb open "$APP" >/dev/null 2>&1
"$BIN" --space wb open "$B" >/dev/null 2>&1
BK="$("$BIN" --space wb --json back 2>/dev/null)"
has "back 回到 app.html" "$(printf '%s' "$BK" | jget "d['url']")" "app.html"
FW="$("$BIN" --space wb --json forward 2>/dev/null)"
has "forward 回到 b.html" "$(printf '%s' "$FW" | jget "d['url']")" "b.html"
RL="$("$BIN" --space wb --json reload 2>/dev/null)"
eq "reload ok" "$(printf '%s' "$RL" | jget "d['ok']")" "True"
PDF="$WORK/out.pdf"
PJ2="$("$BIN" --space wb --json pdf "$(cygpath -m "$PDF")" --landscape 2>/dev/null)"
eq "pdf ok" "$(printf '%s' "$PJ2" | jget "d['ok']")" "True"
eq "pdf 文件头 %PDF-" "$(head -c 5 "$PDF")" "%PDF-"
eq "pdf json bytes == 文件大小" "$(printf '%s' "$PJ2" | jget "d['bytes']")" "$(stat -c %s "$PDF")"
"$BIN" --space nope --json pdf "$(cygpath -m "$WORK/x.pdf")" --scale 9 >/dev/null 2>&1; eq "pdf --scale 越界 rc" "$?" "2"

# ---- 6) 交互式 CLI assert-* + --record ----
"$BIN" --space wb open "$APP" >/dev/null 2>&1
"$BIN" --space wb assert-text --text "控制台" >/dev/null 2>&1; eq "CLI assert-text 整页 rc" "$?" "0"
"$BIN" --space wb assert-text --text "不存在的文本" >/dev/null 2>&1; eq "CLI assert-text 失败 rc" "$?" "1"
"$BIN" --space wb assert-text --text "不存在的文本" --negate >/dev/null 2>&1; eq "assert-text --negate rc" "$?" "0"
"$BIN" --space wb assert-text --target '#out' --text "空" --mode exact >/dev/null 2>&1; eq "assert-text exact rc" "$?" "0"
"$BIN" --space wb assert-text --text "x" --mode fuzzy >/dev/null 2>&1; eq "assert-text 非法 mode rc" "$?" "2"
"$BIN" --space wb assert-url --contains "app.html" >/dev/null 2>&1; eq "assert-url --contains rc" "$?" "0"
"$BIN" --space wb assert-url --regex 'app\.html$' >/dev/null 2>&1; eq "assert-url --regex rc" "$?" "0"
"$BIN" --space wb assert-url >/dev/null 2>&1; eq "assert-url 空参数 rc" "$?" "2"
"$BIN" --space wb assert-selector '#add' >/dev/null 2>&1; eq "assert-selector exists rc" "$?" "0"
"$BIN" --space wb assert-selector '#add' --state count --count 1 >/dev/null 2>&1; eq "assert-selector count rc" "$?" "0"
"$BIN" --space wb assert-selector '#nope' --state exists --negate >/dev/null 2>&1; eq "assert-selector --negate rc" "$?" "0"
"$BIN" --space wb assert-selector '#add' --state bogus >/dev/null 2>&1; eq "assert-selector 非法 state rc" "$?" "2"
AR="$WORK/assertflow.json"
"$BIN" --space wb --record "$(cygpath -m "$AR")" open "$APP" >/dev/null 2>&1
"$BIN" --space wb --record "$(cygpath -m "$AR")" assert-text --text "控制台" >/dev/null 2>&1
"$BIN" --space wb --record "$(cygpath -m "$AR")" assert-selector '#add' >/dev/null 2>&1
AOPS="$(PYTHONIOENCODING=utf-8 python -c "import json,sys;d=json.load(open(sys.argv[1],encoding='utf-8'));print(','.join(s['op'] for s in d['steps']))" "$AR")"
eq "assert-* 可被 --record 录成 flow 步骤" "$AOPS" "open,assert-text,assert-selector"
"$BIN" --space wb flow run "$(cygpath -m "$AR")" >/dev/null 2>&1; eq "录下的 assert flow 可回放 rc" "$?" "0"

# ---- 7) 全命令 @file / --target-file 体验 ----
printf '1+2' > "$WORK/expr.txt"
"$BIN" --space wb --json evaluate "@$(cygpath -m "$WORK/expr.txt")" 2>/dev/null | grep -q '"value":3' && ok "evaluate @file 读表达式" || bad "evaluate @file 失败"
printf '#q' > "$WORK/tgt.txt"
"$BIN" --space wb --json --target-file "$(cygpath -m "$WORK/tgt.txt")" type "hi" 2>/dev/null | grep -q '"ok":true' && ok "type 配 --target-file 可省略 target" || bad "type 省略 target 失败"

printf '#add' > "$WORK/root.txt"
"$BIN" --space wb --json snapshot --root "@$(cygpath -m "$WORK/root.txt")" 2>/dev/null | grep -q '"nodes":' && ok "snapshot --root @file" || bad "snapshot --root @file 失败"
printf '控制台' > "$WORK/txt.txt"
"$BIN" --space wb assert-text --text "@$(cygpath -m "$WORK/txt.txt")" >/dev/null 2>&1; eq "assert-text --text @file rc" "$?" "0"
printf 'b' > "$WORK/val.txt"
"$BIN" --space wb --json select '#s' "@$(cygpath -m "$WORK/val.txt")" 2>/dev/null | grep -q '"ok":true' && ok "select value @file" || bad "select value @file 失败"
"$BIN" --space wb --json wait-for --text "@$(cygpath -m "$WORK/txt.txt")" --timeout-ms 2000 2>/dev/null | grep -q '"ok":true' && ok "wait-for --text @file" || bad "wait-for --text @file 失败"
"$BIN" --space wb --json fetch "$APP" --method POST --body "@$(cygpath -m "$WORK/val.txt")" >/dev/null 2>&1; eq "fetch --body @file 不报参数错" "$?" "0"

echo
echo "waveb: $pass passed, $fail failed"
[ "$fail" = 0 ]
