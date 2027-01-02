# reticle 更新 / 升级路线（2026-12-23 制定）

> 依据：
> - `scratch/team-review-2026-12-23/researcher-recheck.md` —— 调研专员 2026-12-23 生态复查（一手数据：gh api / release / 规范仓库）
> - `scratch/team-review-2026-12-22/developer-audit.md` —— 代码审计（P0/P1/P2）
> - `docs/MAINTENANCE.md` —— 日常维护 / 维修清单
>
> 原则：**一个版本只装能在一个版本内验收完的东西**；每条判据都写成可执行命令，不写「功能正常」。

## 0. 版本策略

- 语义化：minor = 新能力；patch = 只修 bug / 文档 / 依赖。
- 节奏：2–4 周一个 minor，跟着维护巡检推进；不追生态版本号（MCP 规范已稳定在 `2026-07-28`）。
- **发出去不改**：tag 与 Release 资产不覆盖，要改就发下一个 patch（见 MAINTENANCE §5）。
- 每个版本发布前必须过 §4 发布门禁。

## 1. 0.4.0 —— 宿主端「看得见、点得到、验得过」（✅ 2026-12-23 发布，tag `v0.4.0`）

| # | 项 | 成本 | 结项判据（一句话） |
|---|---|---|---|
| 1 | **MCP 合规底座 + Streamable HTTP** ✅ 2026-12-23 | 中（5–7 天） | 官方 conformance 77 passed / 25 failed；`server-stateless` 23/25；剩余项均为参考实现 fixture 与 MRTR/subscriptions（见 `scratch/sprint-0.4.0/mcp.md`） |
| 2 | **observe v2** ✅ 2026-12-23 | 中（3–5 天） | `tests/observe.sh` 7/7：fixture 的 200/404/错误都进 `network`，失败带原因；`har` 出 3+ 条；ring 单测验证 1025→1000 |
| 3 | **WebMCP 读端** ✅ 2026-12-23 | 小–中（3–5 天） | `tests/webmcp.sh` 5/5：注册 2 个工具可列、`add` 可调、snapshot 公告、无工具页不公告；跨源默认拒绝（-`Policy`，待真跨源 fixture 复验 `--allow-cross-origin`） |
| 尾 | 维护尾巴：依赖去重 + `docs/build-chromium.md` ✅ 2026-12-23 | 小 | `tokio-tungstenite` 只剩 0.29（`cargo tree -d` 不再列 0.24）；`docs/build-chromium.md` 已存在 |

### 1.1 为什么是这三项

- 三项**共用一条验收链**：HTTP 传输 → 官方 conformance → 宿主可见性；都是「补深度」而不是开新战场。
- observe 是我们已经跑通的通道（v0.3.0 的 `observe.rs` + `docs/protocol.md` 契约 + serve 转发），续做边际成本最低；竞品已把「请求级可观测」当首页卖点。
- MCP 规范已静（draft 仅 2 条小改），目标不会再被追着改；且官方 conformance 套件只测 HTTP 端点 → Streamable HTTP 从「可选」变成「合规前置」。
- WebMCP 在本机 Chrome 159 的 `chrome.dll` 里已实证存在（`modelContext` + `enable-webmcp-testing` + 4 个特性串），不必等浏览器；API 已改为 `document.modelContext → ToolManager`（`registerTool` / `getTools` / `execute` / `ontoolchange`）。

### 1.2 各条验收（照抄执行）

**① MCP 底座 + HTTP**
1. `npx @modelcontextprotocol/conformance server --url http://127.0.0.1:<p>/mcp --spec-version 2026-07-28` 全绿（或剩余项写进 `--expected-failures`）。
2. `npx @modelcontextprotocol/inspector` 连 stdio：20 个工具全部带 `annotations`，`snapshot` / `url` / `title` 标 `readOnlyHint: true`。
3. 双客户端回归：老客户端走 `initialize`（`2024-11-05`）能跑全部工具；新客户端不带握手直接 `tools/call` 也能跑通。
4. 安全：`--token` 缺失/错误时 `POST /mcp` → 401；`--http` 未开时不监听端口。

**② observe v2**
1. fixture：一次点击触发 200 / 404 / abort → `reticle network --json` 3 条，失败项带 `failure` 原因；`reticle network <id>` 有头与耗时。
2. 灌 1500 条后 `reticle network --count` ≤ 1000，进程 RSS 增长 < 30 MB。
3. `reticle --observe click … --har out.har` 产出的 HAR 能被 Chrome DevTools Network 面板导入，条目数一致。
4. `--observe` 关闭时 p50 不退化（基线：click CLI median 63 ms，见 CHANGELOG 0.3.0）。

**③ WebMCP 读端**
1. 用 `@w3c/webmcp-polyfill` 注册 2 个工具的页面 → `webmcp list` 出 2 条（含描述与 schema 摘要），`invoke` 返回结构化结果。
2. 原生在位验证：带 `--enable-features=WebMCP` 启动时 `reticle evaluate "typeof document.modelContext"` 返回 `"object"`，不带时按降级路径。
3. iframe 内注册的工具标 `cross-origin`；跨 allowlist 的 invoke 被拦（退出码 5）。
4. 同一「查订单」任务：`invoke` 往返次数 ≤ 传统 snapshot+click 的 1/2（数字记进 `reports/`）。

## 2. 0.5.0 —— 接管与反检测（✅ 2026-12-24 发布，tag `v0.5.0`）

| # | 项 | 成本 | 结项判据 |
|---|---|---|---|
| 1 | **attach 用户自己的浏览器**（`connect <port|url|ws>` / `--cdp` / `--auto-connect`；Space 标 `mode=attached`）✅ 已交付（`reports/0.5.0-attach.md`，`tests/attach.sh` 93 项） | 中（5–7 天） | `connect 9222` 后全命令通；`space reap --once` 对 attach 输出 `skip_attached` 且进程存活；`tab_locked` / `tab_gone` 可复现 |
| 2 | **反检测收口**（高亮走 `Overlay.highlightNode`；`injected.js` / `stealth.js` 搬 isolated world）✅ 已实现（2026-12-23：`tests/iw-golden.sh` 16/16、`tests/isolated-world.sh` 13/13、`reticle highlight`；sannysoft / nowsecure 由 evaluator 复核） | Overlay 小（1–2 天）/ world 中–大（5–8 天） | `Object.keys(window).filter(k=>k.startsWith("__ab"))` 返回 `[]`；既有 fixture 的 `ref` 号逐字节一致；sannysoft / nowsecure 全绿 |
| 3 | **MRTR 审批 + Skills over MCP** ✅ 已实现（2026-12-24：`tests/mcp-mrtr.sh` 40 项；官方 conformance 98 passed / 15 failed——14 个 `input-required-result-*` 全绿、skills enumeration 32/32 + manifest 6/6；剩余 15 项都是参考实现 fixture / subscriptions / progress，与 0.4.0 同源） | 中（4–6 天） | 危险动作返回 `resultType: input_required`，补 `inputResponses` 重试可执行、不补仍退出码 5；`resources/list` 有 skill 且 digest 随版本变 |

**为什么 attach 不塞 0.4.0**：Chrome 144+ 对远程调试会弹权限确认（≤20s，超时不叠弹窗），加上 `--pin-tab` 的 `tab_gone` / `tab_locked` 竞态；而且我们现在的 `space reap` 按 pid `taskkill /T /F`，attach 下会**杀错用户的浏览器**——这是不可逆失败模式，必须单独一个版本做真机取证。

**为什么 world 迁移要带回归门禁**：ref 号、`seed`、`--diff` 基线都依赖注入脚本在主世界里的执行顺序；迁移后必须逐字节比对 fixture 输出。

## 2.5 0.5.1 —— 止血与贯通（✅ 2026-12-26 交付，tag 待打）

计划全文：`docs/plans/2026-12-26-v0.5.1-0.7.md`。四条支线（A/B/C/D）并行，按「先合 B/C/D，最后合 A」的顺序收口。

| 支线 | 内容 | 状态 |
|---|---|---|
| **B** isolated world 封口 | 7 处引擎内部求值迁 `evaluate_isolated`；`stealth.js` 死代码删除；`wait_for` 保活 + 单次求值超时；`navigate` 只重试瞬时错误；`ready_timed_out` 透出 | ✅ 已合并（`tests/iw-golden` 16/16、`isolated-world` 13/13、`isolated-world-poison` 13/13；`reports/0.5.1-stealth-audit.md`） |
| **C** WebMCP 双形态 | `toolManager` / `Tool.execute` / `source.origin` 兼容；危险词与 allowlist 闸门 | ✅ 已合并（`tests/webmcp.sh` 11 项） |
| **D** 稳健性 | iframe 按 `frameId` 精绑 + OOPIF detach；`network --failed` 排除 canceled；`SpaceLock` 异步并入 `OPEN_TIMEOUT`；CLI watchdog 预算对齐 | ✅ 已合并（`tests/frames.sh` 12 项；`network_is_failed` 单测 3 项） |
| **A** MCP 连接池 / 去双实现 / serve dialog | `reticle_core::space::SessionPool` 三端共用；MCP stdio `tokio::spawn` + stdout 串行 + `notifications/cancelled` → `-32800`；删 `agent/mod.rs` 12 个重复工具（~390 行）并修 5 处漂移（iframe refs / spaces 字段 / `approve:"gui"` / click danger / 重复 guard）；`CdpClient` 可克隆共享 WS，serve `dialog` 不抢会话锁 | ✅ 已合并（`tests/mcp-latency.sh` 8 项：title p50 0.1ms、evaluate p50 1.4ms、spaces 2ms、cancel 0ms、iframe+OOPIF click、dialog 3ms） |

新增 `tests/gate.sh`：一条命令跑完全部验收（版本断言 + 自动纳入新增 `tests/*.sh`），当前 **11/11 suites 全绿**（stress / attach / iw-golden / isolated-world / mcp-mrtr / mcp-http / observe / webmcp / frames / isolated-world-poison / mcp-latency，约 2.5 分钟）；`.gitattributes` 锁死 `tests/golden` 不做 CRLF 转换。

## 2.7 0.6.0 —— 体验跃升（✅ 2026-12-26 全部代码收口，tag 待打）

按主控拍板分两棒：Part 1 = 引擎 / MCP 能力 / Attach Profile / 性能；Part 2 = GUI 2.0 + CLI/doctor 打磨。

| 块 | 内容 | 状态 |
|---|---|---|
| 2.1 Snapshot | 无名 clickable 折叠（`--raw-clickable`）、`--root` 局部快照、模态框 `[modal active]` + 预算兜底、closed-shadow 轻门（`--no-closed-shadow` / `stats.closedShadowScan`） | ✅（`tests/snapshot-noise.sh` 18 项；`iw-golden` 16/16 金标不变） |
| 2.2 标签页 & MCP | `tab list/new/switch/close`、`new_tabs`、`--tools core|full`（20/24）、`--allow-attach`（+`connect`=25）、全工具 `observe` | ✅（`tests/mcp-tools.sh` 14 项；mcp-http 14 / mcp-mrtr 40） |
| 2.3 Attach Profile | `profile launch <name> [--port] [--url]`，持久化 profile + 固定端口 + 自动 attach | ✅（`tests/profile-launch.sh` 11 项，cookie 跨重启保留） |
| 2.5 性能 | enable 并发 / headless 跳过 bringToFront / 复用内核不查 pid / probe client 复用 / scroll 3→1 / touch 节流 / current_thread / 文件日志按需 | ✅（`reports/0.6.0-part1.md` §1.4 有前后实测） |
| 2.4 GUI 2.0 | watch 最新帧 + 删盲重启、三栏标题、Space 切换与徽章、滚轮/右键/Ctrl、欢迎页、Light/Dark、Pause/Resume（`spaces/<space>.paused`，exec 等待）、事件流、准星涟漪 | ✅（`tests/gui.sh` 26 项；挂机 10s `screencast_starts` 仍为 1） |
| 2.6 CLI 第一英里 & doctor | `--help`/bin_name/about、`--approve` 裸写、默认 stderr warn、doctor 三档 + CDP 探活 + 去重、`space reap` 表格/JSONL、`mcp --list` 指引、错误建议、install.ps1 doctor、README 排查表 | ✅（`tests/cli.sh` 26 项） |
| 2.1 动作探针 | 目标解析进 `window.__ab.resolveTarget`（13KB → 轻量 spec）；缺引擎自动补注；子 frame 内联兜底 | ✅（`cargo test` 单测 + 全部动作套件回归） |

## 2.8 0.7.0 —— 轻录放 · 工程拆解与卫生 · 质量与 Canary（✅ 2026-12-26 发布，tag `v0.7.0`）

| 块 | 内容 | 状态 |
|---|---|---|
| 3.1 `reticle flow` | 全局 `--record`；`flow validate` / `flow run --var … [--approve] [--strict-observe]`；targets 降级数组 + `${var}`；缺变量 exit 2 / 全不命中 exit 4 / 危险动作 exit 5 | ✅（`tests/flow.sh` 19 项；3 次回放动作日志一致） |
| 3.2 拆解 & 卫生 | `action/probes.rs`、`agent/cmd/{wait,script,tab}.rs`、`mcp/schema.rs`、`cli/{doctor,flow}.rs`；点击探针进 `window.__ab.probeClick`（4.3KB → ~230B）；内网地址改 `RETICLE_BUILD_HOST/USER`；清 `tmp/` `*.pyc`；修 weekly-maintenance 的 JSON 写盘；`scripts/release-upload.sh`；`cargo update` 全 patch 升级 | ✅ |
| 发版 | 合并 `v0.5.1 + v0.6.0 + v0.7.0` 为 **`v0.7.0`** 正式 Release（不补发过渡版；`v0.5.0` tag/资产不动） | ✅ 2026-12-26 |
| 3.3 测试 / CI / Canary | remote/pool/api/mcp-validate 单测；全部 `tests/*.sh` 带 trap；`scripts/conformance.sh`；CI 加 validate + 四套无头烟雾；`scripts/canary.sh` + 首份基线 `reports/canary-latest.md` | ✅ |

## 2.9 0.8.0 —— Craft & Precision（✅ 2026-12-27 发布，tag `v0.8.0`）

| 波次 | 内容 | 状态 |
|---|---|---|
| Wave 1 GUI 3.0 | 光学取景器控制台：发丝括线 / 双环准星 / Aim 检视卡 / 双主题 / 事件流 / 人工接管；4 图定版（盲审 8.6，视觉终评 Dark 9.2 / Light 9.4 / Aim 9.1 / Compact 9.2） | ✅ `7ab4ecd`，`tests/gui.sh` 55 项 |
| Wave 2 终端 + Flow 2.0 | `cli/style.rs` 零 ANSI 风格引擎；`doctor/space/tabs/network/flow` 排版；Flow 2.0（录制扩展 / 三种断言 / inspect / from-step / HTML 回执 / UTF-8 `--target-file`·`@file`）；CDP Overlay 统一琥珀；四大巨石拆分（≤600 行，最大 539） | ✅ `268e58f`+`2a33f2c`，盲审 8.6→8.8，gate 17/17 |
| Wave 3 门面 + 运维 | README 中英校准 + GUI 双主题展示图；海报 #4 翻新 / #5 新增；`docs/index.html` 展示站（双主题 / 对比滑块 / 能力切换 / 海报灯箱）；Canary 周检 + `canary-history.jsonl`；月检补 `cargo audit` / 双二进制 / 四目录行数；`install.ps1` 双二进制与 PATH 旧副本 PID 检测 | ✅ 三视口截图 + gate 17/17；盲审 8.4→8.6 签收（0 P0/P1） |

## 3. 观望清单（含重新评估的触发条件）

| 项 | 为什么观望 | 什么时候回来看 |
|---|---|---|
| saved flows（录制回放） | 规范仍 experimental，月内改 7–8 处；我们还没有「重复任务」证据 | observe v2 落地，且出现 ≥3 条真实重复任务 |
| Poppy（Personal Agent Protocol） | 生态极早期（协议仓 250★ 量级） | ≥3 个真实站点发布 `poppy.json` |
| WebMCP 声明式 / continuations | explainer 12-16 / 12-18 连更，API 仍在改 | index.bs 进 CR 或 Chrome 去掉 flag |
| **WebMCP 新旧 API 并存（Chrome 160–165）** | chromestatus 12-09：新 API 166 前默认发布，旧 API 的 OT 延长到 166 → Chrome 160（2027-01-05）仍要 flag，两套 API 并存到 2027 年中 | **必做（有硬时间点）**：webmcp 读端双形态探测保留到 Chrome ≥166 |
| attach 走浏览器扩展 | researcher 12-23：专用 profile + `--remote-debugging-port=9222 --user-data-dir=<dir>` + `--browserUrl` 连接不弹授权框（chrome-devtools-mcp #825、Chrome 文档）；弹窗只在 `--auto-connect` 接用户主 profile 时出现；`X-DevTools-Auth-Token` 无公开说法会真下发，只当「出现就复用」 | 先推专用 profile + 固定端口，扩展暂不做；只有专用 profile 被否决才回来看 |
| 多引擎（lightpanda / BiDi） | 我们的差异是「真 Chromium 指纹 + 注入式 snapshot」 | 同任务下便宜引擎能做到快 3× 且 snapshot 语义可用 |
| network mock / route | 会提前背上「agent 能伪造响应」的安全议题 | observe v2 有基线，且先定义闸门 |

## 4. 发布门禁（Release checklist）

- [ ] `cargo fmt --check` / `cargo clippy --workspace --all-targets -- -D warnings` / `cargo test --workspace`
- [ ] `tests/stress.sh` 全过（当前 93 项）
- [ ] 本版本每项能力的验收判据逐条跑过（§1.2 / §2 对应节），数字记进 `reports/`
- [ ] 版本号 bump（Cargo.toml / tauri.conf.json / installer.iss / README 安装包名）+ CHANGELOG 定稿
- [ ] `installer/build.ps1 -All` 出 full + lite；`installer/sign.ps1` 签名
- [ ] `.22` 上重打 zip（带内核）+ 拉回；`dist/reticle-gui.exe` 一并入包；`sha256sum` 生成 `dist/SHA256SUMS.txt`
- [ ] **双远端铁律（先 550D Gitea → 后 GitHub）**：`origin` = `http://192.168.3.231:3000/yudia/reticle.git`，`github` = GitHub；
      `powershell -NoProfile -ExecutionPolicy Bypass -File scripts\publish-remotes.ps1 -Version X.Y.Z -WithGiteaRelease`
      （推 origin main+tags → 建/更新 Gitea Release 并上传 7 资产 → 再推 github main+tags → 自动核验两端 main/tags 一致）
- [ ] GitHub Release：`gh release create vX --draft` 上传 **7 个资产**（zip / setup / setup-lite / reticle.exe / **reticle-gui.exe** / install.ps1 / SHA256SUMS.txt），逐个核对 size 与 digest，再 `--draft=false --latest`；确认 0 残留 draft
- [ ] 本机装新 exe（`~/bin/reticle.exe` + `Programs\reticle`），`reticle --version` 对
- [ ] 次日日检确认 `state.json.last_tag` 已更新

## 5. 依赖与内核节奏

**依赖（月度）**
- `cargo update --dry-run` 看可更新数；`cargo tree -d` 看重复版本。
- 去重策略：仅跟随 tauri 上游升级；2026-12-27 复查后无待办的大版本跨越（历史上的 tokio-tungstenite / rusqlite / jsonschema 条目已结清）。
- 2026-12-26 盘点：`cargo update` 已升全部 patch/minor（tokio 1.55 / thiserror 2.0.24 / uuid 1.30 / web-sys 0.3.108 …）；
  `cargo tree -d` 剩余重复均来自 tauri 生态传递依赖（`base64` 0.22 vs 0.23、`hashbrown`、`getrandom`、`digest` 等），
  强行对齐会把 tauri 依赖树掀翻，收益低 —— **保持现状，跟随 tauri 上游升级即可**。
- 近 40 条 RustSec 公告逐条比对：**当前无一条命中我们的依赖**；每月复查一次。

**内核（季度 / 触发式）**
- 触发条件：宿主 Chrome 大版本差 ≥2、或 Chromium 出高危安全版本、或 `stress.sh` 在宿主新内核上失败。
- 重编流程见 `docs/build-chromium.md`；构建在 `.22`（1 号电脑）上跑，约 5.5 小时。

## 6. 与维护计划的关系

- **本文件 = 升级（做什么、什么时候做、怎么算做完）**；
- `docs/MAINTENANCE.md` = 维护与维修（每天/每月/每季度查什么、坏了怎么修）。
- 日检只读：发现需要升级/维修的，写进 `state.json.pending_actions`，按本文件排期；不在巡检里改代码。

## 7. 0.9.0 —— Rock-Solid & Token-Sharp（✅ 2026-12-30 发布，tag `v0.9.0`）

- **Wave A（已合入 `d49b100`）**：Core/CLI/MCP/Flow 2.0 全量 P0×5 + P1×6 排雷与回归；盲审 8.7/10（0 P0/P1）。
- **Wave B（已合入 `0bcdbb5`）**：`snapshot -i/--depth`（−92.4% chars）、`reticle read` + MCP `read`（25 工具）、`screenshot --annotate/--target`、`--delta`、`back/forward/reload/pdf`、CLI `assert-*`、`@file` 扩面；盲审 8.6/10（0 P0 / 1 P1 已修）；gate 18/18。
- **Wave C（当前）**：光学标注精修（DPR 字体 + 黑曜外描边）、GUI 3.0 安全/推流/焦点/末标签加固与 `server.rs` 五文件拆分、安装包（`kernel-permissions.cmd` / 版本资源 / `install.ps1` / `reticle.iss`）、`publish-remotes.ps1` / `canary` 修复、展示站与全量文档 0.9.0 同步。
- 终局：盲审 ≥8.5 且 0 P0/P1 → bump `0.9.0` → 双远端发版（先 550D 后 GitHub）。

## 8. 0.10.0 —— Dual-Engine & Stealth Core（✅ 已发布 2027-01-02）

- **Wave 1（本波，已交付待审）**：双引擎底座（Chromium + Obscura v0.3.0）、`EngineChoice/EngineCaps`、`--engine`/`--obscura`、Auto-Serve 持久化桥、`--engine auto` 失败回退 Chromium（`fallback_from`）、`reticle engine list|install|remove`、doctor/space list/MCP engine 字段；`tests/obscura.sh` 34 项（含 --chrome-arg 过滤回归）。
- **Wave 2（本波，已交付待审）**：`--block-trackers`（200+ 规则）· `--block-private-network` SSRF 全链路（预检/落点复核/fetch 逐跳/Obscura 去 `--allow-private-network`）· `reticle emulate`（+MCP，26 工具）· `reticle links` / `reticle batch` · GUI 引擎微标 + Obscura 待机取景窗 · `scoop/reticle.json` · 展示站与全套文档 v0.10；`tests/v010.sh` 76 项，gate 20/20。
- 终局：主控复核 + 独立视觉总监终审 8/8 APPROVE（≥9.1）→ **v0.10.0 已 bump、双远端正式发版（2027-01-02）**。

## 9. 0.11.0 —— Razor & Craft（进行中）

- **Wave 1（本波，已交付待审）**：二进制瘦身（release profile + 去 reqwest/jsonschema-in-prod/cookies feature-gate/夹具与测试工具出主 exe）· 6 个缺陷修复（API 旧路由、MCP 注解与过滤统一、GUI 单 Runtime + 单连接 + Obscura serve 代理取景、win_shield/space_overview 去重、tabs 桥、仓库清仓）· Lite-First 分发（默认 zip/安装包 ~10 MB 级）+ `reticle engine install chromium`。
- Wave 2/3：待主控下令。
