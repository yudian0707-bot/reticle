<div align="center">
  <img src="assets/reticle.svg" alt="reticle" width="88" height="88">
  <h1>reticle · 准星</h1>
  <p><strong>让 agent 看得准、点得准的浏览器。</strong></p>
  <p><sub>给 AI agent 的浏览器外壳 · CLI · MCP · GUI · MIT</sub></p>
</div>

---

`reticle` 不自己实现渲染，直接驱动 Chrome / Edge 内核：把页面压成 agent 能读的结构
（snapshot + ref），动作走 CDP；同一套底座同时提供 **CLI**、**MCP server** 和
**GUI 壳**（实时画面 / 人工接管 / 危险动作审批）。

```text
L0 kernel   受控内核：进程、端口、独立 user-data-dir、崩溃重启
L1 space    多 Space：各自 profile / 端口 / pid，互不干扰
L2 snapshot 注入脚本 + ref 表 + 紧凑文本 + 差分
L3 action   click / hover / dblclick / drag / select / upload / type / press / scroll /
            dialog / fetch / wait_for / screenshot
L4 api      CLI · MCP（20 个工具）· 安全闸门（allowlist / 审批）
L5 gui      tauri 2 窗口：画面、输入转发、审批弹窗
```

English: [README.md](README.md) · 设计规范：[docs/DESIGN.md](docs/DESIGN.md)

## 快速开始

```bash
cargo build --release

# 打开页面并打印结构化快照
reticle --chrome "C:\Program Files\Google\Chrome\Application\chrome.exe" \
  --space work open https://example.com
reticle --space work snapshot --format text

# 点 ref（ref 由 snapshot 产出；页面跳转后旧 ref 一律失效，重新快照）
reticle --space work click 1000

# 定位符除了 ref / CSS，还支持 text=（可见文字）与 xpath=
reticle --space work click "text=登录"
reticle --space work click "xpath=//button[@type='submit']"

# 悬停 / 双击 / 拖拽 / 下拉选择 / 上传文件 / 处理对话框 / 用页面身份发请求
reticle --space work hover "text=设置"
reticle --space work dblclick 1000
reticle --space work drag "#slider" "#target"
reticle --space work select 1002 "cn"                 # 按 value 或可见文本
reticle --space work upload 1003 ./logo.png           # <input type=file>
reticle --space work dialog accept                    # 或 dismiss
reticle --space work fetch /api/me --header "X-A: 1"  # --method/--body 可选

# 等待四选一：选择器 / 文本 / JS 表达式 / URL 包含
reticle --space work wait-for --fn "!!document.querySelector('#list li')"
reticle --space work wait-for --url "/dashboard"

# 多步批量：一次调用把整段跑完（同一个 Space、同一条 CDP 连接）
echo '[{"op":"open","url":"https://example.com"},
       {"op":"click","target":"text=登录"},
       {"op":"wait-for","selector":"h1","timeout_ms":5000},
       {"op":"title"}]' | reticle --space work --json script
reticle --space work script --file ops.json           # 也可以从文件读
```

`--space` 是全局参数：每个 Space = 一个内核进程 + 一个 profile 目录 + 一个调试端口，
CLI 退出后浏览器继续存活，下一条命令复用同一个 tab。**内核默认 headless 无头运行**（不弹窗口，给 agent 用）；
需要看窗口、人工接管时显式传 `--headful`（别名 `--headed`），例如
`reticle --space work --headful open https://example.com`。旧的 `--headless` 仍可传，但已是 no-op（兼容旧脚本）。

### TTL 回收（空闲内核自动关闭）

常驻跑一个回收器，空闲超过 TTL 的 Space 内核被关闭（taskkill 整棵树），
profile 保留、下次 `open` 自动重启内核；不设的话多 Space 的常驻内存会一直涨（3 Space ≈ 2.4 GB）：

```bash
reticle space reap                  # 常驻（默认 TTL 600s，RETICLE_TTL_SECS 覆盖）
reticle space reap --once           # 扫一轮就退出（排查/验收用）
reticle space list                  # idle 字段 = 距上次使用多久
```

reaper 只回收**空闲**的 Space：正在被命令使用的 Space 持有锁，回收器抢不到就跳过。

### 接管已有浏览器（attach，0.5.0）

```bash
# 浏览器带 --remote-debugging-port=9222 --user-data-dir=<独立目录> 启动后：
reticle --space mine connect 9222                  # 接管（Space 标 mode=attached）
reticle --space mine connect 9222 --pin-tab        # 钉住默认标签页（被关 → tab_gone；被别的 Space 钉 → tab_locked）
reticle --space mine --cdp 9222 title              # 也可以让任意命令先自动接管
reticle --space mine connect --auto-connect       # Chrome 144+：读默认 profile 的 DevToolsActivePort
reticle --space mine connect --auto-connect --consent-timeout 25 --on-timeout fallback
```

- attached Space 只记 pid，**永不 taskkill / 关浏览器**：`space reap --once` 输出 `skip_attached`，
  `space close` 只断开接管（`--purge` 被拒）。
- Chrome 144+ 的「允许远程调试」确认框：默认等 25s，超时 `consent_timeout`（3）/ 拒绝 `consent_denied`（3）；
  `--on-timeout fallback` 超时后降级为 reticle 托管的隔离内核。Chrome 159 实测每条新连接弹一次、
  不发 token → 想只弹一次用 `reticle serve` 常驻（复用同一条 CDP 连接），或改用独立 profile。
- 契约与字段：`docs/protocol.md` §5.5；验收：`bash tests/attach.sh`。

### MCP

```bash
reticle mcp --chrome "<chrome.exe>" --space work \
  --allow-domain example.com
```

stdio JSON-RPC，20 个工具：`open snapshot click type press scroll wait_for screenshot
evaluate tabs spaces cdp_raw hover dblclick drag select upload dialog fetch script`。
工具返回一段 JSON 文本；失败时 `isError=true`，文本里带 `error / kind / exit_code`。
`reticle mcp --list` 可列出自查、`--validate` 用 jsonschema 校验全部 schema。
详见 [`docs/protocol.md`](docs/protocol.md)。

### CLI 子命令一览

| 子命令 | 说明 |
|--------|------|
| `serve [--port] [--token]` | 常驻 HTTP 服务（`/cmd/<op>` 快速通道） |
| `doctor` | 环境自检（内核 / 数据目录 / GUI / reaper / Space） |
| `open <url>` `title` `url` | 导航与页面信息 |
| `snapshot [--format] [--scope] [--diff]` | 结构化快照（含 ref 表） |
| `click` `hover` `dblclick` `type` `press` `scroll` | 指针 / 键盘动作 |
| `drag <from> <to>` `select <target> <value>` `upload <target> <file>...` | 拖拽 / 下拉 / 上传 |
| `dialog accept\|dismiss` | 处理 alert / confirm / prompt |
| `fetch <url> [--method] [--body] [--header]` | 页面上下文里 `fetch()`（带 cookie） |
| `wait-for [--selector\|--text\|--fn\|--url] [--timeout-ms]` | 等待条件成立 |
| `screenshot [-o path]` `evaluate <expr>` `tabs` `cdp-raw <method>` | 截图 / 求值 / 标签页 / 裸 CDP |
| `script [--file ops.json]` | 批量执行 op 数组（stdin 亦可） |
| `connect <port\|url\|ws> [--pin-tab]` / `--auto-connect` | 接管已有浏览器（`mode=attached`；全局 `--cdp <target>` 可让任意命令先自动接管） |
| `space new\|list\|close\|reap` `spaces` `cookies probe\|import\|export\|list` | Space 与登录态 |
| `mcp [--list] [--validate]` | MCP server（stdio） |

### 观测：这次动作之后页面发生了什么（`--observe`）

加上全局参数 `--observe`，返回体里会多一个 `observe` 对象：这次命令期间的网络失败、
`console.*` 输出、未捕获的页面异常。

```bash
reticle --space work --observe --json click "#submit"
# {…, "observe": {"net": {"count": 3, "failed": [{"url": "…/api/me", "status": 401}]},
#                 "console": [{"level": "error", "text": "…"}],
#                 "page_errors": ["Error: boom\n    at …"]}}
```

默认关闭（没有这个字段，零开销）。详见 [`docs/protocol.md`](docs/protocol.md)。

### GUI

```bash
reticle-gui --space=work --chrome="<chrome.exe>" --port=18100
```

左 Space 列表、中实时画面（CDP screencast）、右事件日志；底部输入条与画面键鼠都会转发进页面。
危险动作加 `--approve gui`（MCP：`"approve": "gui"`）时会弹审批框：人工点「批准」才执行，
拒绝或 60 s 超时返回退出码 5。关掉窗口不会杀 Space。

## 安全闸门

- **域名 allowlist**：`--allow-domain`（可重复）或 `--allowlist <file>`。不配置 = 不限制。
  子域自动包含；`open` 前检查，动作后还会校验落点（点链接/JS 跳转越界会被拉回 `about:blank`）。
- **危险动作**：名字含 `pay/purchase/buy/delete/remove/支付/付款/购买/下单/删除/移除`，
  或「会提交表单且名字含 submit/confirm/save/提交/确认/保存/发送」的控件。
  不传 `--approve` 直接拒绝（退出码 5）；`--approve true` 放行；`--approve gui` 交给 GUI 审批。

## 退出码

| 码 | 含义 |
|----|------|
| 0 | 成功 |
| 1 | 通用错误（IO / CDP / JSON） |
| 2 | 参数错误 |
| 3 | 内核不可用 |
| 4 | 元素未找到 / wait_for 超时 |
| 5 | 安全闸门拒绝（allowlist / 危险动作未被批准） |

## 常驻 serve 快速通道

`reticle serve` 除了原来的 HTTP 端点，还是一条 CLI 快速通道：
每个 Space 在 serve 进程里持有一条 CDP 长连接，CLI 探测到 serve 后就把命令
转发过去（`/cmd/<name>`），省掉「开进程 → 连 CDP → 等稳定」的固定开销。

- 探测：读 `<数据根>\serve.json`（端口 / token / pid），pid 死了或数据根不符就当作没有 serve；
- 回退：没有 serve、连不上、响应坏 → 自动走直连；`--direct`（或 `RETICLE_DIRECT=1`）强制直连；
- 一致性：两条路共用 `reticle_core::agent::cmd` 的同一份实现，stdout 逐字节相同；
- 生命周期：`space close` 会让 serve 放掉该 Space 的连接；空闲 `RETICLE_SERVE_TTL_SECS`（默认 300 s）到点也会释放；
- 打点：每条命令一行 `evt="cmd" cmd=... route=server_hit|direct elapsed_ms=...`。

## 数据目录

`%LOCALAPPDATA%\reticle\`

```
spaces\<name>.json      Space 状态（pid / 端口 / ws_url / kernel 版本 …）
spaces\<name>.lock      Space 互斥锁（含持有者 pid，可抢占过期锁）
spaces\.launch.lock     机器级拉起锁（并发冷启动串行化）
reaper.heartbeat        TTL 回收器心跳（5 s 内更新 = 在线，doctor 检查）
serve.json             常驻 serve 发现文件（端口 / token / pid；CLI 快速通道用）
profiles\<name>\        内核 user-data-dir（登录态在这里）
control\                GUI 审批通道（req-*.json / ans-*.json / gui.heartbeat）
logs\reticle.log  结构化日志（--log-json 时为 JSON Lines）
tmp\                    Cookie 库临时副本
```

## 仓库结构（简）

```
crates/reticle-core    内核层：kernel / cdp / space / snapshot / action / agent / cookie / control / stability / reaper
crates/reticle-api     axum HTTP 服务（/health）
crates/reticle-cli     CLI `reticle` + MCP server + 验收用 testserver
crates/reticle-gui     tauri 2 GUI 壳（画面 / 输入 / 审批）
scripts/          accept-22.sh（s1…s6 验收）、deploy-22.sh、各期 ps1/cmd、mcp_client.py
docs/protocol.md  工具契约（CLI + MCP + 退出码 + 审批语义）
reports/          S1…S6 验收报告与 S0-S6 收官总结
skills/           Skill 源文件
scratch/          临时诊断（.gitignore，不入库）
```

**诊断脚本约定**：临时诊断放 `scratch/`（不入库）；需要长期保留、且被验收脚本引用的放
`scripts/` 并在本节注明用途（例如 `scripts/probe-ref-identity.js`、`scripts/probe-stability.js`
被 `accept-s2.ps1` 读取，`tests/fixtures/busy.html` 是 S2 附加判据的夹具）。

## 排查

| 现象 | 处理 |
|------|------|
| `内核不可用`（退出码 3） | `reticle doctor` 看内核探测；确认 `--chrome` 路径 |
| `space new` 卡住 / 端口被占 | 看 `spaces\<name>.json` 与 `doctor`；`space close <name>` 后重试 |
| 旧 ref 报 `ref-unknown` / `stale` | 页面换过文档：重新 `snapshot`（ref 号跨文档不复用） |
| 点击没反应 | 元素可能是 `<input>` 而非 `<button>`；用 snapshot 给出的 ref 更稳 |
| 危险动作被拒（5） | 确认意图后加 `--approve true`，或起 GUI 用 `--approve gui` |
| Cookie 导入 0 条 | Edge/Chrome 127+ 是 app-bound 加密，离线解不开；用 Plan B（在 Space 里登录一次，再 export/import） |
| `dialog accept` 报「没有打开的 JS 对话框」 | 框得由页面自己弹；而且浏览器只把弹框交给「之前就 enable 过 Page」的会话 —— 常驻 `serve` 的缓存会话能接住，直连模式每条命令都是新会话接不住（内核在会话断开时也会自动撤销弹框） |
| `dialog accept` 报「渲染进程正被 JS 阻塞」 | 弹框正开着：起 `reticle serve` 常驻（它的缓存会话一直连着）再执行就能处理 |
| GUI 打不开 | 确认 WebView2 Runtime 已安装；GUI 必须在交互会话里运行（ssh 的 Session 0 起不了窗口） |
| 日志里找不到原因 | 加 `--log-json` 后看 `logs\reticle.log`（每行一个 JSON） |

## 验收

每个里程碑都有脚本化验收（在目标机上跑真实浏览器）：

```bash
bash scripts/accept-22.sh s1   # 内核/Space/动作
bash scripts/accept-22.sh s2   # snapshot 引擎
bash scripts/accept-22.sh s3   # 多 Space + 登录态
bash scripts/accept-22.sh s4   # MCP + Skill + 安全闸门
bash scripts/accept-22.sh s5   # GUI 壳
bash scripts/accept-22.sh s6   # 性能/稳定性/可观测性最终验收
```

报告在 `reports/S1.md` … `reports/S6.md`，所有数字都来自实机运行。
