#!/usr/bin/env bash
# dev 树的隔离默认值（只存在于 dev worktree，不会进主树）。
#
# 为什么需要它：`accept-22.sh` / `deploy-22.sh` 在 dev 树里必须
#   * 部署到 dev 根（不碰主树目录），
#   * 让 .22 上的 CLI 用独立的 AGENT_BROWSER_HOME（否则 profile/Space 锁/状态文件
#     会和主树验收互相打架），
#   * 用不同的本地验收端口与 GUI 端口（主树验收占着 18095-18099 / 18105）。
# 手工敲一遍变量容易漏（漏 AGENT_BROWSER_HOME 时 deploy-22.sh 会删掉 ab-env.cmd，
# 后续 CLI 就落回默认 home —— 实测踩过），所以固化在这里，两个脚本都会 source 它。
#
# 主树没有这个文件，行为完全不变。

export REMOTE=${REMOTE:-C:/Users/yudia/projects/agent-browser-dev}
export WINROOT=${WINROOT:-C:\\Users\\yudia\\projects\\agent-browser-dev}
export AGENT_BROWSER_HOME=${AGENT_BROWSER_HOME:-C:\\Users\\yudia\\ab-dev-home}
export AB_PORT_S3=${AB_PORT_S3:-18199}
export AB_PORT_S4=${AB_PORT_S4:-18197}
export AB_PORT_S5=${AB_PORT_S5:-18196}
export AB_PORT_S6=${AB_PORT_S6:-18195}
export AB_GUI_PORT=${AB_GUI_PORT:-18205}
