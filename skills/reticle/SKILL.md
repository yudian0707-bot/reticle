---
name: reticle
description: 用 reticle 驱动真实浏览器（Edge/Chrome）完成网页任务：打开页面、抓结构化快照、点击/输入/按键/滚动、等待元素、截图、执行 JS。适用于需要真实登录态、真实渲染或站点反爬较严的场景；MCP 优先，CLI 兜底。
---

# reticle

一个「给 agent 用的浏览器外壳」：浏览器跑在远端/本机的独立 Space 里，CLI 与 MCP
共用同一套底座；每个 Space 有自己的 profile、端口、进程。

## 0.11.0（Razor & Craft）核心能力速查

- **MCP 四档极致瘦身**：默认切到 `--tools slim`（12 工具，约 6.9k 字符，较 0.10 降低 **66% Token 税**）；`--tools minimal` 仅 3 工具（`run` / `snapshot` / `read`，约 2.0k 字符，省 **90%**）；`--tools core`（20）/ `--tools full`（26）；`--allow-attach` 追加 `connect`。`click` 支持 `action: click|dblclick|hover`，`type` 支持 `submit: true`。
- **Lite-First 极轻分发 & 按需引擎**：核心二进制约 8 MB，默认优先驱动系统 Chrome/Edge；需要自带独立 Chromium 或 20ms Obscura 时按需运行 `reticle engine install chromium` / `reticle engine install obscura`（自动安全解压与权限配置）。
- **高频 Agent 提效 4 件套**：
  - `snapshot --root @ref`：按 `@ref` / `ref=N` / CSS 只抓子树，复杂页再降 80% token；旧 ref 一律返回机器码 `"code": "stale_ref"`（CLI / MCP / HTTP 统一）。
  - `type` / `fill <target> <text> --submit`：输入后直接按 Enter 提交，省一轮调用。
  - `reticle extract table|meta [--root <ref|sel>] [--index N] [--format json|csv]`：表格自动展开 `colspan`/`rowspan` 并支持 CSV；`meta` 一步抽 title / canonical / OpenGraph / Twitter / JSON-LD。
  - `reticle diff <A> <B> [--mode snapshot|visual] [--threshold N] [--fail-on-diff] [--out diff.png]`：结构快照比对或纯 Rust PNG 像素视觉回归门禁。
- **内置版本锁定 Skill 与本地站点记忆**：
  - `reticle skills get [core|mcp|flow]` / `reticle skills install --harness <claude|codex|cursor|agents|all> [--global]`。
  - `reticle memory <show|save|list|clear> <domain>`：纯本地零云端沉淀站点选择器与避坑经验（`<RETICLE_HOME>/sites/<domain>.md`）。
- **CLI 分组收敛 & 机器帮助**：`observe <network|console|errors|har>`、`assert <text|url|selector>`、`connect --launch-profile <name>`、`connect --tab-group <name> [--tab-group-color blue]`、`flow run -`（支持 stdin 裸 op 数组）、全局 `--help-json`（老命令别名保持 100% 向后兼容）。
- **真跨平台**：Windows / macOS / Linux 统一构建与路径规范。

## 0.6–0.8 能力速查

- **MCP 工具分档**：默认 24 工具（`tab` / `observe_query` / `webmcp` / `highlight`）；`--tools core` = 经典 20；
  `--allow-attach` 额外注册 `connect`（接管已在跑的浏览器）。所有工具支持 `observe: true`（动作后附网络/console/页面异常计数）。
- **多标签页**：`reticle tab list|new [url]|switch <序号|targetId|url片段>|close [targetId]`；`open`/`click` 返回 `new_tabs`。
- **Snapshot**：无名 `clickable` 默认折叠（要逐字节老行为加 `--raw-clickable`）；`snapshot --root <ref|selector>` 只拍子树；
  可见 `aria-modal` / `<dialog open>` 会标 `[modal active]`；大页面无自定义元素时自动跳过 closed-shadow 整树扫描（`--no-closed-shadow` 强制跳过）。
- **持久化真浏览器**：`reticle profile launch <name> [--port 9222] [--url ...]` —— 独立 profile + 固定调试端口 + 自动 attach，
  登录一次后续复用，不再弹 Chrome 授权框。
- **Flow 2.0**：`reticle --record flow.json open …` / `click …` 录步骤（ref 翻译成 `targets` 降级链 + `${var}`；
  录制支持 `hover` / `dblclick` / `upload` / `tab`）。`flow validate` 校验；`flow inspect` 看步数与变量；
  `flow run <file> [--var k=v] [--from-step N] [--report out.html] [--strict-observe]` 回放
  （缺变量 2 / 全不命中 4 / 危险动作 5）。断言 op：`assert-text`（contains/exact/negate）、
  `assert-url`（contains/regex/negate）、`assert-selector`（exists/visible/count/negate）；
  `--report` 生成零依赖单文件 HTML 回执（KPI + 步骤表 + 失败步 base64 截图 + observe 摘要）。
- **中文 UTF-8 免疫**：`--target-file sel.txt` 从 UTF-8 文件读定位符，值参数支持 `@body.txt`
  （去 BOM、去末尾单换行；`@@text` 表示字面量 `@text`）。
- **CLI 精密终端**：`--json` / 非 TTY / `NO_COLOR` 严格 0 ANSI；TTY（或 `RETICLE_FORCE_COLOR=1`）下
  `doctor` / `space list` / `tabs` / `network` / `flow` 使用琥珀/翡翠/朱砂语义色与对齐表格。
- **GUI 3.0**：`reticle-gui` / `reticle gui` 顶栏「人工接管」/「交还 Agent」会在 `spaces/<space>.paused` 落标记，agent 的页面动作挂起等待交还；
  支持切 Space、滚轮/右键/快捷键、双主题（Dark · Optical Ink / Light · Studio Paper）、事件流、Aim 元素检视卡与双环准星。
  本地服务（0.9.0 起）每会话随机 token：`GET /` 内联下发，`/api/*` 与 `/ws` 需 `X-Reticle-Token`（或 cookie）；Host/Origin 严格白名单，跨站 403。

## 双引擎（0.10.0 Wave 1：Chromium + Obscura）

- 全局 `--engine chromium|obscura|auto`（或 env `RETICLE_ENGINE`）、`--obscura <obscura.exe 路径>`（或 env `RETICLE_OBSCURA`）；默认 chromium 完全兼容旧用法。
- Space 会记住落盘引擎（`space list` 的 ENGINE 列 / `--json` 的 `engine` 字段）：之后不带 `--engine` 的命令自动沿用；对已有 Space 显式换引擎会报错，先 `reticle space close <name>`。
- `--engine obscura` 记住：Obscura 每条 CDP 连接独占一个 isolate；CLI 会自动后台拉起 `reticle serve --port 0` 做长连接池，保证 `open → snapshot -i → click @ref → read → screenshot --annotate → pdf` 跨进程共享页面。用完 `reticle space close <name>` 关掉内核。
- `--engine auto`：新 Space 优先 Obscura；启动失败/不兼容自动回退 Chromium 重试一次，JSON 带 `engine:"chrome"` 与 `fallback_from:"obscura"`。
- `reticle engine list [--json]` / `reticle engine install obscura [--version v0.3.0] [--variant stealth] [--url <zip>]` / `reticle engine remove obscura [--yes]`；`reticle doctor` 有「引擎（Obscura）」体检行。
- Obscura 能力差异：无 SystemInfo（用 spawn pid）、`createIsolatedWorld` 与主世界共享 window（`window.__ab` 已非枚举挂载）、无 attach/screencast、`--allow-private-network` 才放行 127.0.0.1/局域网。

## 网络防护 / 设备模拟 / 链接抽取 / 批量（0.10.0 Wave 2）

- `--block-trackers`（或 `RETICLE_BLOCK_TRACKERS=1`）：open 时拦 200+ 广告/追踪/遥测/指纹域（`Network.setBlockedURLs`，零 DOM 注入）；下次不带 flag 的 open 自动清空。MCP `open` 可传 `block_trackers:true`。
- `--block-private-network`（或 `RETICLE_BLOCK_PRIVATE_NETWORK=1`）：SSRF 防护——拒内网/保留/云元数据 IPv4/IPv6/::ffff 映射、localhost/metadata/.internal、file:// 等本地协议；open 预检+落点复核，fetch 逐跳拦截；Obscura 启动自动去 `--allow-private-network`。被拦是 `Policy` 错误（退出码 5，`block-private-network:` 前缀）。MCP `fetch` 可传 `block_private_network:true`。
- `reticle emulate --device iphone|android|mobile|tablet|desktop` + `--viewport 390x844 --dpr 3 --color-scheme dark --reduced-motion reduce --ua ... --touch --reset`：跨 CLI 持久（自动经 serve 池）；`--record`/flow 可回放；MCP `--tools full` 含 `emulate`。
- `reticle links [--root <ref|sel>] [--same-origin] [--limit N]`：去重绝对 URL 链接表（`--json` → `{ok,url,count,total,links:[{href,text,rel,title,external}]}`）。
- `reticle batch <url...> | --file <urls.txt|->`：并发批量抽取（`--mode read|links|text|eval`、`--expr`、`--concurrency 1..16`、`--timeout-ms`、`--output out.ndjson`）；stdout 是严格按输入顺序的 NDJSON（`--json` 为数组），stderr 是汇总；每个 URL 一个临时 Space，跑完即回收。
- GUI：「抓一帧 / Snapshot / Read」按钮对应 `POST /api/capture`（静帧推 WS）与 `POST /api/probe {kind}`；`/api/state` 顶层和每个 Space 都带 `engine`；`scoop/reticle.json` 可 `scoop install reticle`。

## 接管用户已经在运行的浏览器（attach）

```bash
reticle --space mine connect 9222               # 接管（浏览器需带 --remote-debugging-port=9222 --user-data-dir=<独立目录>）
reticle --space mine connect --auto-connect     # Chrome 144+：读默认 profile 的 DevToolsActivePort（会弹「允许远程调试」确认框）
reticle --space mine connect 9222 --pin-tab     # 钉住标签页（被关 → tab_gone；被别的 Space 钉 → tab_locked）
reticle --space mine --cdp 9222 title           # 任意命令前自动接管
```

- 接管后所有命令照常；reticle 永不杀这个浏览器（`space reap` → `skip_attached`，`space close` 只断开）。
- Chrome 144+ 授权框默认等 25s（`--consent-timeout`）；超时 kind `consent_timeout`、拒绝 `consent_denied`；
  加 `--on-timeout fallback` 可降级为 reticle 自己托管的隔离内核。
- Chrome 159 实测授权框只对当前连接有效（不发 token）：下一条 CLI 命令还会再弹 → 起 `reticle serve` 常驻复用连接。

## 什么时候用它

- 需要真实浏览器渲染（SPA、登录态、风控严格的站点）；
- 需要跨步骤操作（打开 → 快照 → 点击 ref → 再快照）；
- 需要把页面压缩成 agent 能读的结构，而不是整页 HTML。

不需要浏览器的纯 HTTP 抓取，别用它。

## 两种入口（参数/返回一致）

### MCP（优先）

```bash
reticle mcp --chrome "<msedge.exe>" --space work \
  --allow-domain example.com --allow-domain 127.0.0.1
```

stdio JSON-RPC。四档工具：`slim`（默认 12 工具，−66% token 税）/ `minimal`（3 工具：`run`/`snapshot`/`read`，−90% token 税）/ `core`（20）/ `full`（26）；`--allow-attach` 注册 `connect`：

| 工具 | 参数 | 说明 |
|------|------|------|
| `open` | `url`, `space?` | 打开 URL（裸域名会补 https） |
| `snapshot` | `format?=text\|json`, `scope?=page\|viewport`, `diff?`, `interactive?`, `depth?`, `space?` | 结构化快照；元素带 `ref`；`interactive` 只留可交互+标题 |
| `click` | `target`, `diff?`, `delta?`, `approve?`, `space?` | 点 ref / CSS / `role=` / `href=` / `text=` / `xpath=`；`delta` 回增量快照 |
| `hover` | `target`, `diff?`, `space?` | 鼠标移到元素中心（不点击） |
| `dblclick` | `target`, `diff?`, `space?` | 双击元素 |
| `drag` | `from`, `to`, `diff?`, `space?` | 从 from 元素拖到 to 元素 |
| `select` | `target`, `value`, `diff?`, `space?` | 对 `<select>` 选中 option（按 value 或可见文本） |
| `upload` | `target`, `files[]`, `diff?`, `space?` | 给 `<input type=file>` 设文件 |
| `type` | `target`, `text`, `diff?`, `space?` | 输入文本 |
| `press` | `key`, `diff?`, `space?` | Enter/Tab/Escape/Arrow*/F1-F12/单字符 |
| `scroll` | `direction`, `diff?`, `space?` | up/down/top/bottom/像素数 |
| `dialog` | `action: accept\|dismiss`, `space?` | 处理 JS 对话框（alert/confirm/prompt） |
| `fetch` | `url`, `method?`, `body?`, `headers?[]`, `space?` | 页面上下文 `fetch()`（带 cookie） |
| `wait_for` | `selector?` / `text?` / `fn?` / `url?` 四选一, `timeout_ms?`, `space?` | 等选择器 / 文本 / JS 表达式 / URL 包含 |
| `screenshot` | `out?`, `annotate?`, `target?`, `space?` | PNG（`annotate` 画光学编号标注并回 `annotations`；`target` 元素裁剪） |
| `read` | `root?`, `max_chars?`, `space?` | 抽页面正文为干净 Markdown（isolated world，只读） |
| `evaluate` | `expression`, `space?` | 页面里执行 JS |
| `tabs` | `space?` | 标签页列表 |
| `spaces` | – | 全机 Space 列表（pid/端口/标签数/存活） |
| `cdp_raw` | `method`, `params?`, `session?=page\|browser`, `space?` | 原始 CDP |
| `script` | `ops[]`, `space?` | 批量执行 op 数组：一次调用跑多步（省往返） |
| `tab` | `action`(list/new/switch/close), `target?`, `url?`, `space?` | 多标签页操作 |
| `observe_query` | `kind`(network/console/errors), `limit?`, `space?` | 读观测缓冲 |
| `webmcp` | `action`(list/invoke), `tool?`, `args?`, `space?` | WebMCP 工具列表/调用 |
| `highlight` | `target`, `duration_ms?`, `space?` | 琥珀高亮目标元素 |

工具结果是一段 JSON 文本；失败时 `isError=true`，文本里有 `error/kind/exit_code`
（`5` = 安全闸门拒绝，`4` = 元素未找到，`3` = 内核不可用）。

### CLI（兜底/调试）

```bash
reticle --chrome "<msedge.exe>" --space work --json open https://example.com
reticle --space work snapshot --format text
reticle --space work click 1001
reticle --space work click "text=登录"                 # 也支持 text= / xpath= / role= / href=
reticle --space work hover "text=设置"
reticle --space work type input#q "hello"
reticle --space work wait-for --selector "#result" --timeout-ms 5000
reticle --space work wait-for --fn "document.querySelectorAll('#list li').length > 0"
reticle --space work wait-for --url "/dashboard"
reticle --space work select 1002 "cn"
reticle --space work upload 1003 ./logo.png
reticle --space work fetch /api/me --header "X-A: 1"
reticle --space work dialog accept
reticle --space work tabs
reticle --space work spaces
```

CLI 的 `--json` 与 MCP 同名工具返回同一形状（`open/evaluate/click/...`），可互换。

加全局 `--observe` 可让返回体多一个 `observe`：这次动作期间的网络失败 / console / 页面异常
（`{"net":{"count","failed":[{url,status}]},"console":[{level,text}],"page_errors":[…]}`）。
例：`reticle --space work --observe --json click "#submit"`。

### 多步批量 script（省往返）

把多条 op 塞进一个 JSON 数组，一次调用在同一 Space 上顺序跑完（失败即停）：

```bash
echo '[{"op":"open","url":"https://example.com"},
       {"op":"click","target":"text=登录"},
       {"op":"wait-for","selector":"h1","timeout_ms":5000},
       {"op":"title"}]' | reticle --space work --json script
reticle --space work script --file ops.json
```

## 标准工作流

1. `open` 目标页；
2. `snapshot`（默认 text）拿到 `ref`；
3. 用 `ref`（`1000`、`@1000`、`ref=1000` 都行）或 CSS/`role=`/`href=` 操作；
4. 动作后再 `snapshot`（或加 `diff=true`/`--diff` 只看变化）；
5. 页面跳转后**旧 ref 一定失效**：重新快照，别猜 ref。

```text
open https://news.ycombinator.com/
snapshot --format text        # 看到 link "Title" [ref=1000]
click 1000
```

### 拿一列数据

优先 `evaluate` 返回 JSON，再用 `snapshot` 交叉确认：

```js
Array.from(document.querySelectorAll('span.titleline > a')).slice(0,10).map(a => a.textContent.trim())
```

## 安全闸门（必须遵守）

- **allowlist**：`open` 只允许 `--allow-domain` / `--allowlist` 里的域名（子域自动包含）。
  被拒时退出码 `5`，错误信息会给出可用域名。没有配置 allowlist 时不限制。
- **危险动作**：付款/删除类按钮（`pay/purchase/buy/delete/remove/支付/付款/购买/下单/删除/移除`）
  和「会提交表单且名字含 `submit/send/confirm/save/提交/确认/保存/发送`」的控件，
  必须显式确认：CLI 加 `--approve true`（直接放行）或 `--approve gui`（等 GUI 里人工点），
  MCP 传 `"approve": true` 或 `"approve": "gui"`。没确认时不会点击，返回退出码 `5`。
  `gui` 模式下 GUI 不在线会**立即拒绝**，超时（60 s）也按拒绝处理。
- 不要为了绕过闸门去改 allowlist 或无条件 `approve`；先向用户确认意图。

## GUI 壳（可选）

`reticle-gui --space=<name> --chrome="<chrome.exe>" [--port=18105]`

左 Space 列表、中实时画面（`Page.startScreencast`，JPEG）、右事件日志；底部输入条可以把文字
直接送进页面（`Input.insertText`），画面上的点击/按键也会转发。危险动作走 `--approve gui`
时会弹审批框，人点「批准」才真正执行。关掉 GUI 不会杀 Space，重开继续用同一个内核。

## 常见坑

- `input[type=submit]` 在有些站点是 `<input>` 不是 `<button>`；用快照里的 `ref` 最稳。
- Edge 的 `--remote-debugging-port` 可能被单实例转发换端口；`space list` 显示的是真实端口。
- 页面在 `readyState=complete` 后仍可能继续变；`open` 会等 DOM 静默，`snapshot` 有短等待，
  仍不稳就再拍一次。
- 真实站点的登录态：app-bound 加密的 cookie 不能离线解密；在自有 Space 登录一次后
  用 `cookies export/import` 复用（见 CLI 帮助）。
