<div align="center">
  <img src="assets/banner.svg" alt="reticle — 给 agent 用的浏览器外壳" width="100%">
</div>

<div align="center">
  <img src="assets/screenshots/gui-showcase-1600.png" alt="reticle GUI 3.0 — Dark · Optical Ink / Light · Studio Paper" width="100%">
</div>

<p align="center">
  <a href="https://github.com/yudian0707-bot/reticle/actions/workflows/ci.yml"><img alt="CI" src="https://github.com/yudian0707-bot/reticle/actions/workflows/ci.yml/badge.svg"></a>
  <a href="https://github.com/yudian0707-bot/reticle/releases/latest"><img alt="latest release" src="https://img.shields.io/github/v/release/yudian0707-bot/reticle?color=D7A052&label=release"></a>
  <a href="LICENSE"><img alt="license" src="https://img.shields.io/github/license/yudian0707-bot/reticle?color=3B4148"></a>
  <img alt="platform" src="https://img.shields.io/badge/platform-Windows%20%7C%20macOS%20%7C%20Linux-3B4148">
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

- **真浏览器、真指纹、零膨胀。** Lite 安装包仅 ~6 MB（−98%），开箱直接驱动本机 Chrome / Edge；需要独立托管引擎时按需一条命令装：`reticle engine install chromium | obscura`。
- **给 LLM 读的快照。** 一份紧凑的文本树 + 稳定的 `ref` 目标：`-i` 省 −92% 字符，`--root @ref` 精裁子树，`--diff` 只看变化。
- **页面看不见。** 快照引擎与动作探针都跑在命名 isolated world 里：`Object.keys(window).filter(k => k.startsWith('__ab'))` 是 `[]`。页面脚本既看不到也污染不了。
- **用你的浏览器、你的登录态。** `reticle connect 9222 --tab-group agent` 在独立租约标签页里接管已登录浏览器——不抢个人标签页、永不杀它。
- **为 agent 而生。** MCP `2026-07-28`（stdio / Streamable HTTP）提供四档工具面（默认 `slim` 12 工具省 −65% schema token、`minimal` 3 工具省 −90%、`core` 20、`full` 26）、危险动作 MRTR 审批、版本锁定 `reticle skills` 与零云端 `reticle memory`。
- **一台机器，多个 Space，全平台。** 支持 Windows / macOS / Linux；每个 Space 独立内核进程、独立 profile、独立调试端口；空闲自动回收。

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
powershell -NoProfile -ExecutionPolicy Bypass -c "irm https://github.com/yudian0707-bot/reticle/releases/latest/download/reticle-install.ps1 | iex"
```

**或者从 [Releases](https://github.com/yudian0707-bot/reticle/releases/latest) 挑一个：**

| 文件 | 说明 |
|------|------|
| `reticle-setup-0.11.0.exe` | **Lite 安装包**（6.0 MB，−98.1%）—— 内置 `reticle.exe` + `reticle-gui.exe`（零 SQLite），开箱直驱本机 Chrome/Edge；装到 `%LOCALAPPDATA%\Programs\reticle`，写 PATH、干净卸载；需要独立引擎随时 `reticle engine install chromium \| obscura` |
| `reticle-win-x64.zip` | **Lite 便携 zip**（6.4 MB，−98.5%）—— 解压即用双二进制，不再强绑 400 MB 内核 |
| `reticle-install.ps1` | **一键安装脚本**（12.6 KB）—— 上面一行命令用到的就是它（TLS + SHA256SUMS 校验 + 原子替换） |
| `reticle.exe` · `reticle-gui.exe` | 独立 CLI（8.6 MB，−63.7%）/ GUI（6.7 MB，−55.6%）二进制（与包内逐字节一致） |
| `reticle-codesign.cer` | 自签代码签名公钥证书（`CN=reticle (self-signed)`） |
| `SHA256SUMS.txt` | 上面 6 个文件的 SHA-256（`sha256sum -c SHA256SUMS.txt` → 6/6 OK） |

如需离线自带 Chromium 内核安装包，可本地用 `installer\build.ps1 -BundleKernel <dir>` 或 `scripts\build-portable-zip.ps1 -BundleKernel <dir>` 打包。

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

- **四档 MCP 工具面（`--tools slim|minimal|core|full`）**：
  - **`slim`（新默认，12 工具，约 7.1k 字符，schema token 税 −65%）** —— `open`、`snapshot`、`read`、`click`（合并 `action: click|dblclick|hover`）、`type`（支持 `submit: true` 与审批）、`press`、`scroll`、`wait_for`、`screenshot`、`evaluate`、`tab`、`script`。
  - **`minimal`（3 工具，约 2.0k 字符，−90%）** —— `run`（单条 `op` 或批量 `ops`）、`snapshot`、`read`。
  - **`core`（20 工具）** 回到经典 0.5 档；**`full`（26 工具）** 展开全部专用工具；**`--allow-attach`** 额外注册 `connect`。
- **MRTR 审批** —— 危险 `click` / `dblclick` / `type(submit=true)` 在客户端声明 `elicitation` 时返回 `resultType:"input_required"` + 带签名的 `requestState`；批准后重试才执行，篡改 state 回 `-32602`，未声明能力的客户端仍走 blocked（退出码 5）。
- **Streamable HTTP** —— `reticle mcp --http --port 8788 --token <t>`，单端点 `POST /mcp`。
- **Skills over MCP（SEP-2640）与 CLI 一键安装** —— `skill://reticle/SKILL.md`，或 `reticle skills install --harness claude|codex|cursor|agents|all`。

完整契约见 [`docs/protocol.md`](docs/protocol.md)。

## CLI 速览

| 分组 | 命令 |
|---|---|
| 导航与读取 | `open` `back` `forward` `reload` `title` `url` `snapshot [-i] [--depth N] [--root @ref] [--diff]` `read` `links` `extract table\|meta` `screenshot [--annotate\|--target]` `pdf` `evaluate` |
| 动作 | `click` `hover` `dblclick` `type [--submit]`（别名 `fill`） `press` `scroll` `drag` `select` `upload` `dialog` `fetch` `wait-for` `emulate` |
| 批量、验证与记忆 | `flow validate\|inspect\|run`（`flow run -` stdin 裸 op 数组、`--from-step`、`--report`） · `assert text\|url\|selector` · `diff <A> <B> [--mode snapshot\|visual] [--fail-on-diff]` · `observe network\|console\|errors\|har` · `batch` · `webmcp` · `highlight` · `memory show\|save\|list\|clear` · `skills get\|install` |
| Space 与引擎 | `gui` · `space new\|list\|close\|reap` · `connect <target> [--tab-group NAME] [--launch-profile NAME]` · `tab list\|new\|switch\|close` · `engine list\|install\|remove` · `cookies` `doctor` `serve` `mcp`（`--help-json`） |

- 定位符：`ref`（`1000` / `@1000` / `ref=1000`）、CSS、`role=`、`href=`、`text=`、`xpath=`。
- 机器错误码：跨文档/失效 ref 在 CLI / MCP / HTTP 三端统一返回 `"code": "stale_ref"`（退出码 4）。
- MSYS / PowerShell 中文稳定：`--target-file sel.txt`（或 `@sel.txt`）从 UTF-8 文件读定位符或值，自动去 BOM、去末尾单换行。
- 退出码：`0` 成功 · `1` 通用错误 · `2` 参数错误 · `3` 内核不可用 · `4` 元素未找到 · `5` 安全闸门。
- 内核默认无头（headless）；要看得见的窗口加 `--headful`。

## 0.11.0 新增 —— Razor & Craft（去糟粕 · 瘦身 · 三平台 · 绝技）

- **Wave 1 · Lite-First 与极速瘦身**：`reticle.exe` 瘦身 **−63.7%**（24.9 MB → 8.6 MB，自研零依赖 `http_local.rs` 替换 `reqwest` + thin LTO + strip）；`reticle-gui.exe` 瘦身 **−55.6%**（15.9 MB → 6.7 MB，彻底剥离 SQLite）；Lite 安装包/便携包从 329–445 MB 压到 **6.0–6.4 MB（−98.1% / −98.5%）**；新增 `reticle engine install chromium | obscura` 按需拉引擎；清除绕过 SSRF 的旧 `/open` `/title` `/url` 路由；GUI 收口单 Tokio Runtime。
- **Wave 2 · 四档 Slim MCP 与 CLI 收敛**：MCP 默认切换 **`slim`（12 工具、~7.1k 字符、−65% schema token 税）**，`click` 合并 `action=click|dblclick|hover`；新增 **`minimal`（3 工具、~2.0k 字符、−90%）**；`Op` 统一 serde 单源；`flow run -` 跑 stdin 裸 op 数组；三端统一 `"code": "stale_ref"`；CLI 分组 `observe`/`assert` + 全局 `--help-json`；全仓 `crates/` 100% `.rs` 文件 ≤ 600 行。
- **Wave 3 · 三平台跨 OS + 6 项一线绝技**：
  - **Windows / macOS / Linux 三平台 CI**：`platform.rs` 统一数据根目录与脱离进程组（Unix `process_group(0)` + 进程组树杀），macOS `.app` bundle 完整安装与 confined 符号链接防护。
  - **`reticle skills get|install`**：版本锁定内置 Skill（`core|mcp|flow|all`）+ 一键装入 `claude` / `codex` / `cursor` / `agents`。
  - **`reticle extract table|meta`**：`colspan`/`rowspan` 严格节内展开、表头自动去重、多表 RFC-4180 CSV + OpenGraph/Twitter/JSON-LD 元数据。
  - **`reticle diff <A> <B>`**：纯 Rust 忽略 ref 漂移的快照 diff + PNG 像素视觉 diff（128 MiB 防 OOM 上限 + 徕卡朱红差异叠加图 + `--fail-on-diff` CI 门禁）。
  - **`reticle memory <show|save|list|clear>`**：本地零云端站点记忆（`<RETICLE_HOME>/sites/<domain>.md`，排他锁 + 原子落盘 + 防路径穿越与 Windows 保留设备名）。
  - **`snapshot --root @ref`**（严格 `expect_doc` + `stale_ref`）、**`type --submit`**（别名 `fill`，高危付款表单审批闸门 + MCP MRTR + 子 frame 提交 + settle）与 **`connect --tab-group <NAME>`**（独立租约 Agent 标签页，拦截 `tab switch/new/close` 越界）。

## 0.10.0 新增（Wave 2）—— Stealth & Sharp

- **`--block-trackers`**：200+ 条广告/分析/遥测/指纹 URL 规则，`Network.setBlockedURLs` 零 DOM 注入拦截（下次不带 flag 的 open 自动清空）；双引擎生效。
- **`--block-private-network`**：SSRF 防护（IPv4/IPv6/IPv4-mapped/CGNAT/云元数据/主机名/仅 http(s)/DNS 全地址复核/导航落点复核/fetch 逐跳拦截）；Obscura 启动去掉 `--allow-private-network` 由原生网络栈兜底。
- **`reticle emulate`**：预设 desktop/mobile/tablet/iphone/android + viewport / dpr / color-scheme / reduced-motion / ua / touch / reset；经 serve 池跨 CLI 持久；也是 MCP 工具（默认档 **26 工具**）。
- **`reticle links`** 与 **`reticle batch`**：绝对 URL 去重链接抽取；有序并发批量抽取（read/links/text/eval、NDJSON、零残留进程）。
- **GUI 3.0** 引擎微标（CHROME / EDGE / 微光琥珀 OBSCURA）+ Obscura 无头待机取景窗；**`scoop/reticle.json`** 清单。

## 0.10.0 新增（Wave 1）—— 双引擎

- **第二引擎 Obscura**（纯 Rust 无头 CDP，约 20ms 冷启）与 Chromium 并存：`--engine chromium|obscura|auto`、`--obscura <path>`；Space 记住自己的引擎，显式冲突会提示先 `space close`。
- **Auto-Serve 持久化桥**：单条 CLI 访问 Obscura Space 时自动后台保活 `reticle serve --port 0`，`open → snapshot -i → click @ref → read → screenshot --annotate → pdf` 跨进程共享同一页面。
- **`--engine auto`**：新 Space 装了 Obscura 就优先选它；Obscura 启动失败 / 不兼容时释放 Space 并回退 Chromium 重试一次，JSON 附 `"engine":"chrome","fallback_from":"obscura"`。
- **`reticle engine list | install obscura [--version v0.3.0] [--variant stealth] [--url <zip>] | remove obscura [--yes]`**；`doctor` 增 Obscura 行；`space list` / MCP `spaces` 带 `engine`；MCP `open` 接受 `engine`。
- `tests/obscura.sh` 34 项真机检查：engine list/doctor、跨 CLI 持久化、auto 回退、engine install/remove（未装 Obscura 时优雅 skip）。

## 0.9.0 新增 —— Rock-Solid & Token-Sharp

- **Wave A 铁壁排雷**：逐行审计 + 2026 同类标杆对标，8 P0 + 23 P1 清零（`@ref` 解析、SessionPool 中毒、MCP HTTP Origin、allowlist fetch 重定向、注入脚本、Flow 2.0 断言、attach 回收）。
- **极致省 token**：`snapshot -i / --interactive` 只留可交互节点 + 标题（**2773 → 210 字符，−92.4%**）；`--depth N` 按真实 DOM 深度剪枝。
- **`reticle read`**（MCP `read`，只读）：isolated world 干净 Markdown（`# 标题` + `> URL`、列表、表格、链接、代码块、`truncated`/`total_chars`）；默认 MCP 档 **25 工具**（core 20 / attach 26）。
- **光学 `screenshot --annotate`**：Rust 像素级画琥珀框 + 黑曜外描边 + 细笔画 `@N` 胶囊，**零 DOM 注入**；`--target` 按文档坐标裁元素。
- **`--delta`**（click/dblclick/type/press/select 有界增删行）、`back`/`forward`/`reload`、`pdf`、交互式 `assert-text/assert-url/assert-selector`、`@file` 扩面。
- **GUI 3.0 加固**：每会话 token（无 token 401、跨站/错 Host 403）、watch 代际推流防饥饿、`viewport` 元数据、画布焦点隔离、末标签保护、`server.rs` 拆六模块全 ≤600 行。
- **安装与运维**：`kernel-permissions.cmd`、双二进制 PE `VS_VERSION_INFO`、SHA-256 校验的 `install.ps1`、exact-segment PATH 的 `reticle.iss`、带重试的 `publish-remotes.ps1`、修复的 Canary 解析与滚动中位数基线。

## 0.8.0 新增 —— Craft & Precision

- **GUI 3.0 光学取景器控制台** —— 以精密仪器重做：发丝级括线、双环准星、停靠在侧的 **Aim** 检视卡（精确抬起 agent 正在触碰的元素）、**Dark · Optical Ink** / **Light · Studio Paper** 双主题、1100 px 紧凑布局；人工接管仍会挂起 agent 动作。
- **CLI 精密终端** —— 统一风格引擎，严格零 ANSI（`--json`、管道、`NO_COLOR`）；`doctor` / `space list` / `tabs` / `network` / `flow` 全部琥珀·翡翠·朱砂语义；CDP Overlay 同步光学琥珀 `#D7A052`。
- **Flow 2.0** —— 录制 `hover` / `dblclick` / `upload` / `tab`；`assert-text` / `assert-url` / `assert-selector` 断言；`flow inspect`；`--from-step N` 断点续跑；`--report out.html` 单文件回执（失败步内嵌截图 + `--observe` 摘要）。
- **中文 UTF-8 免疫** —— `--target-file <path>` 与 `@file` 值参数（去 BOM、去末尾单换行），MSYS / PowerShell 下中文定位符与文本稳定。
- **安装包内置 GUI** —— full / portable 包都带 `reticle-gui.exe`；`reticle-install.ps1` 同时升级两个二进制，并按 PID 检查 PATH 上被占用的旧 `reticle.exe`。
- **静态展示站** —— 零依赖 [`docs/index.html`](docs/index.html)：明暗主题、真实 GUI 对比滑块、能力切换与海报画廊。

0.7.0 的要点（连接池、Snapshot 降噪、多标签页、MCP 分档、`profile launch`）已收进 [`CHANGELOG.md`](CHANGELOG.md)。

## 文档

| | |
|---|---|
| [`docs/index.html`](docs/index.html) | 静态展示站：双主题、GUI 对比滑块、能力、海报 |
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
