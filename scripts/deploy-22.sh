#!/usr/bin/env bash
# 把本机构建好的二进制 + 夹具 + 验收脚本同步到 .22（Alma 自己的干活机），
# 浏览器一律在那台上跑，绝不在用户的机器上弹窗口。
#
# 用法： bash scripts/deploy-22.sh
set -euo pipefail

ROOT=$(cd "$(dirname "$0")/.." && pwd)

# dev worktree 可选带的隔离默认值（主树没有这个文件，行为不变）。
# 必须在下面这些默认值**之前** source，否则 REMOTE 会先被主树路径填上。
# 隔离默认值只在 dev worktree（目录名以 -dev 结尾）生效；主树行为完全不变。
case "$(basename "$ROOT")" in
  *-dev)
    if [ -f "$ROOT/scripts/dev-env.sh" ]; then
      # shellcheck disable=SC1091
      . "$ROOT/scripts/dev-env.sh"
    fi
    ;;
esac

HOST=${HOST:-yudia@192.168.3.22}
REMOTE=${REMOTE:-C:/Users/yudia/projects/agent-browser}
# WINROOT 默认由 REMOTE 推出（同一条路径的 Windows 写法），这样只覆盖 REMOTE 就够了。
WINROOT=${WINROOT:-${REMOTE//\//\\}}

if [ ! -f "$ROOT/target/release/agent-browser.exe" ]; then
  echo "先 cargo build --release" >&2
  exit 1
fi

ssh "$HOST" "mkdir \"$WINROOT\\target\\release\" 2>nul & mkdir \"$WINROOT\\tests\\fixtures\" 2>nul & mkdir \"$WINROOT\\scripts\" 2>nul & mkdir \"$WINROOT\\skills\\agent-browser\" 2>nul & mkdir \"$WINROOT\\docs\" 2>nul & echo dirs-ok" 2>/dev/null || true

# 直接覆盖会被锁 / 杀软扫描挡住（实测 "dest open ... Failure"，而 tasklist 里其实没有进程）。
# 传成 .new 再 move /Y：move 在同一卷上是改名，只要目标没有被执行中的映像映射就能成功。
scp -q "$ROOT/target/release/agent-browser.exe"     "$HOST:$REMOTE/target/release/agent-browser.new.exe" || {
  echo "scp 失败（可能被杀软扫描占用），3 秒后重试一次" >&2; sleep 3
  scp -q "$ROOT/target/release/agent-browser.exe"   "$HOST:$REMOTE/target/release/agent-browser.new.exe"
}
ssh "$HOST" "move /Y \"$WINROOT\\target\\release\\agent-browser.new.exe\" \"$WINROOT\\target\\release\\agent-browser.exe\"" >/dev/null 2>&1 || {
  echo "move 失败：远端 exe 仍被占用（先关掉该部署根下还在跑的 CLI）" >&2; exit 1
}
if [ -f "$ROOT/target/release/agent-browser-gui.exe" ]; then
  # 同 CLI：传 .new 再 move，避免 GUI 进程占着映像时覆盖失败。
  scp -q "$ROOT/target/release/agent-browser-gui.exe" "$HOST:$REMOTE/target/release/agent-browser-gui.new.exe"
  ssh "$HOST" "move /Y \"$WINROOT\\target\\release\\agent-browser-gui.new.exe\" \"$WINROOT\\target\\release\\agent-browser-gui.exe\"" >/dev/null 2>&1 || true
fi
scp -q "$ROOT/tests/fixtures/form.html"          "$HOST:$REMOTE/tests/fixtures/form.html"
scp -q "$ROOT/tests/fixtures/spa.html"           "$HOST:$REMOTE/tests/fixtures/spa.html"
scp -q "$ROOT/tests/fixtures/busy.html"          "$HOST:$REMOTE/tests/fixtures/busy.html"
scp -q "$ROOT/scripts/accept-s1.ps1"             "$HOST:$REMOTE/scripts/accept-s1.ps1"
scp -q "$ROOT/scripts/accept-s2.ps1"             "$HOST:$REMOTE/scripts/accept-s2.ps1"
scp -q "$ROOT/scripts/accept-s3.ps1"             "$HOST:$REMOTE/scripts/accept-s3.ps1"
scp -q "$ROOT/scripts/accept-s4.ps1"             "$HOST:$REMOTE/scripts/accept-s4.ps1"
scp -q "$ROOT/scripts/accept-s5.ps1"             "$HOST:$REMOTE/scripts/accept-s5.ps1"
scp -q "$ROOT/scripts/accept-s6.ps1"             "$HOST:$REMOTE/scripts/accept-s6.ps1"
scp -q "$ROOT/scripts/accept-serve.ps1"          "$HOST:$REMOTE/scripts/accept-serve.ps1"
scp -q "$ROOT/scripts/accept-s7.ps1"             "$HOST:$REMOTE/scripts/accept-s7.ps1"
scp -q "$ROOT/scripts/accept-s8.ps1"             "$HOST:$REMOTE/scripts/accept-s8.ps1"
scp -q "$ROOT/README.md"                        "$HOST:$REMOTE/README.md"
scp -q "$ROOT/docs/protocol.md"                 "$HOST:$REMOTE/docs/protocol.md"
scp -q "$ROOT/scripts/mcp_client.py"             "$HOST:$REMOTE/scripts/mcp_client.py"
scp -q "$ROOT/scripts/run-accept-22.cmd"         "$HOST:$REMOTE/scripts/run-accept-22.cmd"
scp -q "$ROOT/scripts/run-accept-s2.cmd"         "$HOST:$REMOTE/scripts/run-accept-s2.cmd"
scp -q "$ROOT/scripts/run-accept-s3.cmd"         "$HOST:$REMOTE/scripts/run-accept-s3.cmd"
scp -q "$ROOT/scripts/run-accept-s4.cmd"         "$HOST:$REMOTE/scripts/run-accept-s4.cmd"
scp -q "$ROOT/scripts/run-accept-s5.cmd"         "$HOST:$REMOTE/scripts/run-accept-s5.cmd"
scp -q "$ROOT/scripts/run-accept-s6.cmd"         "$HOST:$REMOTE/scripts/run-accept-s6.cmd"
scp -q "$ROOT/scripts/run-accept-s7.cmd"        "$HOST:$REMOTE/scripts/run-accept-s7.cmd"
scp -q "$ROOT/scripts/run-accept-s8.cmd"        "$HOST:$REMOTE/scripts/run-accept-s8.cmd"
scp -q "$ROOT/scripts/accept-ttl.ps1"            "$HOST:$REMOTE/scripts/accept-ttl.ps1"
scp -q "$ROOT/scripts/run-accept-ttl.cmd"        "$HOST:$REMOTE/scripts/run-accept-ttl.cmd"
scp -q "$ROOT/skills/agent-browser/SKILL.md"     "$HOST:$REMOTE/skills/agent-browser/SKILL.md"
scp -q "$ROOT/scripts/run-task-22.cmd"           "$HOST:$REMOTE/scripts/run-task-22.cmd"
scp -q "$ROOT/scripts/kill-kernels.ps1"          "$HOST:$REMOTE/scripts/kill-kernels.ps1"
# 验收脚本里用到的 JS 片段（长表达式一律放文件，避免 Windows 命令行 quoting 问题）
for f in "$ROOT"/scripts/*.js; do
  [ -e "$f" ] && scp -q "$f" "$HOST:$REMOTE/scripts/$(basename "$f")"
done
scp -q "$ROOT/tests/fixtures/s2-annotations.json" "$HOST:$REMOTE/tests/fixtures/s2-annotations.json"

# 可选：给这个部署根写一份环境片段（AGENT_BROWSER_HOME / 验收端口）。
# 主树部署时这些变量不设置，片段会被删除，行为保持与以前完全一致。
ENV_FILE="$ROOT/.deploy-env.cmd"
ENV_KEYS="AGENT_BROWSER_HOME AB_LOCAL_PORT AB_GUI_PORT AB_PORT_S3 AB_PORT_S4 AB_PORT_S5 AB_PORT_S6"
ENV_ANY=0
for k in $ENV_KEYS; do eval "v=\${$k:-}"; [ -n "$v" ] && ENV_ANY=1; done
if [ "$ENV_ANY" = "1" ]; then
  {
    echo "@echo off"
    for k in $ENV_KEYS; do
      eval "v=\${$k:-}"
      [ -n "$v" ] && echo "set $k=$v"
    done
  } > "$ENV_FILE"
  scp -q "$ENV_FILE" "$HOST:$REMOTE/scripts/ab-env.cmd"
  rm -f "$ENV_FILE"
  echo "已写入 ab-env.cmd（AGENT_BROWSER_HOME=${AGENT_BROWSER_HOME:-<未设置>} AB_LOCAL_PORT=${AB_LOCAL_PORT:-<默认>} AB_GUI_PORT=${AB_GUI_PORT:-<默认>}）"
else
  ssh "$HOST" "if exist \"$WINROOT\\scripts\\ab-env.cmd\" del /q \"$WINROOT\\scripts\\ab-env.cmd\"" 2>/dev/null || true
fi

echo "已部署到 $HOST:$REMOTE"
