<div align="center">
  <img src="assets/banner.svg" alt="reticle — 给 agent 用的浏览器外壳" width="100%">
</div>

<p align="center">
  <a href="https://github.com/yudian0707-bot/reticle/actions/workflows/ci.yml"><img alt="CI" src="https://github.com/yudian0707-bot/reticle/actions/workflows/ci.yml/badge.svg"></a>
  <a href="https://github.com/yudian0707-bot/reticle/releases/latest"><img alt="latest release" src="https://img.shields.io/github/v/release/yudian0707-bot/reticle?color=D7A052&label=release"></a>
  <a href="LICENSE"><img alt="license" src="https://img.shields.io/github/license/yudian0707-bot/reticle?color=3B4148"></a>
  <img alt="platform" src="https://img.shields.io/badge/platform-Windows%20x64-3B4148">
  <img alt="rust" src="https://img.shields.io/badge/rust-1.80%2B-3B4148">
</p>

<p align="center">
  <a href="README.md">English</a> ·
  <a href="docs/protocol.md">工具契约</a> ·
  <a href="docs/DESIGN.md">设计规范</a> ·
  <a href="CHANGELOG.md">更新日志</a> ·
  <a href="docs/ROADMAP.md">路线图</a>
</p>

**reticle（准星）** 通过 CDP 驱动真实的 Chrome / Edge 内核，把页面压成一份 agent 能读的紧凑快照（带稳定的 `ref` 目标）——页面察觉不到注入，危险动作有闸门，每个 Space 各自隔离。

## 为什么是 reticle

- **真浏览器、真指纹。** 驱动你机器上已有的 Chrome / Edge，或安装包自带的 Chromium 162 内核。没有自绘渲染器。
- **给 LLM 读的快照。** 一份紧凑的文本树 + 稳定的 `ref` 目标，可 `--diff`，token 紧时 `--scope viewport` 只看视口。
- **页面看不见。** 快照引擎与动作探针都跑在命名 isolated world 里：`Object.keys(window).filter(k => k.startsWith('__ab'))` 是 `[]`。页面脚本既看不到也污染不了。
- **用你的浏览器、你的登录态。** `reticle connect 9222` 接管你已经登录的浏览器——而且永不杀它。
- **为 agent 而生。** MCP `2026-07-28`（stdio / Streamable HTTP）、20 个带注解的工具、危险动作的 MRTR 审批、allowlist 与审批闸门、一份 agent skill。
- **一台机器，多个 Space。** 每个 Space 独立内核进程、独立 profile、独立调试端口；空闲的自动回收。

## 一次会话

```console
$ reticle --space work open https://shop.example.com/checkout
$ reticle --space work snapshot

# Checkout
https://shop.example.com/checkout · 5 nodes · refs=3
heading "Checkout"
textbox "Email" [ref=1000, value="ada@example.com"]
checkbox "Save this card" [ref=1001]
text "Save this card"
button "Pay now" [ref=1002]

$ reticle --space work click 1002
{"ok":false,"kind":"blocked","exit_code":5,"error":"安全闸门拒绝: ref=1002（付款/删除类操作）…"}

$ reticle --space work click 1002 --approve true
{"ok":true,"space":"work","target":"1002","mode":"mouse","tag":"BUTTON","name":"Pay now"}
```

ref 由 `snapshot` 分配并绑定到当前文档：页面一跳转，旧 ref 一律拒绝（`ref-unknown`），绝不按名字猜替身。

## 安装

**一行命令（PowerShell）** —— 下载 `reticle.exe`、加进 PATH、安装 agent skill、打印 MCP 配置：

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -c "irm https://github.com/yudian0707-bot/reticle/releases/latest/download/install.ps1 | iex"
```

**或者从 [Releases](https://github.com/yudian0707-bot/reticle/releases/latest) 挑一个：**

| 文件 | 说明 |
|------|------|
| `reticle-setup-0.7.0.exe` | **完整安装包**（~283 MB）—— 自带 Chromium 162 内核；装到 `%LOCALAPPDATA%\Programs\reticle`，写 PATH，设 `RETICLE_KERNEL`，可干净卸载 |
| `reticle-setup-0.7.0-lite.exe` | **精简安装包**（~5.6 MB）—— 只有 `reticle.exe`，用系统的 Chrome / Edge |
| `reticle-win-x64.zip` | **免安装便携包**（~400 MB）—— 解压即用 |

<details>
<summary>沙箱权限 · 代码签名 · 从源码构建</summary>

- 便携包用户：自带内核若报 *Sandbox cannot access executable*，跑一次 `kernel-permissions.cmd`。
- 发布二进制用自签证书（`CN=reticle (self-signed)`）签名，Windows 会显示"未知发布者"；信任一次即可：
  `certutil -user -addstore Root installer\reticle-codesign.cer`。
- 安装包由 [`installer/reticle.iss`](installer/reticle.iss)（Inno Setup）经 `installer\build.ps1 [-All]` 构建；重新签名用 `installer\sign.ps1`。
- 从源码构建（Rust 1.80+）：`cargo build --release`。

</details>

## 接进你的 agent

```bash
claude mcp add reticle -- reticle mcp --space work
codex mcp add  reticle -- reticle mcp --space work
```

```json
{"mcpServers":{"reticle":{"command":"reticle","args":["mcp","--space","work"]}}}
```

- **20 个工具** —— `open snapshot click type press scroll wait_for screenshot evaluate tabs spaces cdp_raw hover dblclick drag select upload dialog fetch script` —— 每个都带 `annotations` 与 `outputSchema`。
- **MRTR 审批** —— 危险 `click` / `dblclick` 在客户端声明 `elicitation` 时返回 `resultType:"input_required"` + 带签名的 `requestState`；批准后重试才执行，篡改 state 回 `-32602`，未声明能力的客户端仍走 blocked（退出码 5）。
- **Streamable HTTP** —— `reticle mcp --http --port 8788 --token <t>`，单端点 `POST /mcp`。
- **Skills over MCP（SEP-2640）** —— `skill://reticle/SKILL.md`，`skills/list` 与 `skills/get`。

完整契约见 [`docs/protocol.md`](docs/protocol.md)。

## CLI 速览

| 分组 | 命令 |
|---|---|
| 导航与读取 | `open` `title` `url` `snapshot [--diff] [--scope viewport]` `screenshot` `evaluate` |
| 动作 | `click` `hover` `dblclick` `type` `press` `scroll` `drag` `select` `upload` `dialog` `fetch` `wait-for` |
| 批量与观测 | `script` · `flow validate\|run` · `--record` · `--observe` / `network` `console` `errors` `har` · `webmcp list\|invoke` · `highlight` |
| Space 与浏览器 | `space new\|list\|close\|reap` · `connect <port\|url\|ws>` / `--auto-connect` / `--cdp` · `tabs` `tab list\|new\|switch\|close` · `profile launch` · `cookies` `doctor` `serve` `mcp` |

- 定位符：`ref`（`1000` / `@1000` / `ref=1000`）、CSS、`role=`、`href=`、`text=`、`xpath=`。
- 退出码：`0` 成功 · `1` 通用错误 · `2` 参数错误 · `3` 内核不可用 · `4` 元素未找到 · `5` 安全闸门。
- 内核默认无头（headless）；要看得见的窗口加 `--headful`。

## 0.7.0 新增

- **连接池 + MCP 并发** —— 每个 Space 一条 CDP 连接，`serve` / `mcp`（stdio）/ `mcp --http` 共用；请求并发执行，`notifications/cancelled` 能真正中止。`title` / `evaluate` p50 ≈ **0.1–1 ms**，`dialog accept` ≈ **20 ms**。
- **Snapshot 降噪** —— 无名 `clickable` 壳子默认折叠（`--raw-clickable` 还原 v0.4.0 逐字节金标）；`snapshot --root <ref|selector>` 局部快照；`[modal active]` 标注 + 预算优先；closed-shadow 轻门。
- **多标签页** —— `tab list|new|switch|close`；`open` / `click` 弹新标签页时返回 `new_tabs`。
- **MCP 工具分档** —— 默认 24 工具（`tab`、`observe_query`、`webmcp`、`highlight`）；`--tools core` 回到经典 20；`--allow-attach` 额外注册 `connect`（25）。所有工具支持 `observe: true`。
- **`profile launch`** —— 在 `<RETICLE_HOME>/user-profiles/<name>` 起持久化真浏览器，固定调试端口并自动 attach（Chrome 144+ 不再弹授权框）。
- **GUI 2.0** —— 最新帧 `watch`、切 Space、滚轮 / 右键 / 快捷键、明暗主题、实时事件流、准星涟漪，以及**人工接管（Pause Agent）**：暂停期间 agent 的页面动作会挂起等你交还。
- **`reticle flow`** —— `--record` 录制、`flow run` 回放（`targets` 稳定降级链、`${var}` 模板、`--strict-observe`）。

完整 0.5.1 → 0.7.0 变更见 [`CHANGELOG.md`](CHANGELOG.md)，下一步见 [`docs/ROADMAP.md`](docs/ROADMAP.md)。

## 文档

| | |
|---|---|
| [`docs/protocol.md`](docs/protocol.md) | 工具契约：CLI、MCP、退出码、审批语义、attach |
| [`docs/DESIGN.md`](docs/DESIGN.md) | 设计规范 |
| [`docs/ROADMAP.md`](docs/ROADMAP.md) | 升级计划与发布门禁 |
| [`docs/MAINTENANCE.md`](docs/MAINTENANCE.md) | 日常 / 月度维护手册 |
| [`docs/build-chromium.md`](docs/build-chromium.md) | 自带内核怎么编 |
| [`CHANGELOG.md`](CHANGELOG.md) | 更新日志 |

<details>
<summary><b>常见排查速查表</b></summary>

| 现象 | 先试什么 |
|---|---|
| `内核不可用` / 内核起不来 | `reticle doctor`；再 `reticle space close <name> --purge` 后重试 |
| `元素未找到` / ref-stale | 页面变了：重新 `reticle snapshot`（ref 只在同一文档内有效） |
| `安全闸门拒绝`（退出码 5） | 确认动作安全后 `--approve true`；或 `--approve gui` 到 GUI 里批 |
| Chrome 144+ 弹「要允许远程调试吗」 | 点一次允许；要长期免弹框用 `reticle profile launch <name>` |
| MCP 客户端显示 `Not connected` | 先在 shell 里跑 `reticle mcp --list`；宿主必须自己拉起 `reticle mcp`（stdio） |
| GUI 没有画面 | Space 停在 `about:blank`：`reticle --space <name> open <url>` |
| 人机抢鼠标 | GUI 顶栏点「接管中（Pause Agent）」→ agent 动作挂起 → 点「交还 Agent」 |
| 内核/端口越积越多 | `reticle space reap --once`（可读表格）或 `reticle space reap`（常驻） |

</details>

## 仓库结构

```text
crates/reticle-core   内核 · cdp · space · snapshot · action · agent · cookie · stability · reaper
crates/reticle-api    HTTP 服务（/cmd/<op> 快路径）
crates/reticle-cli    CLI `reticle` + MCP server
crates/reticle-gui    Tauri 2 GUI 壳（实时画面 · 输入转发 · 审批）
docs/  examples/  reports/  scripts/  skills/  installer/
```

## 许可证

MIT —— 见 [LICENSE](LICENSE)。自带 Chromium 内核为 BSD-3-Clause（Chromium Authors）—— 见 [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md)。
