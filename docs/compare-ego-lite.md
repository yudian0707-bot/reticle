# agent-browser vs ego(lite) 全量对比

> 对比日期：2026-12-20
> 对比对象：`citrolabs/ego-lite`（GitHub，MIT，28.8k★，App 0.6.5.39 / SDK 2.3.1-beta.5） ↔ 本仓库 `agent-browser`（Rust，0.1.0，commit 47c9c8f）
> 信息源：ego-lite 仓库源码（浅克隆通读）、官方文档站/llms-full.txt、GitHub API；本仓库源码、docs/、reports/ 与实机测试记录。
> 标注：`【ego有·我缺】` `【我有·ego无】` `【实现不同】`

---

## 0. 基线速览

| | ego(lite) | agent-browser |
|---|---|---|
| 形态 | 闭源 Chromium 浏览器 App + 开源 `ego-browser` 运行时（TS/Node ≥22） | Rust 自研外壳，驱动系统 Chrome/Edge（或自编 Chromium） |
| 开源部分 | SDK/skill 仓库（MIT），浏览器本体闭源 | 全量 MIT（Cargo.toml 写的，但**还没 LICENSE 文件**） |
| 版本 | App 0.6.5.39；SDK 2.3.x；51 个 tag | 0.1.0，无 tag、无 remote |
| 代码规模 | src ~5 万行 TS（含测试 6.4 万），`page-model.ts` 单文件 5047 行 | Rust 11.6k 行（ab-core 7603 / ab-cli 2765 / ab-gui 729 / ab-api 522）+ 2 个注入 JS |
| 依赖 | 运行期只有 `acorn`；devDeps esbuild/rollup/ts/prettier/lefthook | axum、tauri 2、rusqlite(bundled)、aes-gcm、sha2、tokio(-tungstenite)、clap、jsonschema、reqwest、tracing、windows-sys |
| 社区 | 28,849★ / 1,627 fork / 421 open issues；issues-only，不收外部 PR | 未发布 |
| 文档 | 双语 12 语言站 + llms-full.txt + changelog/roadmap/FAQ/compare 页 | 中文 README 158 行 + docs(3 篇 1043 行) + reports 11 篇 |

---

## 1. 功能特性

### 1.1 能力矩阵

| 能力 | ego(lite) | agent-browser | 类别 |
|---|---|---|---|
| 语义快照 | 自研引擎内产出（无障碍树 + 稳定 `@N` ref），号称能穿透跨域 iframe / shadow DOM / 第三方 widget | `injected.js` 注入 + CDP；已支持跨源 iframe/OOPIF（S7）；**closed shadow root 仍 unreachable** | 【实现不同】 |
| ref 形态 | `@21`（v2 去掉了 e 前缀），`ref=` `text=` `loc=` `xpath=` 多种定位 | `ref=1000` 纯数字为主，另有 `selector` / `role=` / `href=` / `@ref` | 【实现不同】 |
| ref 生命周期 | 跨 round 持久、partial 快照按节点身份合并；导航/DOM 变化/裸 CDP 后失效 | 同文档内有效；跨文档 ref 号 seed +1000 防误指；旧 ref 返回 `ref-unknown`/`stale` | 【实现不同】 |
| **多步脚本（一次调用跑整段）** | **核心卖点**：`ego-browser nodejs` 从 stdin 收 JS heredoc；`TaskSpace`/`Page` 全套 API；官方称提速 47–63%、省 token 第一来源 | **无脚本/批量入口**；`evaluate` 只能跑一条表达式；多步得多次 CLI/serve 调用 | 【ego有·我缺】⚠️ |
| Space | 同一浏览器进程内的隔离工作区（归属 agent/user），tab 不抢焦点 | 每 Space = **独立内核进程** + 独立 profile + 独立端口 | 【实现不同】 |
| 登录态继承 | 一键导入 Chrome 的 tabs/书签/密码/扩展/cookie/多 profile | 只有 cookie 库读取（Windows DPAPI；Chrome/Edge 127+ app-bound 加密解不开，已列为已知限制）+ 跨 Space export/import | 【ego有·我缺】 |
| 多 Profile | 有（文档专页） | 有（每 Space 独立 profile 目录） | 相当 |
| 动作面 | click / dblclick / hover / dragAndDrop / fill / selectOption / press / setInputFiles / waitForURL / waitForSelector / waitForLoadState / waitForFunction / waitForEvent / acceptDialog / dismissDialog / evaluate / fetch / cdp / mouse.* / keyboard.* / events | click / type / press / scroll / wait-for（selector｜text）/ screenshot / evaluate / cdp-raw / tabs / title / url | 【ego有·我缺】面窄很多 |
| 文件上传 `setInputFiles` | 有 | 无 | 【ego有·我缺】 |
| 对话框 accept/dismiss | 有 | 无（未暴露） | 【ego有·我缺】 |
| hover / 双击 / 拖拽 / 下拉选择 | 全有 | 无（只有 click） | 【ego有·我缺】 |
| 截图 | `page.screenshot()` | `screenshot [-o path]`，MCP 返回 image 内容块 | 相当 |
| 等待原语 | 5 种 waitFor* | `wait-for --selector/--text --timeout-ms`（100ms 轮询） | 【实现不同】 |
| 标签页 | page/pages/tabs/newPage/handOff | `tabs` 列表（多 tab 由 CDP target 管理） | 【实现不同】 |
| 原始 CDP | `page.cdp()`（不接受 sessionId） | `cdp-raw` 透传 | 相当 |
| MCP | 回退路径（2.3.1-beta 新增，`space_open`/`code_run` 等） | 主路径之一，12 个工具（open snapshot click type press scroll wait_for screenshot evaluate tabs spaces cdp_raw） | 【实现不同】 |
| Skill | 两层 Skill（薄入口 + 随版本渲染的 607 行指南）+ 12+ 宿主插件包 | 单层 `skills/agent-browser/SKILL.md` | 【ego有·我缺】 |
| GUI | 浏览器本体即 GUI（闭源 App） | Tauri 2 GUI 壳：Space 列表 / 实时画面 screencast / 事件日志 / 输入转发 / 审批弹窗 | 【实现不同】 |
| 安全闸门 | 浏览器权限设置（当轮有效）+ 用户批准 + 0.6.5.36 起禁碰扩展页/Service Worker | allowlist（含动作后落点校验，越界拉回 about:blank）+ 危险动作审批（true/gui，60s 超时） | 【实现不同】 |
| 反检测 | 默认屏蔽 console 事件防自动化检测；自研引擎 | `stealth.js` 注入 + 自编 Chromium 162（无 `HeadlessChrome` UA、webdriver false） | 【实现不同】 |
| 空闲回收 | 无 | `space reap` TTL 回收（默认 600s，`AB_TTL_SECS`）+ serve 空闲释放（300s） | 【我有·ego无】 |
| 常驻 serve 快通道 | 无（App 内绑定） | `agent-browser serve` `/cmd/<name>` + `serve.json` 发现 + `--direct` 回退 | 【我有·ego无】 |
| 反爬自检 | 无 | `ab.sh fingerprint` + sannysoft/nowsecure 实测通过 | 【我有·ego无】 |

### 1.2 三类差异汇总

**A. ego 有而我们缺（按影响排序）**
1. **多步 JS 脚本执行**（`nodejs` heredoc + `TaskSpace`/`Page` API）——最大功能缺口；
2. 更宽的动作面：hover / dblclick / dragAndDrop / selectOption / setInputFiles / acceptDialog / dismissDialog / 富 waitFor*；
3. 登录态/书签/扩展导入（我们只覆盖 cookie）；
4. 定位器语法（`text=` / `loc=` / `xpath=` / `:has-text` / `>> nth=`）；
5. 两层 Skill + 多宿主插件分发；
6. 多语言文档站、changelog、FAQ、compare 页。

**B. 我们有而 ego 没有**
1. Space 级进程隔离（独立内核进程 + 端口 + profile，天然并行）；
2. TTL 回收器 / serve 常量级快通道（231ms → 本地 53ms）/ `--direct` 回退；
3. 危险动作审批三态（拒绝 / 放行 / GUI 弹窗人工确认 60s）；
4. 域名 allowlist + 动作后落点校验；
5. `doctor` 环境自检、`--log-json` 结构化日志、退出码 0–5 的 kind 分类；
6. stealth.js + 自编 Chromium 的指纹一致性；
7. GUI 审批链路（Tauri）。

**C. 实现方式不同（行为细微差别）**
- **Space 语义**：ego 同进程分区（省内存、可 handOff 给用户），我们多进程隔离（更重、3 Space ≈ 2.4GB，但有 TTL 回收）。
- **ref 失效条件**：ego 裸 CDP 也会让 ref 失效；我们跨文档 seed+1000，旧 ref 不静默指错。
- **输出格式**：ego 纯文本 + 末行机器可读状态行（`ready/finished/user_control/closed/unknown`）；我们 `--json` 单行 JSON + 人类可读双轨。
- **退出码**：ego 只有 0/2/3/1；我们 0–5 并带 `kind`（`bad_arg`/`kernel_unavailable`/`element_not_found`/`blocked`…）。
- **错误分级**：ego 有 transient/permanent 错误分类（3011 行的 element-resolver）；我们目前只有退出码 + 文本。

---

## 2. 目录结构与架构

| | ego(lite) | agent-browser |
|---|---|---|
| 布局 | `package/ego-browser/`（npm 包 ego-browser-v2）、`skills/`、`plugins/`、`docs/`、`spec/`、`.github/`、9 语言 README、AGENTS.md | `crates/ab-core`（kernel/cdp/space/snapshot/action/agent/cookie/control/stability/reaper）、`ab-api`（axum）、`ab-cli`（CLI+MCP+testserver）、`ab-gui`（tauri 2）、`scripts/`、`docs/`、`reports/`、`skills/`、`tests/fixtures` |
| 分层 | `index.ts → run.ts → browser-runtime.ts`（CDP 传输，走 `ego.sendCDPMessage`）+ `driver/{nav,pointer,keyboard,observe,waits,files,load}` + `page-model.ts`（5047 行）+ `element-resolver.ts`（3011 行） | `ab-core::agent::cmd` 统一命令实现（CLI/serve/MCP 同源）；`snapshot/{injected.js,stealth.js,frames.rs}`；`kernel/{detect,mod}`；`space`；`action`；`cookie/{crypto,db}`；`control`（GUI 审批通道）；`reaper`；`watchdog`；`stability` |
| 传输 | App 内置原生绑定 `globalThis.ego` → `ego.sendCDPMessage`；session attach 缓存 2s TTL、10k 事件队列 | WebSocket CDP（tokio-tungstenite）；每条命令一个连接或 serve 持长久连接缓存 |
| 构建 | esbuild → rollup 单文件 `dist/out/index.js`（TS 5.8、prettier、lefthook） | Cargo workspace，`cargo build --release`（rust 1.80、edition 2021） |

---

## 3. CLI / API / 配置项

**ego-browser CLI（源码实际）**：只有 `nodejs`（stdin JS）、`skill`、`upgrade`、`help`、`mcp request status|init|wait <client> --json`。文档站写的 `ego-browser open/click/snapshot` 动作子命令**源码里已不存在**（文案漂移）。
- 脚本环境：不继承 shell env（禁 `process.env`）、ESM、`evaluate()` 无超时选项。

**agent-browser CLI**：16 个子命令——
`serve`、`doctor`、`open`、`title`、`url`、`snapshot [--format text|json] [--scope page|viewport] [--diff]`、`click <ref|@ref|ref=N|selector|role=…|href=…>`、`type`、`press`、`scroll`、`screenshot [-o]`、`evaluate`、`space new|list|close|reap`、`wait-for`、`tabs`、`cdp-raw`、`mcp`、`cookies`。
- 全局参数：`--space` `--json` `--chrome` `--headless` `-v` `--allow-domain` `--allowlist` `--log-json` `--direct` `--approve true|gui` `-V`
- 环境变量：`AGENT_BROWSER_HOME`、`AGENT_BROWSER_KERNEL` / `AGENT_BROWSER_CHROME`、`AGENT_BROWSER_TIMEOUT_SECS`、`AGENT_BROWSER_DIRECT`、`AB_TTL_SECS`、`AB_SERVE_TTL_SECS`
- **无配置文件**（只有 flag + env）。

**MCP**：ego 是回退路径（`space_open`/`code_run`，2s 超时，客户端 ID 白名单 9 种）；我们是 12 工具的主路径，`isError=true` + `{ok:false,error,kind,exit_code}`。

**差异**：我们没有 `upgrade`/`skill` 类自管理命令；没有 JS 脚本 API（`TaskSpace`/`Page` 那一层）；没有 `fetch`、`events`、`mouse.*`/`keyboard.*` 的细粒度入口（只有 cdp-raw 兜底）。

---

## 4. 默认行为与边界情况

| 维度 | ego(lite) | agent-browser |
|---|---|---|
| 默认内核 | 自研 Chromium（App 内置） | 系统 Chrome 优先 → Edge 回退；`--chrome` 显式；`AGENT_BROWSER_KERNEL` 可覆盖 |
| 有头/无头 | GUI 浏览器（有头） | 默认 headful；`--headless` 可选 |
| Space 默认 | — | `default` |
| 无 allowlist | — | 不限制（显式设计） |
| 危险动作无 `--approve` | — | 直接拒绝（5） |
| ref 过期 | 导航/DOM 变化/裸 CDP 后必须重新 snapshot | 跨文档失效并报错；同文档内稳定 |
| 页面数建议 | ≤5 个 page、复用 Page | 无硬限 |
| 会话/空闲 | — | serve TTL 300s；space reap TTL 600s；空闲 Space 可被回收 |
| 资源 | 单浏览器进程内分区 | 每 Space 独立内核（内存大，README 已注明 3 Space≈2.4GB） |
| 平台限制 | 无 Linux 安装包；Windows 仅 x64 | 仅 Windows 实测过（cfg(windows) 10 处：DPAPI、taskkill）；Linux/macOS 未测 |
| 已知硬伤 | Linux 缺、Windows 装包问题多、空间崩溃 | closed shadow root 采不到；canvas/图片文字取不到；无代理池/行为伪装 |

---

## 5. 错误处理与日志

- **我们**：退出码 0–5 + `kind`；MCP `isError` JSON；`tracing` 日志 + `--log-json`（JSON Lines）；`doctor` 自检；每命令一行 `evt="cmd" cmd=… route=server_hit|direct elapsed_ms=…` 打点。
- **ego**：退出码 0/2/3/1；`element-resolver` 有 transient/permanent 错误分类；`ego://crashes` 崩溃上报；打印 usage 到 stderr。
- 差异：ego 错误分类更细（可重试 vs 不可重试）；我们日志更结构化且有 doctor/打点，但**没有崩溃上报**、也没有 retry 策略层。

---

## 6. 性能

- 我们实测（.22）：`title` 走 serve 快通道 **231ms**（ssh 隧道 overhead 在内；.22 本机 53ms）；`snapshot` 约 300ms；直连 431/750ms 起。
- ego 官方口径：多动作 JS 带来 47–63% 提速；拒绝给 token 绝对数，强调比较要「同模型、同输入格式、同重试、同任务口径」。具体对照数据我们**没有实测**（无同任务 benchmark），这是发布时要补的一块。
- 两者都建立在 CDP 上；ego 在引擎内做 snapshot/locator 校验（JS shim 达不到），我们全靠注入脚本。参考：ego 称历史上 locator 校验占 snapshot 耗时 75–89%，后在引擎内下沉——我们用 S8 的「可点性检查合并单次注入」对齐了同类问题。

---

## 7. 依赖与构建

- ego：Node ≥22；运行期唯一依赖 acorn；构建 esbuild+rollup；CI：ubuntu-latest 跑 prettier → npm audit → `npm test`（build + 类型检查 + node --test）→ 插件 lint → tag 时打 275KB payload + gh release。lefthook pre-commit/pre-push。
- 我们：Rust 1.80+ / cargo；`cargo build --release` 即可（Cargo.lock 有）；依赖较多但都常规（axum/tauri 2/rusqlite bundled（自带 SQLite 编译）/aes-gcm/sha2/tokio/tokio-tungstenite/clap/jsonschema/reqwest/tracing/windows-sys）；**没有 CI**、没有 fmt/clippy 门禁记录（本地跑过 clippy -D warnings 为 0）。
- 差异：我们发布二进制需要 cargo 构建（或 GitHub Release 附预编译产物）；没有 npm 通道；没有自动化的 release 流程。

---

## 8. 安全性与权限

- 我们：allowlist + 动作后落点校验 + 危险动作三态审批（含 GUI 60s 超时）+ serve 可加 `--token` Bearer + cookie 库临时副本（tmp 后删除）。数据全本地（`%LOCALAPPDATA%\agent-browser`）。
- ego：权限设置仅当轮有效；`clearBrowserCookies` 等会清空整 profile 不可恢复（文档要求用户批准）；0.6.5.36 起禁止 agent 通过 Node CDP 桥碰扩展页/Service Worker；本地存储。
- 差异：我们的闸门是「动作级」，ego 是「浏览器权限级」；我们**没有 cookie 清除的确认门**、也没有扩展页屏蔽的机制。
- ⚠️ 发布前要扫：仓库里 `reports/*.md`、`scripts/ab.sh`、`scripts/accept-22.sh` 有内网地址 `192.0.2.22` / `worker@`（12 个文件命中），必须脱敏或移出公开仓库。

---

## 9. 测试覆盖

- 我们：27 个 `#[test]`/`#[tokio::test]`（ab-core/ab-cli）；11+ 个实机验收脚本 `scripts/accept-*.ps1`（S1–S8、TTL、serve）+ `accept-22.sh` 入口；`tests/fixtures`；报告 reports/S1..S8 记录真机数字。**无 CI 自动跑**，验收强依赖 Windows + Chrome + 目标机（.22）。
- ego：Node 内置 runner，44 个 `*.test.mjs` 与源码同目录 + 46 个真实浏览器 E2E 用例（`npm run e2e`，FakeEgo 双打、按指纹缓存跳过）；CI 每次跑。
- 差异：ego 有**可在 CI 复现**的测试 + E2E；我们是本地实机验收为主，未进 CI。

---

## 10. 文档

- 我们：`README.md`(158 行，中文)、`docs/protocol.md`(工具契约 133 行)、`docs/ref-egolite.md`(调研 800 行)、`docs/spec-s0-s1.md`、`PLAN.md`、`reports/S1..S8`(验收报告，含内网路径)。**无 LICENSE 文件（Cargo.toml 声明 MIT）、无 CHANGELOG、无 CONTRIBUTING、无示例目录、无截图/GIF、无英文 README、无 llms.txt、无 GitHub 模板**。
- ego：双语 12 语言站；llms-full.txt；changelog/roadmap/FAQ/compare（12 个 vs-* 含 vs agent-browser）/文章；Windows 独立文档路径；`npx skills add` 一行接入；`AGENTS.md` 开发规范；issue 模板（bug_report 含崩溃上报）。
- 差异：文档是**发布到 GitHub 后最大的门面差距**。我们至少要有：英文 README + 徽章 + 截图 + 安装说明 + 示例 + 许可证 + 行为对照表。

---

## 11. 打包与发布

- 我们：今天刚打的 `dist/agent-browser-win-x64.zip`（398MB，含 `agent-browser.exe` 13MB + `kernel\` 928MB 自编 Chromium 162 + SKILL.md + README.md），冒烟测试通过；无安装器；无版本号 tag；无 CI release；`dist/` 未入库（gitignore 没写它，`git status` 显示 untracked）。
- ego：GitHub Release 每 tag 自动出 275KB zip（SDK+指南+入口 skill；浏览器另从官网下 DMG 162.7MB / exe 19.2MB stub）；App 一周 5 个版本；有 changelog；有 `npx skills add citrolabs/ego-lite` 一键安装 skill。
- 差异：我们是「绿色 zip」，没有版本化、校验和、自动发布、安装引导。发布前要至少补：v0.1.0 tag + Release（附 zip + sha256 + 说明）+（可选）Inno Setup 安装器 + 轻量包（13MB，不带内核）。

---

## 12. 跨平台兼容性

- 我们：Windows 10/11 实测（前台 headful 用 schtasks 交互会话）；`cfg(windows)` 仅 10 处（DPAPI cookie 解密、taskkill 回收、kernel 探测路径）；其余代码是 tokio/CDP 跨平台的，**但 Linux/macOS 从未编译/测试过**——发布前要么补（至少 `cargo check` 过 + 基础 e2e），要么明写 Windows-only。
- ego：macOS + Windows（Windows beta），Linux 无安装包（roadmap，issue #982 还在追）。
- 差异：双方都没 Linux → 我们可以借此做差异化（Rust + 跨平台 CDP 外壳理论上 Linux 可行）。

---

## 13. 可扩展性

- 我们：Cargo workspace 分层清楚（core/api/cli/gui）；MCP 12 工具；CLI 子命令扩展成本低；**无插件机制**；skill 单文件；无 SDK 供外部程序 import（只能 CLI/MCP/HTTP）。
- ego：SKILL 分层 + 12 宿主插件；`help()` 运行时由 acorn 解析 bundle JSDoc 生成；`--sdk-path` 可换本地 build；TaskSpace/Page API 可被 App import。
- 差异：ego 面向「多宿主 agent 生态」；我们面向「CLI/MCP 通用接入」。要发布到 GitHub 建议至少提供一个 `examples/` 和 MCP 配置示例（Claude Code/Codex/Cursor）。

---

## 14. 优化建议（按优先级）

### 高（发布前/首发必须）
1. **加「多步脚本」入口**（`agent-browser script` 从 stdin 读 JS heredoc，或 MCP `script` 工具）——一次调用里 open→snapshot→click→wait→evaluate 全走完。理由：ego 官方把它列为省 token 的第一来源（47–63% 提速）。预期收益：往返次数/延迟/上下文体积显著下降。
2. **发布必备件**：LICENSE 文件（MIT，和 Cargo.toml 对齐）、CHANGELOG.md、CONTRIBUTING.md、`.github/`（CI + issue 模板）、英文 README（徽章/截图/安装/示例）、v0.1.0 git tag + Release 资产 + SHA256。
3. **脱敏**：`reports/`、`scripts/` 中 12 个文件命中 `192.0.2.22`/`worker@`——改成示例值或移出公开仓库。
4. **写清平台边界**：Windows-only 声明，或补 Linux/macOS 的最小验证（`cargo check` + headless 冒烟）。
5. **动作面补齐**：`hover`、`dblclick`、`select`、`upload`、`dialog accept/dismiss` 这些是真实站点绕不开的；先做 `hover`/`select`/`upload`。

### 中
6. **选择器语法**：补 `text=`、`xpath=`、`:has-text`、`>> nth=` 这些 ego 用户会拿来迁移的写法。
7. **错误分级**：引入 transient/permanent 分类 + retry 提示（对齐 ego 的可重试语义），并在 `--json` 的 `kind` 里体现。
8. **CI**：GitHub Actions（ubuntu 跑 `cargo test` + clippy + fmt；可选 windows runner 跑冒烟）。给 README 挂 badge。
9. **基准测试脚本**（同任务对比标题/token；`bench/` + 表格）：ego 拒绝给数字，但我们可以用实测数据说话；同时也是发布素材。
10. **examples/**：3 个能跑的小示例（HN 首页抽取、登录后截图、表单提交）＋ MCP 配置片段（Claude Code/Codex/Cursor）。

### 低
11. 多语言 README、llms.txt、文档站（可以先 GitHub Pages）。
12. Skill 分层（薄入口 + 版本化指南）＋ 多宿主插件（按 ego 的做法）。
13. `upgrade` 自更新、崩溃上报。
14. 可选：发布轻量包（仅 CLI 13MB，用系统 Chrome/Edge）+ 完整包（带 kernel 398MB）两档。

---

## 15. GitHub 发布前必须补齐的项（Checklist）

- [ ] `LICENSE`（MIT 全文；Cargo.toml 已声明 MIT）
- [ ] `CHANGELOG.md`（0.1.0 起了什么）
- [ ] `CONTRIBUTING.md`、`CODE_OF_CONDUCT.md`（可选）
- [ ] `.github/workflows/ci.yml` + `issue_template`/`pull_request_template`
- [ ] 英文 `README.md`（+ badges、截图/GIF、安装、quick start、CLI 一览、MCP 配置、退出码表）
- [ ] `examples/`（≥3 个可跑示例）
- [ ] 仓库脱敏（内网 IP / 用户名 / 本地路径）
- [ ] git remote + 推 GitHub + `v0.1.0` tag + GitHub Release 资产（zip + sha256）
- [ ] 明确载体：是否随 Release 分发自编 Chromium（需附 Chromium 的 LICENSE/版权声明文件）
- [ ] 跨平台声明（Windows only？）
- [ ] skill 文件的发布路径（`npx skills add` 式接入或手动 copy）
- [ ] `dist/` 处理：不入库（写进 .gitignore）或改走 Release
- [ ] 安全扫描：无 API key / 无凭据 / 无个人路径

---

## 16. 整体差距总结 + 下一步行动清单

**差距**：
- 功能宽度：ego ≫ 我们（动作面 15+ vs 7、定位语法 5 vs 4、等待原语 5 vs 1、有文件上传/对话框/拖拽/多步 JS）。
- 架构差异：ego 是「闭源引擎 + 开源 SDK 的两层」，我们是「全开源外壳 + 任意 Chrome/Edge」，Space 模型不同（同进程分区 vs 进程隔离）。
- 工程化：ego 有 CI/测试/发布/文档站/多语言；我们**几乎全缺**（无 LICENSE 文件、无 CI、无 CHANGELOG、无英文文档、无示例）。
- 我们的**独有优势**：全开源、Rust、进程级 Space 隔离 + TTL 回收、serve 快通道（231ms→53ms）、GUI 审批、allowlist 落点校验、stealth/自编 Chromium 指纹一致、doctor/结构化日志。

**下一步（按顺序）**：
1. （今天就能做）加 `script` 多步入口（CLI + MCP）
2. 补 LICENSE / CHANGELOG / CONTRIBUTING / .github CI / 英文 README
3. 脱敏 reports/scripts 中的内网信息
4. git remote → GitHub → v0.1.0 tag → Release（zip+sha256）
5. 补 hover/select/upload/dialog 动作 + 选择器语法
6. 写 bench + examples

---

## 17. 需要你提供/确认的输入

1. GitHub 仓库路径（org/repo）与可见性（公开/私有）。
2. LICENSE 选型确认：`Cargo.toml` 已写 MIT——沿用 MIT？还是要 Apache-2.0？
3. 发布形态：只发轻量 CLI+skill（13MB），还是带自编 Chromium 内核（398MB zip；需附 Chromium/third_party 的许可声明）？
4. 是否把 `ab-gui`（tauri 2）放进首发，还是先只发 CLI/MCP？
5. 跨平台承诺：先写「Windows only」，还是要我把 Linux/macOS 的 `cargo check` 补上（需要 Linux 机器或 WSL）。
6. `reports/`（含验收数字和内网路径）要不要进公开仓库？我建议移出或脱敏后再放。
7. 是否要我现在就动手按上面顺序做（我可以从第 1、2 步开始）。
