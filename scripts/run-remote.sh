#!/usr/bin/env bash
# 在 .22 的**交互会话**里跑一个 powershell 脚本（schtasks /IT），轮询日志并打印。
#
# 为什么必须走计划任务：ssh 进来的是非交互会话（session 0），GUI 内核在里面起不来窗口。
#
# 用法：
#   bash scripts/run-remote.sh diag-s2.ps1            # 默认 10 分钟超时
#   bash scripts/run-remote.sh accept-s2.ps1 900
set -uo pipefail

PS1_NAME=${1:?用法: run-remote.sh <xxx.ps1> [超时秒数]}
TIMEOUT=${2:-600}
HOST=${HOST:-yudia@192.168.3.22}
REMOTE=${REMOTE:-C:/Users/yudia/projects/agent-browser}
WINROOT=${WINROOT:-C:\\Users\\yudia\\projects\\agent-browser}
ROOT=$(cd "$(dirname "$0")/.." && pwd)
LOG_LOCAL=${LOG_LOCAL:-$(mktemp)}

gbk() { iconv -c -f GBK -t UTF-8 2>/dev/null; }

# 任务名按脚本名派生，避免两种任务互相覆盖
TASK_NAME="AB_${PS1_NAME%%.ps1}"
TASK_NAME=${TASK_NAME//[^A-Za-z0-9_]/_}
LOG_WIN="$WINROOT\\${PS1_NAME%.ps1}.log"

scp -q "$ROOT/scripts/$PS1_NAME" "$HOST:$REMOTE/scripts/$PS1_NAME" || { echo "scp $PS1_NAME 失败"; exit 1; }
scp -q "$ROOT/scripts/run-task-22.cmd" "$HOST:$REMOTE/scripts/run-task-22.cmd" || { echo "scp run-task-22.cmd 失败"; exit 1; }
# 辅助 JS 片段（探针等）一起同步：PowerShell → Windows 命令行的 quoting 太脆，
# 长表达式一律放文件里再读。
for f in "$ROOT"/scripts/*.js; do
  [ -e "$f" ] && scp -q "$f" "$HOST:$REMOTE/scripts/$(basename "$f")"
done
printf '%s\r\n' "$PS1_NAME" | ssh "$HOST" "more > \"$WINROOT\\scripts\\task.target\"" >/dev/null 2>&1

ssh "$HOST" "schtasks /Create /TN $TASK_NAME /TR \"$WINROOT\\scripts\\run-task-22.cmd\" /SC ONCE /ST 23:59 /SD 2099/12/31 /IT /RL HIGHEST /F && schtasks /Run /TN $TASK_NAME" 2>&1 | gbk | tr -d '\r' | grep -v WARNING

waited=0
while [ "$waited" -lt "$TIMEOUT" ]; do
  sleep 8
  waited=$((waited + 8))
  out=$(ssh "$HOST" "if exist \"$LOG_WIN\" (type \"$LOG_WIN\") else (echo NO_LOG_YET)" 2>/dev/null | gbk | tr -d '\r')
  if printf '%s' "$out" | grep -q "^TASKEXIT="; then
    printf '%s\n' "$out"
    printf '%s\n' "$out" > "$LOG_LOCAL"
    printf '%s' "$out" | grep -q "^TASKEXIT=0" && exit 0
    exit 1
  fi
  printf '…%ss\n' "$waited"
done

echo "== 超时：$LOG_WIN 没有出现 TASKEXIT 行"
ssh "$HOST" "if exist \"$LOG_WIN\" (type \"$LOG_WIN\") else (echo NO_LOG)" 2>&1 | gbk | tr -d '\r'
exit 1
