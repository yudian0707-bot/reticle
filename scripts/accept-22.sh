#!/usr/bin/env bash
# 一条命令跑完一期验收：部署 → 注册/触发交互会话里的计划任务 → 轮询日志 → 打印结果。
#
# 为什么不用 `ssh host "reticle ..."` 直接在 ssh 会话里跑：
# ssh 进来的是**非交互会话**（session 0），GUI 内核（Edge/Chrome）在里面起不来窗口，
# CDP 也不稳定。所以验收交给 schtasks /IT（/IT = 只在 worker 已登录的交互会话里运行）。
#
# 用法：
#   bash scripts/accept-22.sh            # S1 验收（五条判据）
#   bash scripts/accept-22.sh s2         # S2 验收（四条判据 + 三条附加项）
#   SKIP_DEPLOY=1 bash scripts/accept-22.sh s2
set -uo pipefail

MODE=${1:-s1}
case "$MODE" in
  s1)
    PS_NAME=accept-s1.ps1
    CMD_NAME=run-accept-22.cmd
    TASK_NAME=AB_ACCEPT
    LOG_WIN_NAME=accept.log
    DESC="S1"
    ;;
  s2)
    PS_NAME=accept-s2.ps1
    CMD_NAME=run-accept-s2.cmd
    TASK_NAME=AB_ACCEPT2
    LOG_WIN_NAME=accept-s2.log
    DESC="S2"
    ;;
  s3)
    PS_NAME=accept-s3.ps1
    CMD_NAME=run-accept-s3.cmd
    TASK_NAME=AB_ACCEPT3
    LOG_WIN_NAME=accept-s3.log
    DESC="S3"
    ;;
  s4)
    PS_NAME=accept-s4.ps1
    CMD_NAME=run-accept-s4.cmd
    TASK_NAME=AB_ACCEPT4
    LOG_WIN_NAME=accept-s4.log
    DESC="S4"
    ;;
  s5)
    PS_NAME=accept-s5.ps1
    CMD_NAME=run-accept-s5.cmd
    TASK_NAME=AB_ACCEPT5
    LOG_WIN_NAME=accept-s5.log
    DESC="S5"
    ;;
  s6)
    PS_NAME=accept-s6.ps1
    CMD_NAME=run-accept-s6.cmd
    TASK_NAME=AB_ACCEPT6
    LOG_WIN_NAME=accept-s6.log
    DESC="S6"
    ;;
  s7)
    PS_NAME=accept-s7.ps1
    CMD_NAME=run-accept-s7.cmd
    TASK_NAME=AB_ACCEPT7
    LOG_WIN_NAME=accept-s7.log
    DESC="S7"
    ;;
  s8)
    PS_NAME=accept-s8.ps1
    CMD_NAME=run-accept-s8.cmd
    TASK_NAME=AB_ACCEPT8
    LOG_WIN_NAME=accept-s8.log
    DESC="S8"
    ;;
  ttl)
    PS_NAME=accept-ttl.ps1
    CMD_NAME=run-accept-ttl.cmd
    TASK_NAME=AB_ACCEPTTTL
    LOG_WIN_NAME=accept-ttl.log
    DESC="TTL 回收"
    ;;
  *)
    echo "用法: $0 [s1|s2|s3|s4|s5|s6|ttl]" >&2
    exit 2
    ;;
esac

ROOT=$(cd "$(dirname "$0")/.." && pwd)

# dev worktree 可选带的隔离默认值（主树没有这个文件，行为不变）。
# 必须在 HOST/REMOTE/WINROOT 的默认值之前 source。
# 隔离默认值只在 dev worktree（目录名以 -dev 结尾）生效；主树行为完全不变。
case "$(basename "$ROOT")" in
  *-dev)
    if [ -f "$ROOT/scripts/dev-env.sh" ]; then
      # shellcheck disable=SC1091
      . "$ROOT/scripts/dev-env.sh"
    fi
    ;;
esac

HOST=${HOST:-${RETICLE_BUILD_USER:-user}@${RETICLE_BUILD_HOST:-192.0.2.22}}
REMOTE=${REMOTE:-C:/Users/worker/projects/reticle}
WINROOT=${WINROOT:-${REMOTE//\//\\}}

# 计划任务名带上部署根指纹：主树与 dev 树同时用一台机器时，不会互相覆盖任务/日志。
if [ "$REMOTE" != "C:/Users/worker/projects/reticle" ]; then
  SUFFIX=$(printf '%s' "$REMOTE" | cksum | cut -d' ' -f1)
  TASK_NAME="${TASK_NAME}_D${SUFFIX}"
fi

# .22 的默认 shell 是 cmd.exe，中文输出是 GBK；用 -c 吞掉转换不了的残字节，
# 避免 iconv 在截断的多字节字符上直接失败。
gbk() { iconv -c -f GBK -t UTF-8 2>/dev/null; }

if [ "${SKIP_DEPLOY:-0}" != "1" ]; then
  # .22 上还在跑的 reticle.exe / 内核会锁住文件导致 scp 失败，先清掉。
  # 只清**本次验收这两个 Space** 的内核：换内核到 Chrome 之后，`taskkill /IM chrome.exe`
  # 会把机器上任何别人正在用的 Chrome 一起杀掉（.22 上还有人工留着的 warm Space）。
  echo "== 清本部署根自己的残留（不碰别人的 CLI / 内核）"
  scp -q "$ROOT/scripts/kill-kernels.ps1" "$HOST:$REMOTE/scripts/kill-kernels.ps1"
  # -Root 限定在本次部署根：同一台机器上另一会话的 CLI/内核不会被误杀。
  ssh "$HOST" "powershell -NoProfile -ExecutionPolicy Bypass -File $WINROOT\\\\scripts\\\\kill-kernels.ps1 -Root \"$WINROOT\" -Spaces accept-s1,accept-s2,accept,accept-s3,accept-s4,accept-s5,accept-s6,s3a,s3b,s3c,s5gui,s6,ttla,ttlb,ttlc,ttlsmoke" 2>&1 | gbk | tr -d '\r'
  bash "$ROOT/scripts/deploy-22.sh" || { echo "部署失败，停止"; exit 1; }
fi
scp -q "$ROOT/scripts/$CMD_NAME" "$HOST:$REMOTE/scripts/$CMD_NAME" || exit 1

echo "== 触发计划任务 $TASK_NAME（/IT，交互会话，跑 $PS_NAME）"
ssh "$HOST" "schtasks /Create /TN $TASK_NAME /TR \"$WINROOT\\scripts\\$CMD_NAME\" /SC ONCE /ST 23:59 /SD 2099/12/31 /IT /RL HIGHEST /F && schtasks /Run /TN $TASK_NAME" 2>&1 | gbk | tr -d '\r'

LOG_WIN="$WINROOT\\$LOG_WIN_NAME"
for i in $(seq 1 90); do
  sleep 10
  out=$(ssh "$HOST" "if exist \"$LOG_WIN\" (type \"$LOG_WIN\") else (echo NO_LOG_YET)" 2>/dev/null | gbk | tr -d '\r')
  if printf '%s' "$out" | grep -q "^EXITCODE="; then
    printf '%s\n' "$out"
    if printf '%s' "$out" | grep -q "^EXITCODE=0"; then
      echo "== $DESC 验收：全部判据通过"
      exit 0
    fi
    echo "== $DESC 验收：至少一条判据失败（见上）"
    exit 1
  fi
  printf '…等待验收完成（%s/90）\n' "$i"
done

echo "== 超时：$LOG_WIN_NAME 15 分钟内没有出现 EXITCODE 行"
ssh "$HOST" "if exist \"$LOG_WIN\" (type \"$LOG_WIN\") else (echo NO_LOG)" 2>&1 | gbk | tr -d '\r'
exit 1
