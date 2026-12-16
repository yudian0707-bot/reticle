#!/usr/bin/env bash
# 把本机构建好的二进制 + 夹具 + 验收脚本同步到 .22（Alma 自己的干活机），
# 浏览器一律在那台上跑，绝不在用户的机器上弹窗口。
#
# 用法： bash scripts/deploy-22.sh
set -euo pipefail

HOST=${HOST:-yudia@192.168.3.22}
REMOTE=${REMOTE:-C:/Users/yudia/projects/agent-browser}
ROOT=$(cd "$(dirname "$0")/.." && pwd)

if [ ! -f "$ROOT/target/release/agent-browser.exe" ]; then
  echo "先 cargo build --release" >&2
  exit 1
fi

ssh "$HOST" "mkdir \"C:\\Users\\yudia\\projects\\agent-browser\\target\\release\" 2>nul & mkdir \"C:\\Users\\yudia\\projects\\agent-browser\\tests\\fixtures\" 2>nul & mkdir \"C:\\Users\\yudia\\projects\\agent-browser\\scripts\" 2>nul & mkdir \"C:\\Users\\yudia\\projects\\agent-browser\\skills\\agent-browser\" 2>nul & mkdir \"C:\\Users\\yudia\\projects\\agent-browser\\docs\" 2>nul & echo dirs-ok" 2>/dev/null || true

scp -q "$ROOT/target/release/agent-browser.exe"     "$HOST:$REMOTE/target/release/agent-browser.exe"
if [ -f "$ROOT/target/release/agent-browser-gui.exe" ]; then
  scp -q "$ROOT/target/release/agent-browser-gui.exe" "$HOST:$REMOTE/target/release/agent-browser-gui.exe"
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
scp -q "$ROOT/README.md"                        "$HOST:$REMOTE/README.md"
scp -q "$ROOT/docs/protocol.md"                 "$HOST:$REMOTE/docs/protocol.md"
scp -q "$ROOT/scripts/mcp_client.py"             "$HOST:$REMOTE/scripts/mcp_client.py"
scp -q "$ROOT/scripts/run-accept-22.cmd"         "$HOST:$REMOTE/scripts/run-accept-22.cmd"
scp -q "$ROOT/scripts/run-accept-s2.cmd"         "$HOST:$REMOTE/scripts/run-accept-s2.cmd"
scp -q "$ROOT/scripts/run-accept-s3.cmd"         "$HOST:$REMOTE/scripts/run-accept-s3.cmd"
scp -q "$ROOT/scripts/run-accept-s4.cmd"         "$HOST:$REMOTE/scripts/run-accept-s4.cmd"
scp -q "$ROOT/scripts/run-accept-s5.cmd"         "$HOST:$REMOTE/scripts/run-accept-s5.cmd"
scp -q "$ROOT/scripts/run-accept-s6.cmd"         "$HOST:$REMOTE/scripts/run-accept-s6.cmd"
scp -q "$ROOT/skills/agent-browser/SKILL.md"     "$HOST:$REMOTE/skills/agent-browser/SKILL.md"
scp -q "$ROOT/scripts/run-task-22.cmd"           "$HOST:$REMOTE/scripts/run-task-22.cmd"
scp -q "$ROOT/scripts/kill-kernels.ps1"          "$HOST:$REMOTE/scripts/kill-kernels.ps1"
# 验收脚本里用到的 JS 片段（长表达式一律放文件，避免 Windows 命令行 quoting 问题）
for f in "$ROOT"/scripts/*.js; do
  [ -e "$f" ] && scp -q "$f" "$HOST:$REMOTE/scripts/$(basename "$f")"
done
scp -q "$ROOT/tests/fixtures/s2-annotations.json" "$HOST:$REMOTE/tests/fixtures/s2-annotations.json"

echo "已部署到 $HOST:$REMOTE"
