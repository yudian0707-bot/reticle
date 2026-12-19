#!/usr/bin/env bash
# ab —— Alma 自己用的 agent-browser 快通道
#
# 为什么不用 `ssh yudia@192.168.3.22 "agent-browser ..."`：
#   Windows 的 OpenSSH 客户端**不支持 ControlMaster 复用**，每条命令都要重新握手。
#   实测：ssh 空命令往返 400ms，而浏览器本身经 serve 只要 53ms —— 87% 的时间花在
#   建连接上，不是花在干活上。
#
# 所以这里走：本机 ssh 端口隧道（开一次常驻） → 直接 POST 到 .22 上 serve 的
# /cmd/<op>?raw=1（raw = 只要正文，不要 JSON 信封，这样脚本里连 JSON 解析器都不用起；
# Windows 上 python 冷启动 250-300ms，比浏览器还慢）。
#
# 实测（.22 上 Hacker News 页面）：
#   旧路 ssh + CLI   title 430ms   snapshot 750ms
#   ab.sh            title  30ms   snapshot 300ms
#
# 用法：
#   scripts/ab.sh title | url | tabs | spaces
#   scripts/ab.sh open <url>
#   scripts/ab.sh snapshot [text|json] [page|viewport] [diff]
#   scripts/ab.sh click <ref|@ref|css=..|role=..|href=..>
#   scripts/ab.sh type <target> <text...>
#   scripts/ab.sh press <Key>
#   scripts/ab.sh scroll <up|down|top|bottom|N>
#   scripts/ab.sh wait-for <selector|文本> [超时ms]
#   scripts/ab.sh eval <js 表达式>
#   scripts/ab.sh screenshot [保存路径]
#   scripts/ab.sh raw '<完整 op JSON>'
#
# 环境：SPACE=alma  AB22=yudia@192.168.3.22  AB_PORT=8787
set -uo pipefail

HOST=${AB22:-yudia@192.168.3.22}
PORT=${AB_PORT:-8787}
SPACE=${SPACE:-alma}
BASE="http://127.0.0.1:${PORT}"

# 每次调用都先探一次 /health 要花 80ms（Windows 上起一个 curl 进程就这么贵），
# 而这条路径本来就该「一直通着」。所以：直接打；连不上再补隧道/serve，然后重试一次。
ensure_link() {
  pkill -f "ssh .*-L ${PORT}:127.0.0.1:${PORT}" >/dev/null 2>&1
  ssh -f -N -o ExitOnForwardFailure=yes -o ConnectTimeout=8 \
      -L "${PORT}:127.0.0.1:${PORT}" "$HOST" >/dev/null 2>&1
  # 隧道起来了但远端 serve 可能没跑（.22 上常驻计划任务 ABServe）
  if ! curl -s --max-time 3 "${BASE}/health" >/dev/null 2>&1; then
    ssh -o ConnectTimeout=8 "$HOST" "schtasks /Run /TN ABServe" >/dev/null 2>&1
    for _ in $(seq 1 20); do
      curl -s --max-time 2 "${BASE}/health" >/dev/null 2>&1 && return 0
      sleep 0.5
    done
  fi
  return 0
}

# JSON 字符串转义（只需处理引号/反斜杠/换行，够用；不用起 python）
esc() {
  local s=$1
  s=${s//\\/\\\\}
  s=${s//\"/\\\"}
  s=${s//$'\n'/\\n}
  s=${s//$'\t'/\\t}
  printf '%s' "$s"
}

cmd=${1:-}; shift || true

case "$cmd" in
  title)  op='{"op":"title"}' ;;
  url)    op='{"op":"url"}' ;;
  tabs)   op='{"op":"tabs"}' ;;
  spaces) op='{"op":"spaces"}' ;;
  open)   op=$(printf '{"op":"open","url":"%s"}' "$(esc "${1:?用法: ab open <url>}")") ;;
  snapshot)
    fmt=${1:-text}; scope=${2:-page}; diff=${3:-false}
    op=$(printf '{"op":"snapshot","format":"%s","scope":"%s","diff":%s}' "$fmt" "$scope" "$diff") ;;
  click)
    t=${1:?用法: ab click <target>}; d=${2:-false}
    op=$(printf '{"op":"click","target":"%s","diff":%s}' "$(esc "$t")" "$d") ;;
  type)
    t=${1:?用法: ab type <target> <text>}; shift
    op=$(printf '{"op":"type","target":"%s","text":"%s","diff":false}' "$(esc "$t")" "$(esc "$*")") ;;
  press)  op=$(printf '{"op":"press","key":"%s","diff":false}' "${1:?用法: ab press <Key>}") ;;
  scroll) op=$(printf '{"op":"scroll","direction":"%s","diff":false}' "${1:?用法: ab scroll <dir>}") ;;
  wait-for)
    s=${1:?用法: ab wait-for <selector|文本> [超时ms]}; ms=${2:-10000}
    case "$s" in
      *[.#\[]*) op=$(printf '{"op":"wait-for","selector":"%s","timeout_ms":%s}' "$(esc "$s")" "$ms") ;;
      *)        op=$(printf '{"op":"wait-for","text":"%s","timeout_ms":%s}'     "$(esc "$s")" "$ms") ;;
    esac ;;
  eval|evaluate)
    op=$(printf '{"op":"evaluate","expression":"%s"}' "$(esc "${1:?用法: ab eval <js>}")") ;;
  fingerprint)
    # 反爬自检：看自己露没露。只读页面里的现成字段，不改任何东西。
    fp='JSON.stringify({webdriver:navigator.webdriver,languages:navigator.languages,lang:navigator.language,plugins:navigator.plugins.length,chrome:typeof window.chrome,ua:navigator.userAgent,tz:Intl.DateTimeFormat().resolvedOptions().timeZone,tzOff:new Date().getTimezoneOffset(),locale:Intl.DateTimeFormat().resolvedOptions().locale,hw:navigator.hardwareConcurrency,mem:navigator.deviceMemory||null,perm:(typeof Notification!=="undefined"?Notification.permission:"n/a"),gl:(()=>{try{const c=document.createElement("canvas");const g=c.getContext("webgl");const e=g&&g.getExtension("WEBGL_debug_renderer_info");return g?(e?g.getParameter(e.UNMASKED_VENDOR_WEBGL)+" | "+g.getParameter(e.UNMASKED_RENDERER_WEBGL):g.getParameter(g.VENDOR)):"no-webgl"}catch(x){return "err"}})(),stealth:!!window.__abStealth})'
    op=$(printf '{"op":"evaluate","expression":"%s"}' "$(esc "$fp")") ;;
  screenshot)
    if [ -n "${1:-}" ]; then op=$(printf '{"op":"screenshot","out":"%s"}' "$(esc "$1")")
    else op='{"op":"screenshot"}'; fi ;;
  raw)
    op=${1:?用法: ab raw '<op json>'} ;;
  *)
    sed -n '2,38p' "$0" | sed 's/^# \{0,1\}//'
    exit 2 ;;
esac

name="$cmd"; [ "$name" = "evaluate" ] && name=eval
[ "$name" = "eval" ] && name=evaluate
[ "$name" = "fingerprint" ] && name=evaluate

body=$(printf '{"space":"%s","allow":[],"approve":null,"json":false,"op":%s}' "$SPACE" "$op")

# 正文写进临时文件再 --data-binary @：直接走命令行参数会被 Windows 的控制台码页
# 转一道，中文会变成非法 UTF-8（实测报 "invalid unicode code point"）。
bodyfile=$(mktemp 2>/dev/null || echo "/tmp/ab.$$.json")
printf '%s' "$body" > "$bodyfile"

# -w 把 HTTP 状态码追加到末行，用它映射 CLI 的退出码语义
post() {
  curl -s --max-time 120 -w $'\n%{http_code}' -X POST "${BASE}/cmd/${name}?raw=1" \
       -H "Content-Type: application/json" --data-binary "@${bodyfile}" 2>/dev/null
}
resp=$(post)
if [ -z "${resp##*$'\n'}" ] || [ "${resp##*$'\n'}" = "000" ]; then
  ensure_link
  resp=$(post)
fi
rm -f "$bodyfile"
code=${resp##*$'\n'}
text=${resp%$'\n'*}
printf '%s' "$text"
case "$code" in
  200) exit 0 ;;
  400) exit 2 ;;
  404) exit 4 ;;
  503) exit 3 ;;
  *)   exit 1 ;;
esac
