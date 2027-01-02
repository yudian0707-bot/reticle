# Changelog

All notable changes to this project are documented here.

## 0.11.0 — 2027-01-02

> **Razor & Craft**：去其糟粕、留其精华 —— Lite-First 极速瘦身（安装包 −98% / CLI −66% / GUI −56% 零 SQLite）、四档 Slim MCP（默认 −65% / minimal −90% schema token 税）、全仓 100% ≤ 600 行、Windows / macOS / Linux 三平台 CI，以及吸收同类一线开源精华的 6 项新原语。

### Changed — Wave 1（去糟粕、Lite-First 瘦身）
- Release profile：`lto="thin"` + `codegen-units=1` + `panic="abort"` + `strip=true`（PE FileVersion 资源保留）。
- 移除 `reqwest`：核心新增零依赖本机 HTTP/1.1 客户端 `net/http_local.rs`（GET/POST、自定义头、Content-Length / chunked / EOF、超时），`kernel::probe_version` / `attach` / CLI `remote` 统一复用。
- `jsonschema` 移入 dev-dependencies：生产 `mcp --validate` 改轻量结构校验（完整 Draft 2020-12 仍在 `cargo test` 全量跑）。
- `cookies` 变 feature（`default=["cookies"]`）；`reticle-gui` 以 `default-features=false` 依赖 core → 彻底脱钩 SQLite。
- `mcp_mrtr_fixtures.rs` 移入 `--features mcp-conformance`（默认不进生产 exe）；`testserver` / `bench` 迁出为可选 `reticle-testserver.exe` / `reticle-bench.exe`（`--features test-tools`）；主 CLI 移除隐藏 `testserver` / `bench` 子命令。
- 删除 API 遗留路由 `/open` `/title` `/url`（空 Policy 绕过 allowlist/SSRF）→ 统一 `/cmd/{op}`；`guard_landing` 对 `current_url()` 错误改为 fail-closed。
- GUI：三个 Tokio Runtime 合并为共享 `multi_thread` 单 Runtime；监控/切换复用 Session 单条 CDP 连接；Obscura Space 的 `/api/capture` 与 `/api/probe` 在 `serve.json` 存活时经 serve 池执行；`/api/probe snapshot` 冷页先 `snapshot::ensure` 注入。
- 仓库清仓：删除 29 个历史验收脚本与 10 张重复全尺寸 PNG（海报全面引用 `web/*.jpg`）、删除未引用 docs 截图副本。
- `reticle engine install chromium [--version stable|ver] [--url <zip|path>]` + `remove chromium`；托管引擎目录 `<root>/engines/chromium/` 进入内核探测第一优先级。
- **Lite-First 打包**：`build-portable-zip.ps1` / `installer/build.ps1` / `reticle.iss` 默认出 Lite（~6 MB，−98%）；`-BundleKernel <dir>` 保留旧 full 路径。

### Changed & Added — Wave 2（单源 Serde · 四档 Slim MCP · 全仓 ≤ 600 行 · CLI 收敛）
- **单源 `Op` Serde**：统一 `flow::op_from_step`、`render::step_from_op`、`mcp::op_from_tool`；`flow::append_step` / `append_step_async` 加 `SpaceLock`；`flow run -` 支持从 stdin 直接跑裸 JSON `op` 数组；9 参 `remote::try_exec` 收口为 `ExecEnvelope`。
- **全仓 100% ≤ 600 行**：拆分 `attach.rs`（1,129 行 → `attach/{mod,discover,lease,tests}.rs`）、`space/mod.rs`（792 行 → `space/{mod,state}.rs`）、`snapshot/mod.rs`（724 行 → `snapshot/{mod,types}.rs`）；全仓 `crates/` 所有 `.rs` 文件 ≤ 585 行。
- **四档 Slim MCP**：
  - `slim`（**新默认**，12 工具，7,093 字符，−65.3% schema token 税）：`click` 合并 `action=click|dblclick|hover`，`type` 支持 `submit: true` 与 `approve`；
  - `minimal`（3 工具，2,041 字符，−90.0%）：`run`（单 `op` 或批量 `ops`）+ `snapshot` + `read`；
  - `core`（20）/ `full`（26）+ `--allow-attach`（`connect`）完整保留；`script`/`run(ops)` 在 MCP 侧统一包装对象满足 `outputSchema`；`tab new <url>` 全链路闭合 SSRF 防护。
- **机器错误码 `"code": "stale_ref"`**：过期/未知 ref 在 CLI / MCP / HTTP 三端统一返回 `"code": "stale_ref"`（退出码 4）。
- **CLI 分组与自省**：新增 `observe <network|console|errors|har>`、`assert <text|url|selector>`、`connect --launch-profile` 与全局 `--help-json`；旧命令名作为隐藏别名 100% 兼容。

### Added — Wave 3（三平台跨 OS + 6 项一线绝技 + 展示站精修）
- **Windows / macOS / Linux 三平台核心与 3-OS CI**：新增 `platform.rs` 收口 OS 数据目录、Unix 脱离进程组 `process_group(0)` + 进程组树杀（`kill -9 -- -<pid>`）、跨平台解压（magic-byte 识别 zip/tar、流式 tar 迭代防头炸弹、macOS `.app` bundle 完整安装与 confined 相对符号链接两跳逃逸防护）；`.github/workflows/ci.yml` 升级三系统矩阵。
- **`reticle skills get [core|mcp|flow|all]` & `skills install --harness claude|codex|cursor|agents|all [--global|--dir]`**：版本锁定内置 Skill 与多端 Harness 一键落盘。
- **`reticle extract table [--root] [--index] [--format json|csv]` & `extract meta`**：HTML 节序 `tHead → tBodies → tFoot`（忽略嵌套内表）、`colspan`/`rowspan` 节内展开、表头防覆盖去重（`Score`/`Score_2`）、多表 RFC-4180 CSV 与 OpenGraph/Twitter/JSON-LD 元数据，支持 `expect_doc` 与子 frame ref。
- **`reticle diff <A> <B> [--mode snapshot|visual] [--threshold] [--fail-on-diff] [--out diff.png]`**：纯 Rust 忽略 ref 漂移的文本差分 + 128 MiB 防 OOM 封顶的 RGBA 像素视觉差分（徕卡朱红差异图、RAII `TmpGuard`）。
- **`reticle memory <show|save|list|clear>`**：本地零云端站点记忆（`<RETICLE_HOME>/sites/<domain>.md`，排他锁 + 原子落盘 + 防路径穿越与 Windows 保留设备名）。
- **`snapshot --root @ref`**（严格 `expect_doc` + `stale_ref`）、**`type --submit`**（别名 `fill`，高危付款表单审批 + MCP MRTR + 子 frame 提交 + settle）与 **`connect --tab-group <NAME> [--tab-group-color]`**（独立租约 Agent 标签页，阻断 `tab switch/new/close` 越界）。
- **文档与展示站**：同步 `README.md` / `README.zh-CN.md` / `docs/protocol.md` / `docs/index.html`（3×2 对称网格、Light 主题 WCAG `--accent` 修复、下载卡基线对齐；独立视觉评审 6/6 均 9.2–9.5/10）。

## 0.10.0 — 2027-01-02

### Added — Dual-Engine & Stealth Core（Wave 1）
- **第二引擎 Obscura**（纯 Rust 无头 CDP，v0.3.0）：`KernelKind::Obscura`、`EngineChoice {Chromium, Obscura, Auto}`、`EngineCaps`（`true_isolated_world:false`、`system_info_pid:false`、`overlay_supported:true`、`~20ms` 冷启…）。
- 全局 `--engine <chromium|obscura|auto>`（env `RETICLE_ENGINE`）与 `--obscura <PATH>`；未显式指定时已用 Obscura 的 Space 自动沿用落盘引擎，显式冲突给出 `space close` 提示。
- **Auto-Serve 持久化桥**：单条 CLI 访问 Obscura Space 时自动在后台拉起 `reticle serve --port 0`（SessionPool 长连接），`open → snapshot -i → click @ref → read → screenshot --annotate → pdf` 跨 CLI 进程 100% 共享页面；serve 请求体带 per-request 引擎意图（`exec_with_launch`）。
- **`--engine auto` 智能回退**：新 Space 优先 Obscura；Obscura 启动失败 / `Unknown domain` 等不兼容错误时自动释放 Space 并透明切 Chromium 重试一次，`--json` 附 `"engine":"chrome","fallback_from":"obscura"`。
- **`reticle engine`**：`list [--json]` · `install obscura [--version v0.3.0] [--variant …] [--url …]`（官方下载 SHA256SUMS 必校验 → 解压到 `<root>/engines/obscura/` → `--version` 验收）· `remove obscura [--yes]`（先停运行中 Obscura Space）。
- `doctor` 新增「引擎（Obscura）」行；`space list` / `spaces_overview` 增 `engine` 字段（表格 ENGINE 列）；MCP `open` 增 `engine` 参数、`spaces` 返回每 Space `engine`。
- `injected.js`：`window.__ab` 用 `Object.defineProperty(enumerable:false)` 挂载（Obscura 共享 window 时 `Object.keys(window)` 保持干净）。
- 新测试套件 `tests/obscura.sh`（34 项，真机 Obscura + 隔离 `RETICLE_HOME`；未装时优雅 skip）。

### Added — Wave 2（吸收 Obscura 精华 + 体验升级）

- **`--block-trackers`**（`RETICLE_BLOCK_TRACKERS=1`）：内置 **200+ 条**广告/分析/遥测/指纹 URL 规则（Google/Meta/TikTok/LinkedIn/百度/CNZZ/Umeng/51la/GrowingIO/Sensors/Hotjar/Clarity/Mixpanel/Segment/Amplitude/Sentry/Datadog/NewRelic/Taboola/Outbrain/Criteo/FingerprintJS 等），`open` 时用 `Network.setBlockedURLs` 零 DOM 注入拦截；同 Space 不带 flag 的下一次 open 显式清空恢复；Chromium 与 Obscura 双引擎生效；`open --json` 仅在开启时附 `block_trackers:true`。
- **`--block-private-network`**（`RETICLE_BLOCK_PRIVATE_NETWORK=1`）SSRF 防护：IPv4/IPv6/IPv4-mapped/CGNAT/云元数据（169.254.169.254）全域判定 + localhost/metadata/.internal 主机名 + 仅 http/https（放行 about:blank）+ DNS 全地址复核（防 rebinding）；`open` 导航前预检 + 导航落点复核；`fetch` 初始 URL + CDP `Fetch` 域逐跳拦截（重定向到私网的目标请求不会发出）；Obscura 启动不再传 `--allow-private-network`（原生 Rust 网络栈 socket 层兜底）；MCP `open`/`fetch` 支持 per-call `block_trackers` / `block_private_network`。
- **`reticle emulate`**（+ MCP 工具 `emulate`，默认档 25 → **26**）：预设 `desktop/mobile/tablet/iphone/android` + `--viewport/--dpr/--color-scheme/--reduced-motion/--ua/--touch/--reset`；`Emulation.*` 经 serve 会话池跨 CLI 进程持久；`--record`/flow 2.0 可录可回放；Obscura 上次级 Emulation 域失败记 `warnings` 优雅降级。
- **`reticle links [--root|--same-origin|--limit]`**：`<a href>` 绝对 URL 去重抽取（text/rel/title/external）；**`reticle batch <url...>|--file`** 并发批量抽取（`--mode read|links|text|eval`、`--expr`、`--concurrency 1..16`、`--timeout-ms`、`--output` NDJSON；严格按输入顺序、stderr 汇总、临时 Space 零残留；继承 `--engine`/网络防护旗标）。
- **GUI 3.0**：SPACES 卡片与遥测 HUD 增 CHROME/EDGE（冷灰发丝）/OBSCURA（微光琥珀 + 静音点）引擎微标；Obscura Space 花样展示「HEADLESS ENGINE · OBSCURA · STEALTH ACTIVE」待机取景窗（`/api/capture` 一键静帧 + `/api/probe` snapshot/read），screencast 不支持时静默待机不刷错。
- **分发与文档**：`scoop/reticle.json`（`checkver: github` + autoupdate + extract_dir）；展示站 v0.10 双引擎 Spec 对比板块 + Wave 2 能力矩阵 + 重拍全部截图；README×2 / protocol §10 / ROADMAP / SKILL 同步；`tests/v010.sh` 76 项新真机套件（gate 20/20）。

## 0.9.0 — 2026-12-30

> **Rock-Solid & Token-Sharp**：三段逐行审计 + 2026 同类标杆对标后的「铁壁排雷 → 新能力 → 加固收口」。

### Fixed — Wave A（Core · CLI · MCP · Flow 2.0 排雷）
- 5 个 P0：`@ref` 令牌参数识别、SessionPool 中毒（stale 必失效、仅 sideless 重试）、MCP HTTP Origin 严格解析、allowlist 下 fetch 相对 URL 预解析 + 重定向 `redirect:"manual"`、snapshot 注入脚本同 tag 计数/CSS.escape。
- 6 组 P1：assert 模式与 flow 步骤一致性、MCP 工具表/注解、attach 回收、schema 校验、CLI 参数（`allow_hyphen_values` 保留）等；回归：flow 62 · attach 93 · mcp-mrtr 41 · mcp-http 18 · iw-golden 16。

### Added — Wave B（标杆新能力）
- `snapshot -i/--interactive`（只留可交互节点 + 标题上下文；密集正文页 2773 → 210 chars，**−92.4%**）与 `snapshot --depth N`（真实 DOM 深度剪枝，`0` 为参数错 rc2）。
- `reticle read [--root] [--max-chars]` + MCP `read`：isolated world 干净 Markdown（article→main→[role=main]→最大文本块；清 nav/footer/aside/script/隐藏；标题/列表/表格/链接/代码块；顶部 `# 标题` + `> URL`；`truncated`/`total_chars`）。默认 MCP full 档 **24 → 25**（core 20 / +attach 26）。
- `screenshot --annotate`（纯 Rust 解码 PNG → 画琥珀框/黑曜外描边/黑曜胶囊 `@N`，零 DOM 注入，返回 `annotations` 映射）与 `screenshot --target`（文档坐标 clip + 4px 留白）。
- `click/dblclick/type/press/select --delta`（CLI `--delta` / MCP `delta:true`）：动作前后文本基线多集差 `{url_changed,prev_url,url,added,removed,truncated}`（各 ≤30 行）。
- 一等导航 `back` / `forward` / `reload`（含 `--record` 与 flow 回放）、`pdf <out> [--landscape] [--no-background] [--scale]`（printToPDF）。
- 交互式 `reticle assert-text/assert-url/assert-selector`（`--target/--text/--mode/--contains/--regex/--state/--count/--negate/--record`）+ `precheck` 静态预检全覆盖；`@file` 扩到 evaluate / wait-for / select value / fetch --body / snapshot --root / assert-text；`type/select/upload` 配 `--target-file` 可省 target。
- 样张 `assets/screenshots/annotate-1440.png`（1440×900，10 标注）。

### Changed — Wave C（光学标注精修 + GUI 3.0 加固 + 运维清雷）
- `annotate.rs`：按 DPR（1×/2×/3×）渲染 7×9 细笔画等宽点阵字；胶囊 `pad_x=4dpr / pad_y=3dpr / gap=2dpr`；琥珀框外加黑曜石对比外描边（实心琥珀按钮不融底）；`stroke_rect` 四角不叠半透明；胶囊落位「顶左外→底左外→顶右外→水平错位」。
- GUI 本地服务安全：每会话 32-byte 随机 token（`GET /` 内联 + `HttpOnly; SameSite=Strict` cookie；`/api/*` 与 `/ws` 需 `X-Reticle-Token`/cookie/`?token=`；`<control_dir>/gui.token` 权限收紧）；`Host` 仅 `127.0.0.1:<port>` / `localhost:<port>`；带 `Origin` 必须精确同源（跨站/伪造 Host → 403，缺 token → 401）。
- GUI 推流：`screencast_gen` 改 `watch` 频道（`select!` 立刻响应切 Space/resize，不再被帧流饿死）；10s FPS 均值后 `count=0`；`screencastFrame.metadata.deviceWidth/Height` 记录并随 WS `frame`、`/api/state`（`viewport:{vw,vh}`）、`hello` 下发。
- GUI 前端：首帧/`resize`/紧凑切换/拖拽分栏都重算 `fitCanvas` 且按 `kx/ky` 分开缩放；`mousemove` 透传 `buttons`（后端不再强制 0）；`<canvas tabindex="0">` 获焦后单键直进网页、`Esc` 释放焦点，`Alt+I/F/T` 面板快捷键随时可用，`?/I/F/T//` 严格 `!ctrl/meta/alt`；帮助/审批浮层拦截所有按键；单槽帧解码防乱序；Aim 悬停请求单调序号；涟漪上限 20；`sendText` 后刷新发送键态；地址栏保留显式 scheme 且内网补 http://；WS 指数退避 1→2→4→10s、断线日志去重、`hello` 重同步。
- GUI 后端：关闭最后标签先开 `about:blank` 再关旧页；`tail_events` 检测 seq 回退（清空/重建）重置 `last_seq`；`flow::append_step` 原子替换 + `/api/flow/append` op 白名单；`/api/state` 三查询 `tokio::join!` + browser PID 缓存。
- GUI 源码拆分：`server.rs`（1103 行）→ `hub.rs` / `routes.rs` / `input.rs` / `ws.rs` / `server.rs`（全部 ≤600 行）。
- 安装包与脚本：新增 `installer/kernel-permissions.cmd`（`build-portable-zip.ps1` 带内核时强制打包）；`crates/reticle-cli/build.rs` 嵌入 `VS_VERSION_INFO` + `assets/icon.ico`（`reticle.exe` 的 `FileVersion` 真实可读）；`install.ps1` TLS1.2 / `.tmp`+SHA256SUMS 校验+原子替换 / 仅 404 当旧版无 GUI / 精确 `;` 分段 PATH + 刷新当前会话 / 区分只读权限与进程锁 / 开始菜单快捷方式；`reticle.iss` 精确分号边界 PATH（`[Code]`，不误伤 `reticle-dev`）、`UninstallDisplayIcon` 指 GUI、`CloseApplications=yes`、安装/卸载进程检查；`sign.ps1` 补 `reticle-gui.exe`；`installer/build.ps1` 打包前签名 + 每次强制刷新 docs/assets；`publish-remotes.ps1`：`-SkipGithub` 跳过 github 比对、Gitea GET 仅 404 返 null、资产上传 3 次指数退避 + 逐项先删旧再传新 + URL 编码；`canary.sh` 按真实 observe 结构统计 net/console/page 错误；`canary-record.py` 原子写 state、告警 ID 带指标后缀、基线改最近 8 条健康样本中位数（≥3 条才告警）。
- 展示站与文档：`docs/index.html` 复制降级 + `COPY FAILED`、文档链接指 GitHub blob + `docs/.nojekyll`、tabs/面板 ARIA + 方向键、海报卡键盘可开 + 灯箱背景关闭 + 复制 alt、消除对比滑块双 tab stop、融入 0.9.0 亮点；`docs/{protocol,DESIGN,MAINTENANCE,ROADMAP}.md`、`README*.md`、`skills/reticle/SKILL.md` 同步 25 工具与 GUI 3.0 鉴权；重拍 `gui-*` / `site-*` 截图并镜像 `docs/assets/screenshots/`。

## 0.8.0 — 2026-12-27

> **Craft & Precision**：把「对外门面 / 控制台 / 终端 / 录放」统一到同一套精密仪器语言。

### Added — GUI 3.0（光学取景器控制台）

- 控制台重做为精密仪器：发丝括线、双环琥珀准星、停靠式 **Aim** 元素检视卡（tag / 尺寸 / selector）、
  **Dark · Optical Ink** / **Light · Studio Paper** 双主题、1100 px 紧凑布局、事件流 ERR/NET/CON/ACT 计数胶囊、
  「人工接管（Pause Agent）→ 交还」；附 `prefers-reduced-motion` 降级。
- 4 张定版实拍：`assets/screenshots/gui-{dark-1440,light-1440,aim-1440,compact-1100}.png`；双主题展示图 `gui-showcase-1600.png`。

### Added — CLI 精密终端

- 统一风格引擎 `crates/reticle-cli/src/cli/style.rs`：`--json` / 非 TTY / `NO_COLOR` 严格 0 ANSI；
  TTY（或 `RETICLE_FORCE_COLOR=1`）启用琥珀 `#D7A052` / 翡翠 `#3E8E6A` / 朱砂 `#C8543F` / 柔灰语义色，
  CJK 宽度对齐、等宽表格与发丝线。
- 精雕 `doctor` / `space list` / `tabs` / `network` / `flow run|inspect` 的人类可读输出（`--json` schema 不变）。
- `doctor` 内核版本未知时显示 `内核 chrome`，不再出现 `vunknown`。

### Added — Flow 2.0

- 录制扩展：`hover` / `dblclick` / `upload` / `tab`。
- 断言 op：`assert-text`（contains/exact/negate）、`assert-url`（子串/正则/negate）、`assert-selector`（exists/visible/count/negate）。
- `flow inspect`（步数 / `${var}` 变量 / 每步 op 与目标）、`flow run --from-step N`（1-indexed）、
  `flow run --report out.html`（零依赖单文件回执：KPI、步骤表、失败步内嵌截图、`--observe` 摘要）。
- UTF-8 免疫：全局 `--target-file <path>` 与 `@file` 值参数（去 BOM、去末尾单换行；`@@` 输入字面 `@`）。

### Changed — 工程结构

- 四大巨石拆分（全部非测试文件 ≤600 行，最大 539）：
  `cli/mod.rs` 2084 → 113；`action/mod.rs` 1998 → 149；`agent/cmd/mod.rs` 1539 → 172；`mcp/mod.rs` 1474 → 151。
- CDP Overlay 统一品牌琥珀（`highlight_point` / `highlight_selector` / `highlight`，`showInfo:true`）。

### Added — 门面与运维

- `docs/index.html` 零依赖静态展示站（双主题、GUI 对比滑块、能力切换、海报灯箱、下载矩阵）；
  海报 #4 更新 「Twenty-four tools. 0.1 ms pool.」、新增 #5 「Record once. Take over anytime.」。
- `install.ps1` 同时安装 `reticle.exe` + `reticle-gui.exe`；PATH 上落后副本未锁自动同步、被锁按 PID 报告并给一键替换命令。
- 新增 `reticle Canary 周检`（`0 10 * * 0`，isolated，15m）+ `scripts/canary-record.py`；
  `reports/canary-history.jsonl` 记录 p95 并做 >35% 退化告警；月检 cron 增加 `cargo audit` / 双二进制 / 四目录行数检查。

## 0.7.0 — 2026-12-26

> 合并发布 **v0.5.1（止血）+ v0.6.0（体验跃升）+ v0.7.0（轻录放 · 工程拆解 · 质量与 Canary）**。
> 不补发过渡版；`v0.5.0` 的 tag 与资产保持不动。下面按阶段列出全部变更。

### 0.5.1 · 止血（2026-12-26）

#### Fixed — 稳健性（D 支线，已合并）

- **iframe 归属**：`<iframe>` 行与子 frame 改为按 `DOM.describeNode` 的原生 `frameId` 精确对应（多个 `about:srcdoc` + OOPIF 混排不再错挂）；新增 `tests/frames.sh`（12 项，含 50 次快照的 target 泄漏检查）。
- **OOPIF 会话泄漏**：子 frame 的扁平会话用完 `Target.detachFromTarget`，serve 长跑不再线性堆积 session。
- **`network --failed`**：`canceled:true` 的请求不再算失败（哪怕记录里还带着 `error`）；新增 `network_is_failed` 单测 3 项。
- **SpaceLock 异步化**：锁等待改 `tokio::time::sleep`，并与 open 本体共用同一个 `OPEN_TIMEOUT` 预算（不再出现 40s 最坏路径）。
- **CLI watchdog**：上限改为 `max(120s, 命令预算 + 15s)`，`wait-for --timeout-ms 200000` 不会被 CLI 先杀掉。

#### Changed — isolated world / stealth（B 支线，已合并）

- 7 处引擎内部求值（`stability` 的 SETTLE/NOTICES、`action` 的 settle probe 与 scroll 三连、`cdp` 的 error page / wait_ready / current_url / current_title、`wait_for` 的 selector/text/url）全部迁到 `evaluate_isolated`；用户显式 `evaluate` / `fetch` / `wait-for --fn` / `webmcp` 仍在主世界。
- 删除 `stealth.js` 死代码；headless UA 改由 `Emulation.setUserAgentOverride`（协议层）处理；审计报告 `reports/0.5.1-stealth-audit.md`。
- `wait_for`：轮询期间保活（`min(5s, TTL/2)` touch）+ 单次求值 `timeout(min(剩余, 1s))`（死循环页 451ms 返回退出码 4）；`navigate` 只对瞬时错误重试；`wait_ready` 超时在 open 报告里透出 `ready_timed_out`。
- 新增 `tests/isolated-world-poison.sh`（13 项：主世界 `MutationObserver/requestAnimationFrame/scrollTo` 被置空后 snapshot/click/scroll/wait-for 仍可用）。

#### Added — WebMCP 双形态（C 支线，已合并）

- 读端 `window.toolManager || document.modelContext`；工具元数据兼容 `origin ?? source.origin`；执行优先 `Tool.execute()`，退回 `executeTool()`；字符串结果尝试 `JSON.parse`。
- `webmcp invoke` 补安全闸门：工具名/参数命中危险词（付款/删除…）需 `--approve true`（否则退出码 5）；配置 allowlist 时工具来源 origin 也要在白名单里。
- `tests/webmcp.sh` 5 → **11** 项（新形态 list/invoke/字符串结果、危险词拒绝与放行）。

#### Changed — MCP 连接池 / 去双实现 / serve dialog（A 支线，已交付）

- **`reticle_core::space::SessionPool`**：按 Space 缓存一条已 attach 的 CDP 长连接（空闲 TTL `RETICLE_SERVE_TTL_SECS`，默认 300s；stale 自愈；并发首开只留一条连接）。`reticle serve`、`reticle mcp`（stdio）、`reticle mcp --http` 三端共用同一份实现。
- **MCP stdio 并发化**：每个请求 `tokio::spawn`，响应经同一把 stdout 锁串行写出；`notifications/cancelled` 会 abort 在途任务并回 `-32800`。一条 5s 的 `wait_for` 不再阻塞同会话的 `spaces`/`tabs`。
- **删掉 `agent/mod.rs` 的 12 个重复工具实现**（约 390 行）：MCP 全部改走 `SessionPool` + `cmd::exec`，与 CLI `--json` / serve 共用同一份代码。顺带修掉 5 处漂移：MCP `spaces` 补齐 `mode/attached/pinned/idle_ms/uptime/idle`；iframe/OOPIF 的 `ref` 能正确分发到 `snapshot → click/type`；MCP `approve:"gui"` 真正走 GUI 审批；`click --json` 带 `danger/danger_reason`；去掉 `exec_op` 重复的 `guard_after`。
- **对话框快通道**：`CdpClient` / `CdpTransport` 改为可克隆（共享同一条 WS、`isolated_ctx`、`ready_timed_out`）；serve 的 `CachedSession` 另持一份 client，`Op::Dialog` 不抢会话互斥锁，直接发 `Page.handleJavaScriptDialog`。弹框卡住渲染进程时，`dialog accept` 仍能在毫秒级返回。
- **危险预检进 frame**：新增 `action::probe_danger_in_frame` + `cmd::danger_of` 的 frame 分发 —— MCP 的 MRTR 第一轮现在也能处理 iframe/OOPIF 里的 `ref`。
- **新增 `tests/mcp-latency.sh`**（8 项硬指标，全部实测）：
  - 同一 stdio 会话 20 次 `title` p50 **0.1 ms**、20 次 `evaluate` p50 **≈1.4 ms**（会话池复用连接）；
  - 并发 `wait_for(3s)` 时 `spaces` **≈2 ms** 返回；`notifications/cancelled` 立即回 `-32800`；
  - MCP `snapshot` + `click` 命中 srcdoc iframe 与 OOPIF 内的 `ref`；
  - serve 下页面弹 `confirm()` 时 `dialog accept` **≈3 ms** 返回（不被会话锁阻塞）。
- 老 HTTP 端点 `/open`、`/title`、`/url` 也改为走同一个池（不再每次新开会话），`/health` 报 `cached_spaces` 来自池。


### 0.6.0 · 体验跃升

#### Added — Snapshot 引擎

- 无名 `clickable` 默认折叠（祖先 1–2 层内已有 button/link/menuitem/tab ref、自身无名且无 aria-label/value/href）；
  `--raw-clickable` 还原（`tests/iw-golden.sh` 用它守住 v0.4.0 逐字节金标）。
- 局部快照 `snapshot --root <ref|selector>`：只采集子树，突破 400 节点上限，产出的 ref 可直接 click/type
  （CLI / serve / MCP 全支持）。
- 可见模态框（`aria-modal="true"` / `<dialog open>`）头部标注 `[modal active]`；节点预算被截断时补一轮
  「只走弹窗子树」，`stats.modalAppended=true` 可断言（裸 `role="dialog"` 不算模态，避免误标）。
- closed shadow root 轻门：`injected.js` 报 `hasCustomElements` / `noClosedShadow`，**大页面**（>200 节点）
  且无自定义元素时跳过 `DOM.getDocument(depth=-1, pierce)`；`--no-closed-shadow` 强制跳过；
  `stats.closedShadowScan` 如实记录扫没扫。

#### Added — 多标签页 & MCP 工具面

- `tab list|new [url]|switch <序号|targetId|url片段>|close [targetId]`（CLI / serve / MCP 同一实现），
  切换会重新 attach（同一条 WS）并把 `state.target_id` 落盘，跨 CLI 进程保持当前标签页。
- `open` / `click` 触发新弹出标签页时返回 `new_tabs: [{id,url,title}]`（只提示，不暗自切走）。
- MCP 工具档位 `--tools core|full`（默认 full = 24 工具：+ `tab` / `observe_query` / `webmcp` / `highlight`）；
  `--tools core` 保持经典 20；`--allow-attach` 才注册 `connect`（第 25 个）。
- 全部工具支持可选 `observe: true`：动作后附 `{network_failed, console_errors, page_errors}` 摘要。

#### Added — Attach 零摩擦

- `reticle profile launch <name> [--port 9222] [--url <url>]`：在 `<RETICLE_HOME>/user-profiles/<name>`
  建持久化 profile，以可见真浏览器 + 固定调试端口启动并自动 attach（`mode=attached`，`space reap` 不杀）。
  实测：设置持久 cookie → 优雅关浏览器 → 同 profile 再 launch，cookie 还在。

#### Changed — 性能

- `Page/Runtime/DOM.enable` 改并发；headless 跳过 `Page.bringToFront`；复用内核不再查 `SystemInfo.getProcessInfo`；
  `probe_version` 复用 `OnceLock<reqwest::Client>`；`scroll` 3 → 1 次求值（滚轮回退分支才补读一次）。
- 短 CLI 命令用 `current_thread` runtime；文件日志只在 `-v` / `--log-json` / `RETICLE_LOG_FILE` / 常驻服务时启用，
  并保留最近 7 个日志文件；启动时顺手清理 7 天前的自动截图。
- 实测（本机，v0.5.1 `52be5f8` vs 本版，各 3 轮）：`snapshot` 374 → 357ms、`scroll` 93–110 → 86–88ms、
  `open`（复用内核）471–482 → 447–465ms、`title` 68–87 → 62–73ms、`--version` 48–76 → 47–69ms。

#### Added — 动作探针收口到 `window.__ab`（0.6.0 Part 2）

- 目标解析（ref / CSS / `role=` / `href=` / `text=` / `xpath=`）搬进注入脚本的
  `window.__ab.resolveTarget`；`click` / `type` / `hover` / `dblclick` / `drag` / `select` / `upload`
  单次动作只传轻量 spec（不再每次重发 13KB `QUERY_HELPER_JS`）。
- 页面里还没有引擎时自动补注一次（`ensure_query_api`），行为与旧内联解析逐条对齐；子 frame 仍用内联版。

#### Added — reticle-gui 2.0（人机协同控制台）

- **推流止血**：帧改 `tokio::sync::watch`（只保最新一帧，不积压内存）；删掉「静态页每 2 秒 stop/start」的
  盲重启，只在断连 / 切 Space / 手动 resize 时重启；`/api/state` 暴露 `screencast_starts` 供验收。
- **交互补全**：三栏 `SPACES` / `VIEWPORT` / `EVENTS` 标题；左栏列出 Space（`owned`/`attached`/`pinned`/`dead`
  徽章）并点击切换；滚轮（`mouseWheel`）、右键、Ctrl 组合键转发；欢迎页在 `about:blank` 时显示并列出
  CLI + MCP 两种接入；Light/Dark 主题（跟随系统 + 手动切换，落地 `docs/DESIGN.md` 的 Light 色板）。
- **人机协同**：顶栏「接管中 / 交还 Agent」→ 落盘 `spaces/<space>.paused`；`cmd::exec` 在执行有副作用的
  动作前等待交还（`RETICLE_PAUSE_TIMEOUT_SECS`，默认 60s，超时 `kind=paused_by_human`）；
  右栏实时接 `spaces/<space>.events.jsonl`（网络失败 / console 错误高亮）；点击/高亮在画面坐标闪 300ms
  琥珀准星涟漪。

#### Changed — CLI「第一英里」与 doctor

- `--help`：`bin_name = reticle`、about 用一句话定位、14 个全局参数统一归入「全局参数」。
- `--approve` 支持裸写（`--approve` / `--approve true` / `--approve gui`，写在子命令前后都行）。
- 默认 stderr 只打 warn（`-v` 才 debug）；短命令不再起文件日志线程（只保留 7 个日志文件）。
- `doctor`：结论三档（全部通过 / 通过（N 个警告）/ 存在失败项），`--json` 带
  `status / warn_count / fail_count / conclusion`；活跃 Space 加 1s `Browser.getVersion` CDP 探活；
  去掉 `Space X: X:` 重复前缀；内核只探测一次。
- `space reap --once` 默认输出可读表格，`--json` 才输出 JSONL（`tests/attach.sh` 已同步加 `--json`）。
- `mcp --list` 末尾附 2 行接入指引；错误输出折平嵌套前缀并附「下一步建议」；`install.ps1` 结尾自动跑 `doctor`。
- 两版 README 加回折叠版「常见排查速查表」。


### 0.7.0 · 轻录放 · 工程拆解 · 质量与 Canary

#### Added — `reticle flow` 轻录放

- 全局 `--record <file.json>`：`open/click/type/press/scroll/select/wait-for` 执行成功后自动追加一步；
  瞬时 `ref` 会翻译成**稳定候选链** `targets`（`data-testid` > `#id` > `role+name` > `text=` >
  placeholder/aria-label > CSS 路径），支持 `${var}` 模板变量。
- `reticle flow validate <file>`：结构 + 每步可构造 + 列出变量（缺变量提前报）。
- `reticle flow run <file> [--var k=v]… [--approve] [--strict-observe]`：按 `targets` 依次降级定位，
  全不命中就停在该步报原因（exit 4，绝不猜替身）；危险动作走既有安全闸门（exit 5）；
  `--strict-observe` 下步骤触发网络失败/console 错误/页面异常即失败停机；`--json` 输出每步实际选中的 target。
- `--record` 强制直连执行（serve 侧不认识 flow 文件）。

#### Changed — 工程拆解与卫生

- 巨文件按模块边界拆分（行为不变，全部既有测试与金标通过）：
  - `action/mod.rs` → `action/probes.rs`（目标解析 / 探针调用 / 录制描述）；
  - `agent/cmd.rs` → `agent/cmd/{wait,script,tab}.rs`；
  - `mcp.rs` → `mcp/schema.rs`（工具表 / schema / 打印 / 校验）；
  - `cli.rs` → `cli/{doctor,flow,space,observe,webmcp,connect,cookies,profile}.rs`。
- **点击探针彻底收口**：`CLICK_PROBE_JS` 搬进注入脚本的 `window.__ab.probeClick`，
  单次 click 的探针载荷 4.3KB → **~230B**（帧内点击仍用内联兜底）。
- 仓库脱敏：`docs/MAINTENANCE.md` / `docs/build-chromium.md` 的内网 IP/账号改为
  `<build-host>` / `<build-user>` 占位 + `RETICLE_BUILD_HOST` / `RETICLE_BUILD_USER` 环境变量；
  `scripts/deploy-22.sh` / `accept-22.sh` 的 `HOST` 默认值也走这两个变量。
- 清理未跟踪的 `tmp/` 与 `scratch/**.pyc`。
- 修复 `reticle-weekly-maintenance` 技能写 `state.json` 的根因（改为 `json.loads` → 改对象 →
  `json.dumps`，不再手写 JSON 文本被 Windows 路径反斜杠破坏）。
- 新增 `scripts/release-upload.sh`（本地直传 / `--via-host` 经直连出口机 `gh release upload`，
  上传后核对每个资产的 size 与 sha256 digest）。
- 依赖：`cargo update` 升掉全部 patch/minor（tokio 1.55、thiserror 2.0.24、uuid 1.30、web-sys 0.3.108…），
  `cargo tree -d` 剩余的重复版本均为 tauri 生态传递依赖（base64 0.22/0.23 等），记入 `docs/ROADMAP.md` §5。

#### Added — 测试 / CI / Canary

- 单测：`remote.rs` 的 `parse_response`/`decode_chunked`（正常 / chunked / 大小写与多余头 / 缺头 / 坏状态行 / 截断）、
  `SessionPool` 空池语义与 stale 判定、api 的 op 名 ↔ serde tag ↔ `/cmd/<op>` 一致性、
  `mcp --validate` 进 `cargo test`。
- 所有 `tests/*.sh` 都有 `trap cleanup EXIT`（补 `stress.sh` / `gate.sh`）；gate 结束清掉测试残留 headless 内核。
- `scripts/conformance.sh` 固化官方 MCP conformance 0.2.0 复跑（`--spec-version 2026-07-28 --force`），
  `docs/MAINTENANCE.md` 写入手工等价命令。
- CI 增加 `cargo build --release` + `reticle mcp --validate` + 无头烟雾四套
  （`iw-golden` / `mcp-http` / `mcp-mrtr` / `cli`，用 runner 自带 Chrome/Edge）。
- 新增 `scripts/canary.sh`：15 个免登录公开站点跑 open→snapshot→scroll→observe，
  输出 `reports/canary-latest.md`（节点数、折叠减重率、console/网络错、耗时分位）。


## 0.5.0 — 2026-12-24

### Added — attach（接管已有浏览器）

- **`reticle connect <port|host:port|http://…|ws://…>`** — attach 到已在运行的 Chrome/Edge
  （Space 标记 `mode=attached`）；`connect --auto-connect` 读默认 profile 的 `DevToolsActivePort`
  （Chrome 144+ 的 `chrome://inspect/#remote-debugging` 通道）；全局 `--cdp <target>` / `--auto-connect`
  让任意命令先自动接管。attach 后所有命令照常可用，且不 `Page.bringToFront`（不抢用户前台标签）。
- **不会误杀用户的浏览器**：`space reap --once` 对 attached 输出 `skip_attached`（进程/状态原样保留）；
  `space close <attached>` 只断开接管，`--purge` 被拒绝；owned Space 不能被 `connect` 顶替。
- **`--pin-tab [<序号|targetId|URL|标题>]`** — 钉住标签页；被关掉报 `tab_gone`（退出码 1），
  被别的 Space 钉住（`spaces/.tab-locks/` 租约）或渲染进程卡死报 `tab_locked`（退出码 1）。
- **Chrome 144+ 授权确认框** — `--auto-connect` 等确认框默认 25s（`--consent-timeout` 可调）；
  超时 → `consent_timeout`（3）、拒绝 → `consent_denied`（3）；`--on-timeout fallback` 降级为
  reticle 托管的隔离内核（`degraded:true`）；支持缓存 `X-DevTools-Auth-Token`
  （`<RETICLE_HOME>/attach-tokens.json`，403 清掉重试一次）。Chrome 159 实测授权框只对当前连接有效、
  不发 token → `notice` 提示用 `reticle serve` 常驻复用连接（只弹一次）。
- `tests/attach.sh` — 93 项 attach 验收（connect 形态 / 全命令 / reap / close / tab_gone / tab_locked /
  超时 / 403 / fallback / --cdp / 参数校验）。

### Changed — isolated world（反检测收口）

- **注入引擎搬进命名 isolated world**：`injected.js` / `stealth.js` 通过
  `Page.addScriptToEvaluateOnNewDocument`（`worldName=reticle`）注册，快照/差分/ref 解析
  与动作探针（click/type/select/upload/drag/hover…）都在这个 world 里求值。
  页面主世界不再出现 `window.__ab` / `__abRefs` / `__abQuery`
  （`Object.keys(window).filter(k => k.startsWith('__ab'))` 返回 `[]`）；页面对主世界的投毒
  （伪造 `window.__ab`、重定义 `Map` 等）也影响不到引擎。`reticle evaluate` 仍在页面主世界
  （agent 面语义不变），子 frame 继续用 `ab-frame` world。`window.__abSeed` 随脚本源码注入
  isolated world，跨文档 ref 号段规则不变（每换文档 +1000）。
- **isolated world 上下文在导航后自动重建**：`CdpClient::evaluate_isolated` 遇到
  「context 没了」（Cannot find context / Execution context was destroyed …）清缓存、
  `Page.createIsolatedWorld` 重建后重试一次；attached Space 同样适用（不依赖重启内核）。
- `stealth.js` 在 isolated world 里运行后不再改页面主世界（`navigator.webdriver` 由启动参数
  `--disable-blink-features=AutomationControlled` + 真 profile 兜底）；指纹项由 evaluator 的
  A/B/C 三组对拍记录，见 `scratch/sprint-0.5.0/`。

### Added — Overlay 高亮

- **`reticle highlight <target> [--duration-ms N]`** — 用 CDP `Overlay.highlightNode` 高亮元素
  （`Overlay.enable` → 停留 → `hideHighlight` → `disable`），**不往页面 DOM 塞任何节点**
  （执行前后 `document.querySelectorAll('*').length` 不变）。ref 仍在 isolated world 解析，
  转 `backendNodeId` 交给 Overlay 域。返回
  `{"ok":true,"space","target","tag","name","w","h","duration_ms"}`；ref 失效按既有退出码 4。
- `tests/isolated-world.sh` — 13 项新行为门禁（主世界看不到引擎 / 投毒页免疫 / seed 跨文档 /
  动作照常 / highlight 零注入）；`tests/iw-golden.sh` — 8 张 fixture 对 v0.4.0 金标逐字节对拍 16 项。

### Added — MRTR 审批 + Skills over MCP（MCP `2026-07-28`）

- **MRTR（SEP-2322）**：`click` / `dblclick` 命中危险动作、且客户端在
  `params._meta.io.modelcontextprotocol/clientCapabilities` 里声明了 `elicitation` 时：
  第 1 轮返回 `resultType:"input_required"` + `inputRequests.approval`（`elicitation/create`
  表单）+ HMAC `requestState`（`<RETICLE_HOME>/approval.key`，TTL 120 秒）；客户端带
  `inputResponses.approval` + 原样 `requestState`、用新的 JSON-RPC id 重试 → 执行。
  `decline`/`cancel` → 不执行且回 blocked（`exit_code:5`）；篡改/过期/换 target 重放 → `-32602`。
  客户端没声明 `elicitation` → 不发 inputRequests，直接 blocked（老客户端语义不变）；
  `approve:true` 仍可一次性跳过审批。
- **Skills over MCP（SEP-2640）**：capabilities 声明 `resources` +
  `extensions["io.modelcontextprotocol/skills"]`；新增 `skills/list`（分页 + 可缓存）与
  `skills/get`（未知 URI → `-32602`）；manifest 为 `skill://reticle/SKILL.md`，`frontmatter` 与
  SKILL.md 逐字一致，`resources` 带 `sha256:` digest 与 size（改 SKILL.md 重新构建后跟着变）。
  `resources/list` / `resources/read` 同时支持 `skill://` 与 0.4.0 的 `reticle://skill/SKILL.md`。
- **conformance 夹具**：`RETICLE_MCP_TEST_FIXTURES=1` 时注册 8 个 `test_input_required_result_*`
  工具 + 1 个 `test_input_required_result_prompt`（默认工具表仍是 20 个）。
- `tests/mcp-mrtr.sh` — 40 项冒烟（MRTR 两轮 / 篡改 / 拒绝 / 兼容路径 / skills digest /
  夹具 / 工具表计数）。官方 conformance：98 passed / 15 failed（0.4.0 基线 77/25；
  14 个 `input-required-result-*` 全绿；skills enumeration 32/32、manifest 6/6）。

## 0.4.0 — 2026-12-23

### Added

- **MCP 2026-07-28** — version negotiation (`2026-07-28` / `2025-11-25` / `2024-11-05`),
  `server/discover`, `resultType`, per-tool `annotations` + `outputSchema`,
  `structuredContent` in tool results, and the agent skill exposed as
  `resources` (`reticle://skill/SKILL.md`).
- **MCP Streamable HTTP** — `reticle mcp --http --port <p> --token <t>` serves a single
  `POST /mcp` endpoint (no sessions/batch/GET stream, `GET`/`DELETE` → 405). Enforces
  `Authorization: Bearer`, `MCP-Protocol-Version` / `Mcp-Method` / `Mcp-Name` header–body
  agreement (`-32020`), unsupported versions (`-32022`), and 401/202 semantics.
- `tests/mcp-http.sh` — 11-check Streamable HTTP smoke test.
- **observe v2** — every observed request (not just failures) is written to
  `spaces/<space>.events.jsonl` (ring buffer, 1000 events). New commands:
  `reticle network [--failed|--count|--clear|--id N]`, `reticle console [--level]`,
  `reticle errors`, and `reticle har -o out.har` (HAR 1.2).
- `tests/observe.sh` — 7-check observe smoke test.
- **WebMCP read end** — `reticle webmcp list` / `webmcp invoke <name> --args <json>`
  (Chrome 159+ with `--chrome-arg=--enable-features=WebMCP`), cross-origin tools refused
  unless `--allow-cross-origin`, and `snapshot` announces registered tools.
- `--chrome-arg <ARG>` — repeatable extra kernel flags.
- `tests/webmcp.sh` — 5-check WebMCP smoke test.

## 0.3.0 — 2026-12-22

### Added

- **`--observe`** — action-time page observation folded into the reply under `observe`:
  `net.failed` (4xx/5xx responses and non-canceled `Network.loadingFailed`), `console`
  messages, and `page_errors` (uncaught exceptions). Opt-in; zero cost when off;
  forwarded through serve (`"observe": true`).
- `tests/stress.sh` grew 85 → 93 checks (adds observe tests).

### Performance

- **action settle: 150 ms fixed sleep → in-page two-frame probe** — `click` / `dblclick` /
  `drag` now wait for one `requestAnimationFrame` + a macrotask inside the page and return
  `location.href` / `readyState` in the same round-trip, instead of sleeping 150 ms.
  Measured: `reticle click` CLI median 217 ms → 63 ms. Navigation still falls through to
  `wait_ready`; a 120 ms timer covers throttled/background tabs.
- **snapshot skips frame enumeration when the page has no iframe rows** —
  `Target.getTargets` + `Page.getFrameTree` are only called when the snapshot actually
  contains an `iframe` node.

### Fixed

- `spaces` is now a real top-level command (it was a clap alias of `space`, printing the
  help and exiting 2) — matches `docs/protocol.md` and the skill.
- docs: `--approve true` (not bare `--approve`) in README / README.zh-CN / SKILL.md;
  removed the deprecated `--headless` from install.ps1 and SKILL.md examples.

## 0.2.0 — 2026-12-21

**Rename: agent-browser → reticle（准星）**

- CLI / binary `agent-browser` → `reticle`; GUI `agent-browser-gui` → `reticle-gui`
- crates `ab-core` / `ab-api` / `ab-cli` / `ab-gui` → `reticle-core` / `reticle-api` / `reticle-cli` / `reticle-gui`
- env vars: `AGENT_BROWSER_*` → `RETICLE_*`; `AB_TTL_SECS` → `RETICLE_TTL_SECS`; `AB_SERVE_TTL_SECS` → `RETICLE_SERVE_TTL_SECS`
- data dir `%LOCALAPPDATA%\agent-browser` -> `%LOCALAPPDATA%\reticle`
eticle`
- installer: `reticle-setup-0.2.0.exe` / `reticle-setup-0.2.0-lite.exe` / `reticle-win-x64.zip`, new AppId, new icon
- **new visual identity**: ink/paper/amber palette, reticle logo (corner brackets + ring + amber dot),
  `assets/` icons (SVG + multi-size ICO), `docs/DESIGN.md`, README hero, GUI welcome state
- uninstall of 0.1.x (`agent-browser`) is separate — both can coexist

### Changed

- **Default browser mode is now headless** — `reticle` no longer pops up a window unless
  asked: the kernel launches with `--headless=new` by default (for agent use). Pass the new
  `--headful` (alias `--headed`) global flag — CLI or `reticle-gui` — to show a window for
  manual takeover. `LaunchOptions::default().headless` is now `true` (`reticle-gui` keeps a
  headful default for its human-facing shell).
- `--headless` is kept as a backward-compatible no-op so existing scripts keep working.

### Fixed

- **allowlist landing guard** — restored in the unified command path (`reticle-core::agent::cmd`):
  after an action, and before every command, the current URL is checked against the
  allowlist; an out-of-scope landing (link click, `location=…`, timer redirect) is pulled
  back to `about:blank` and returns exit code 5.
- **`--space` name validation** — the global flag now enforces the same `[A-Za-z0-9_-]`
  rule as `space new` / `space close` (previously `--space "a b"` was accepted and
  silently sanitized to `a_b`).

### Added

- `tests/stress.sh` — 85-check stress & edge-case suite (CLI, serve, concurrency,
  allowlist guard, 3000-row page, 40-command loop, error paths).
- `THIRD_PARTY_NOTICES.md` + `licenses/Chromium-LICENSE.txt` (BSD-3-Clause notice for
  the bundled Chromium kernel).

## 0.1.0 — 2026-12-20

First public release.

### Added

- **Kernel layer** — Chrome/Edge kernel detection, per-Space kernel process with its own
  profile directory and debug port, crash restart, launch lock, watchdog.
- **Spaces** — parallel isolated Spaces (`--space`), Space lifecycle (`space new|list|close`),
  TTL reaper for idle kernels (`space reap`, default 600 s).
- **Snapshot** — injected script + ref table + compact text + diff, page/viewport scope,
  cross-origin iframe / OOPIF support, stealth injection (`stealth.js`).
- **Actions** — `click`, `hover`, `dblclick`, `drag`, `select`, `upload`, `type`, `press`,
  `scroll`, `dialog accept|dismiss`, `fetch`, `wait-for` (`--selector` / `--text` / `--fn` /
  `--url`), `screenshot`, `evaluate`, `tabs`, `cdp-raw`.
- **Locators** — `ref`, `@ref`, `ref=N`, CSS, `role=`, `href=`, `text=`, `xpath=`.
- **`script` batch** — run an array of ops in one call (CLI `script [--file]` + MCP `script`).
- **MCP server** — stdio JSON-RPC with 20 tools; `mcp --list`, `mcp --validate`.
- **GUI shell** (Tauri 2) — Space list, live view (CDP screencast), event log, input
  forwarding, dangerous-action approval dialog (`--approve gui`).
- **Safety gates** — domain allowlist with post-action landing check; dangerous-action
  approval (deny by default / `--approve` / `--approve gui`).
- **Persistent serve fast path** — `/cmd/<op>` with cached CDP sessions, `serve.json`
  discovery, automatic fallback to direct mode, `--direct` override.
- **Observability** — exit codes 0–5 with `kind`, `--json` single-line output, `--log-json`
  structured logs, `doctor` self-check, per-command timing events.
- **Cookie import/export** — read Chrome/Edge cookie DB (Windows DPAPI) and export/import
  across Spaces.
- **Code signing** — release binaries signed with a self-signed certificate
  (`installer/reticle-codesign.cer`, `installer/sign.ps1`; also accepts `-Pfx` for a CA cert).
- **Windows installers** (Inno Setup 6, `installer/`) — `reticle-setup-0.1.0.exe`
  (bundles the Chromium kernel; per-user install, PATH, `RETICLE_KERNEL`, clean uninstall)
  and `reticle-setup-0.1.0-lite.exe` (exe only); portable zip kept as an alternative.
- **One-command install** — `install.ps1` (PowerShell): downloads the exe, adds PATH, installs the
  agent skill and prints the MCP config.
- **Docs & examples** — `docs/protocol.md` (tool contract), `examples/`, English README,
  Chinese README (`README.zh-CN.md`), GitHub Actions CI.
