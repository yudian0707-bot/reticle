# 工具契约（CLI · MCP · 安全闸门）

本文件是 agent 侧的唯一契约来源：参数、返回形状、退出码、审批语义。
CLI 与 MCP 共用 `reticle-core` 的同一套 Space/snapshot/action 实现；返回形状按本节为准。

## 1. 通用

- 全局参数（CLI）：`--space NAME`、`--json`、`--chrome PATH`、`--headful`（默认 headless；旧 `--headless` 兼容 no-op）、`-v`、
  `--allow-domain HOST`（可重复）、`--allowlist PATH`、`--approve [true|gui]`、`--log-json`、`--observe`、
  `--cdp <target>` / `--auto-connect`（0.5.0 attach：任意浏览器命令前自动接管，见 §5.5）。
- MCP：每个工具都接受可选 `space`，覆盖 server 启动时的默认 Space。
- 所有 `--json` 输出都是**单行 JSON**；人类可读输出不保证稳定，别用脚本解析。
- 失败：CLI 退出码见下表；MCP 返回 `result.isError=true`，内容是一段 JSON 文本：
  `{"ok":false,"error":"…","kind":"…","exit_code":N}`。

| 退出码 | kind | 含义 |
|--------|------|------|
| 0 | – | 成功 |
| 1 | `error` / `cdp` / `io` / `json` | 通用错误 |
| 1 | `tab_gone` / `tab_locked` | attached + `--pin-tab`：钉住的标签页没了 / 被占用或卡死（见 §5.5） |
| 2 | `bad_arg` | 参数错误 |
| 3 | `kernel_unavailable` | 内核探测/启动/连接失败 |
| 3 | `consent_timeout` / `consent_denied` | Chrome 144+ 远程调试授权框超时 / 被拒绝（见 §5.5） |
| 4 | `element_not_found` | ref/选择器找不到，或 wait_for 超时 |
| 5 | `blocked` | 安全闸门拒绝（allowlist / 危险动作未批准） |

## 2. 工具（20 个）

`open snapshot click type press scroll wait_for screenshot evaluate tabs spaces cdp_raw`
＋ S9 补齐的 `hover dblclick drag select upload dialog fetch script`。

### 定位符（`target` 参数，所有动作通用）

| 写法 | 含义 |
|------|------|
| `21` / `@21` / `ref=21` | snapshot 给出的 ref 序号（跨文档失效，重新 snapshot） |
| `#login` / `button.primary` | CSS 选择器 |
| `role=button[name="Sign in"]`、`role=button[name*="Sign"]` | 无障碍角色（精确名 / 名字片段） |
| `href=https://…` | 链接的 href（属性值或绝对地址相等） |
| `text=登录`、`text="Sign in"` | **按可见文字**（会规范化空白；带引号也收；允许只写一部分） |
| `xpath=//button[1]` | **XPath 表达式**（命中文本节点时取它的宿主元素） |

`text=` 的候选里取「文字最短的那个」（= 最内层匹配元素）；先在可交互元素里找
（`a/button/input/…/[role]/[onclick]/[contenteditable]`），找不到才放宽到任意元素。
`xpath=` 写错会报 `bad-selector`（退出码 2）。

### `open`
- CLI：`open <url>`；MCP：`{"url": "…", "space?": "…"}`
- 返回：`{"ok":true,"space","url","title","kernel":{"pid","port","version","reused"},"settle","notices"}`
- 先做 allowlist 检查（未配置则放行）。

### `snapshot`
- CLI：`snapshot [--format text|json] [--scope page|viewport] [--diff] [--raw-clickable] [--root <ref|selector>] [--no-closed-shadow]`
- MCP：`{"format?":"text|json","scope?":"page|viewport","diff?":bool,"raw_clickable?":bool,"root?":str,"no_closed_shadow?":bool,"space?"}`
- `--format json` 返回快照对象本身（`nodes/stats/doc_id/epoch/diff/url/modal`），与 CLI 完全同形。
- **折叠（0.6.0 默认）**：祖先 1–2 层内已有 `button/link/menuitem/tab` ref、自身无名且无
  `aria-label`/`value`/`href` 的 `clickable` 不产出；`--raw-clickable` 还原（金标回归用）。
- **局部快照**：`--root` 只采集该 ref / CSS 选择器对应的子树（突破 400 节点上限）；
  子树里的 ref 与整页快照同一套编号，可直接 `click` / `type`。
- **模态框**：可见 `aria-modal="true"` / `<dialog open>` 时文本头部多一行 `[modal active]`；
  节点预算被截断时补走弹窗子树（`stats.modalAppended=true`）。裸 `role="dialog"` 不算模态。
- **closed shadow**：`stats.hasCustomElements` / `stats.noClosedShadow` 决定是否做整树
  `DOM.getDocument(pierce)`（>200 节点且无自定义元素时跳过）；`--no-closed-shadow` 强制跳过；
  `stats.closedShadowScan` 记录实际有没有扫。
- ref 只在同一文档内有效；页面跳转/整页换血后旧 ref 返回 `ref-unknown`/`stale`（退出码 4）。

### `click`
- CLI：`click <ref|@ref|ref=N|selector|role=…|href=…|text=…|xpath=…>`；MCP：`{"target","diff?","approve?","space?"}`
- 返回：`{"ok":true,"space","target","mode":"mouse|dom","tag","name","danger","danger_reason"}`
- 危险判定（点击前）：
  - 名字含 `pay|purchase|checkout|buy|delete|remove|支付|付款|购买|下单|删除|移除` → 无条件危险；
  - 会提交表单的控件且名字含 `submit|send|confirm|save|提交|确认|保存|发送` → 危险。
- 审批：
  - 不传/`false` → 拒绝（5）；
  - `true` → 放行；
  - `gui` → 写 `control/req-<id>.json` 等 GUI 弹窗；人工批准放行，拒绝/超时(60s) → 5；
    GUI 不在线 → 立即 5。

### `type` / `press` / `scroll`
- `type` `{"target","text","diff?","space?"}` → `{"ok":true,"space","target","value"}`
- `press` `{"key","diff?","space?"}` → `{"ok":true,"space","key"}`
- `scroll` `{"direction":"up|down|top|bottom|N","diff?","space?"}` → `{"ok":true,"space","before","after","max","via_wheel"}`

### `wait_for`
- CLI：`wait-for [--selector S | --text T | --fn EXPR | --url SUBSTR] [--timeout-ms N]`
- MCP：`{"selector?","text?","fn?","url?","timeout_ms?","space?"}`（四种目标**四选一**，给两个或 0 个 → 2）
- 每 100 ms 轮询；成功 `{"ok":true,"space","selector|text|fn|url","waited_ms"}`；超时退出码 4。
- `--fn`：轮询这个 JS 表达式，为真即返回（表达式自己抛错当「还没到」，继续轮询）。
- `--url`：等 `location.href` 包含该串。
- 空串（`--selector ""`）按参数错拒（2），不会变成「页面坏了」。

### `screenshot`
- CLI：`screenshot [-o path]`；MCP：`{"out?","space?"}`
- MCP 返回文本 `{"ok":true,"space","path","bytes"}` + 一条 `type=image, mimeType=image/png` 内容。

### `evaluate`
- `{"expression":"…"}` → `{"ok":true,"space","value":<JSON>}`；表达式异常 → 1。

### `tabs`
- `{}` → `{"ok":true,"space","count","tabs":[{"id","url","title","current"}]}`

### `tab`（0.6.0）
- CLI：`tab list|new [url]|switch <序号|targetId|url片段>|close [targetId]`
- MCP/op：`{"op":"tab","action":"list|new|switch|close","target?":str,"url?":str,"space?"}`
- `switch`：按 1-based 序号 / targetId（可前缀）/ url 或标题片段匹配，重新 attach（同一条 WS）并落盘
  `state.target_id`；后续 CLI 进程继续操作这个标签页。`new` 会创建并切过去。
- `open` / `click` 触发新弹出标签页时返回 `new_tabs: [{id,url,title}]`（不自动切换）。
- 返回统一为 `{"ok":true,"space","action","target","current","count","tabs":[…]}`。

### `flow`（0.7.0，轻录放）

- 录制：任意命令加全局 `--record <file.json>`（`open/click/type/press/scroll/select/wait-for` 会追加一步；
  其它命令忽略）。目标的稳定链（`targets`）录制时由注入脚本的 `window.__ab.describeTarget` 生成：
  `data-testid` > `#id` > `role+name` > `text=` > placeholder/aria-label > CSS 路径。
- 校验：`reticle flow validate <file.json>` → `{ok, file, steps, vars}`（结构 + 每步可构造 + 变量清单）。
- 回放：`reticle flow run <file.json> [--var k=v]… [--approve [true|gui]] [--strict-observe]`
  - 启动前检查 `${var}`：缺变量直接 **exit 2**；
  - 每步按 `targets` 依次尝试，全不命中停在该步 **exit 4**（报步号与原因，不猜替身）；
  - 危险动作走既有闸门/allowlist（拒绝 **exit 5**）；
  - `--strict-observe`：步骤触发未预期 5xx / console 错误 / 页面异常即失败停机（exit 1）；
  - `--json` 返回 `actions: [{step, op, target}]`（实际选中的 target，可做结构对比）。
- `--record` 会强制直连执行（serve 侧没有 flow 概念）。

### `spaces`
- CLI：`spaces`（等价 `space list`）→ `{"ok":true,"count","spaces":[{"name","mode","attached","pinned","pid","port","alive","tabs","uptime_ms","uptime","idle_ms","idle","kernel","version","profile"}]}`
  （`uptime` / `idle` 是人类可读版，与 CLI `space list` 同口径；MCP 的 `spaces` 工具与本行同构）
  （`mode` = `owned` | `attached`；attached 的语义见 §5.5）

### `profile launch`（0.6.0）
- CLI：`profile launch <name> [--port 9222] [--url <url>]`
- 在 `<RETICLE_HOME>/user-profiles/<name>` 建**独立持久化**的真浏览器目录，以可见窗口 + 固定调试端口启动，
  并把当前 Space 标成 `mode=attached`（`space reap` 的 skip_attached 不会杀它）。
- 已有同端口的浏览器时直接复用（profile 里的登录态还在）；第一次手工登录一次，之后一条命令即可复用。
- 启动走 WMI（`Win32_Process.Create`）：不继承调用方句柄（否则 `A=$(reticle …)` 会被 Chrome 的
  crashpad 子进程卡住管道），并直接拿到浏览器 pid。
- 返回：`{"ok":true,"space","profile","dir","pid","port","exe","kernel","url","mode":"attached","attach":{…}}`。

### `cdp_raw`
- `{"method":"Page.getLayoutMetrics","params?":{},"session?":"page|browser","space?"}`
- 返回：`{"ok":true,"space","method","page":bool,"result":<CDP result>}`

### `hover`
- CLI：`hover <target>`；MCP：`{"target","diff?","space?"}`
- 只派发 `Input.dispatchMouseEvent mouseMoved`（移到元素中心），**不按下、不点击**。
- 用与 `click` 同一份可点性探针：元素不可见 / 在视口外 / 被遮挡照样报错（4），
  不会「移到一个其实不在那儿的位置」。`disabled` 不拦。
- 返回：`{"ok":true,"space","target","x","y","tag","name"}`

### `highlight`
- CLI：`highlight <target> [--duration-ms 800]`；serve/script：`{"op":"highlight","target","duration_ms?"}`
- 用 CDP `Overlay.highlightNode` 在**浏览器叠加层**高亮元素（`Overlay.enable` → 停留
  `duration_ms` → `hideHighlight` → `disable`），**不往页面 DOM 里塞任何节点**
  （执行前后 `document.querySelectorAll('*').length` 一致）。
- ref 在引擎 isolated world 里解析（`window.__ab.resolve`），转 `backendNodeId` 交给 Overlay 域；
  ref 失效/元素没了照常报错（退出码 4）。高亮随 CDP 会话断开消失，所以命令会等到时间到再收尾。
- 返回：`{"ok":true,"space","target","tag","name","w","h","duration_ms"}`

### `dblclick`
- CLI：`dblclick <target>`；MCP：`{"target","diff?","approve?","space?"}`
- 事件序列：move → press(1)/release(1) → press(2)/release(2)（第二次 `clickCount=2`
  浏览器才认成 `dblclick`）。危险动作闸门与 `click` 相同（双击「付款」也是付款）。
- 返回：`{"ok":true,"space","target","mode","tag","name","danger","danger_reason"}`

### `drag`
- CLI：`drag <from> <to>`；MCP：`{"from","to","diff?","space?"}`
- 事件序列：move(起点) → press → 6 次「按住移动」（线性插值，`buttons=1`）→ release(终点)。
- 两个目标的坐标在**同一次注入**里算（各自 `scrollIntoView` 会把对方的坐标算错）。
- 返回：`{"ok":true,"space","from","to","from_point":{"x","y"},"to_point":{"x","y"},
  "from_tag","from_name","to_tag","to_name","steps"}`
- 哪个目标没解析到，错误里写明 `drag(from)` / `drag(to)`。

### `select`
- CLI：`select <target> <value>`；MCP：`{"target","value","diff?","space?"}`（`value` 收字符串或数字）
- 匹配优先级：`option.value` 精确 → `label`/文本精确 → 文本片段（**唯一**命中才算）。
- 选中后派发 `input` + `change`（走 `HTMLSelectElement.prototype` 的原生 setter，
  React 等受控组件才认）。
- 返回：`{"ok":true,"space","target","value","label","index"}`
- 目标不是 `<select>` → 2；option 找不到 → 4；文本片段命中多个 → 2（提示写全或直接用 value）。

### `upload`
- CLI：`upload <target> <file>...`；MCP：`{"target","files":[…],"diff?","space?"}`
- 走 CDP `DOM.setFileInputFiles`（先取元素 objectId，再设文件）。CLI 侧把路径转成
  **绝对路径**（相对路径在 serve 侧会按 serve 的 cwd 解析）。
- 设完回读 `input.files`：仍是 0 个就报错（不谎报上传成功）。
- 返回：`{"ok":true,"space","target","count","names","multiple"}`
- 文件不存在 → 2；目标不是 `<input type=file>` → 2；非 `multiple` 却给多个文件 → 2。

### `dialog`
- CLI：`dialog accept|dismiss`；MCP：`{"action":"accept|dismiss","space?"}`
- 发 `Page.handleJavaScriptDialog {accept}`；参数不是 accept/dismiss → 2。
- 返回：`{"ok":true,"space","action","accepted":bool}`

**实机摸出来的两条硬约束（别照直觉改实现）：**

1. 浏览器只把弹框交给**在弹框出现之前就 `Page.enable` 过**的那条 CDP 会话。弹框开着时
   渲染进程被 JS 阻塞，此时再 `Page.enable` / `Runtime.enable` / `Runtime.evaluate` 都会
   一直等不到回应（实测：`Page.enable` 卡到超时，`Session::open` 卡满 20 s）。
2. 因此：
   - **常驻 `serve` 的缓存会话能接住**（它一直连着、早就 enable 过 Page）：`dialog` 命中
     serve 时就在那条会话上发 handle，端到端实测 `confirm()` 返回 `true`、页面拿到结果。
   - **直连（`--direct` / 没有 serve）接不住**别人弹的框：每条命令都是新会话。这条命令
     走轻量通道（只连 ws + attach + 短超时 enable + handle），所以**不会卡**，但会给出
     明确错误（没有弹框 → 「当前没有打开的 JS 对话框」；有弹框 → 「渲染进程正被 JS
     阻塞…起 serve 常驻」），几百毫秒就返回。
   - 内核在**最后一个调试会话断开**时也会自动撤销弹框 —— 所以「一次 CLI 触发弹框，下一次
     CLI 再 accept」在直连模式下通常看到的是「没有对话框」（进程退出时就把框带走了）。
- 已知副作用：用 `click` / `evaluate` 触发弹框的那条命令本身会卡在事后求值上（渲染进程
  被阻塞），只能等看门狗超时。要接弹框，请让 serve 常驻并用 `evaluate` 里的
  `setTimeout(...)` 等方式异步触发。

### `fetch`
- CLI：`fetch <url> [--method GET|POST|PUT|PATCH|DELETE|HEAD] [--body <str>] [--header "K: V"]...`
- MCP：`{"url","method?","body?","headers?","space?"}`（`headers` 收字符串数组或对象）
- 在**页面上下文**里 `fetch()`：`credentials:'include'`（带 cookie），跨域仍受页面的
  CORS 约束 —— 这是「用页面身份发请求」，不是绕过浏览器。
- 返回：`{"ok":true,"space","url","request_url","method","status","status_ok",
  "content_type","json","text","truncated"}`
- `json`：正文能 `JSON.parse` 就是解析结果，否则 `null`。正文超过 100 000 字符截断
  并置 `truncated=true`。
- 参数校验：空 url / 未知 method / `GET`·`HEAD` 带 body / `--header` 没有冒号 → 2。

### `script`
- CLI：`script [--file ops.json]`（缺省从 **stdin** 读）；MCP：`{"ops":[…],"approve?","space?"}`
- 输入是一个 **op 对象数组**（也接受单个 op 对象），每条与 `/cmd/<op>` 的请求体同形：
  `[{"op":"open","url":"https://example.com"},{"op":"click","target":"1000"},
    {"op":"wait-for","selector":"h1","timeout_ms":5000},{"op":"title"}]`
- 在**同一个 Space**（同一条 CDP 连接）上按顺序执行；整段转发给 serve 时只走一次 HTTP。
- 输出：
  - `--json`：**JSON 数组**，每条就是那条 op 自己的 JSON（另加 `"op"` 标明命令名）；
  - 人类可读：逐条打印（`#1 open` + 那条 op 自己的输出）。
- **遇到失败立刻停**，错误带上「第几步（哪条命令）」前缀，退出码用**失败那条 op** 的
  退出码（2/4/5/…）；已经跑过的步骤不会回滚。
- 每条 op 执行前都会 precheck（参数错在拉内核之前就报）。
- MCP 的 `approve:true` 对数组里所有 op 生效（MCP 没有别处能逐条批准危险动作）。
- 嵌套 `script` 允许，但没有必要。

### MCP 协议与传输（2026-07-28）

- **版本协商**：支持 `2026-07-28` / `2025-11-25` / `2024-11-05`。`initialize` 按客户端请求回同一版本
  （不认识的版本回最新）；新协议不再要求握手，请求在 `params._meta` 里带
  `io.modelcontextprotocol/protocolVersion` 与 `io.modelcontextprotocol/clientCapabilities`，
  `server/discover` 返回 `supportedVersions` / `capabilities` / `instructions`。
- **工具档位（0.6.0）**：`reticle mcp --tools core|full`（默认 `full`）。
  `core` = 经典 20 工具；`full` = 24（+ `tab` / `observe_query` / `webmcp` / `highlight`）；
  再加 `--allow-attach` = 25（注册 `connect`，接管已在运行的浏览器——安全边界必须显式打开）。
  `mcp --validate` 会分别断言 20 / 24 / 25 三档并校验全部 schema。
- **`observe` 参数**：每个工具 schema 都可选 `observe: true`，动作后返回里附
  `observe: {since_ms, network_failed, console_errors, page_errors}`（读该 Space 的事件环形缓冲）。
- **工具注解**：`tools/list` 的每个工具都带 `annotations`（`readOnlyHint` / `destructiveHint` /
  `idempotentHint` / `openWorldHint`）与 `outputSchema`；`tools/call` 结果带
  `resultType: "complete"` 与 `structuredContent`（与文本内容同源）。
- **resources**：暴露 `skill://reticle/SKILL.md`（SEP-2640 manifest）与 0.4.0 的旧
  `reticle://skill/SKILL.md`（都 `text/markdown`）；`resources/list` / `resources/read` 都带
  `cacheScope` + `ttlMs`。
- **Skills over MCP（SEP-2640，Beta）**：`server/discover` 的 capabilities 同时声明
  `resources` 与 `extensions["io.modelcontextprotocol/skills"]`；实现 `skills/list`（分页 + 可缓存）
  与 `skills/get`（未知 URI → `-32602`）。条目 `uri=skill://reticle/SKILL.md`，`frontmatter` 与
  SKILL.md 的 YAML 逐字一致，`resources` 列全文件并带 `digest="sha256:<64 位小写 hex>"` /
  `size`（改 SKILL.md 重新构建后 digest 跟着变）。
- **MRTR 审批（SEP-2322）**：`click` / `dblclick` 命中危险动作、且客户端在
  `params._meta.io.modelcontextprotocol/clientCapabilities` 里声明了 `elicitation` 时：
  - 第 1 轮 → `resultType:"input_required"` + `inputRequests.approval`
    （`elicitation/create` 表单 `{approve:boolean}`）+ HMAC `requestState`
    （`{v:1,tool,target,exp}`，key 在 `<RETICLE_HOME>/approval.key`，TTL 120 秒）；
  - 客户端用**新的 JSON-RPC id** 重试，`params` 带 `inputResponses.approval`
    （`{action:"accept",content:{approve:true}}`）与原样 `requestState` → 执行；
    `decline` / `cancel` → 不执行，回 blocked（`isError:true`、`exit_code:5`）；
  - 验签失败 / 过期 / 换了 target 重放 → `-32602`，不执行；
  - 客户端没声明 `elicitation`（含老客户端）→ 不发 inputRequests，直接回 blocked（退出码 5 语义不变）；
  - `approve:true` 仍可一次性跳过审批（CLI `--approve` 的等价物）。
- **conformance 夹具**：`RETICLE_MCP_TEST_FIXTURES=1` 时额外注册 8 个
  `test_input_required_result_*` 工具 + 1 个 `test_input_required_result_prompt`（只给官方套件用；
  默认工具表仍是 20 个）。
- **连接池**：serve / `mcp`（stdio）/ `mcp --http` 共用 `reticle_core::space::SessionPool` —— 每个 Space
  一条缓存 CDP 长连接（`RETICLE_SERVE_TTL_SECS`，默认 300s，只放连接不杀内核；CDP/内核错误时
  无副作用命令自动丢缓存重开一次）。stdio 里连续 `title` / `evaluate` 不再重连，p50 从 ~200ms 降到
  **≈0.1–2ms**。
- **stdio 并发与取消**：每个请求 `tokio::spawn`，响应经同一把 stdout 锁串行写出；长时间命令
  （`wait_for`）不再阻塞同会话的 `spaces` / `tabs`。`notifications/cancelled`（`params.requestId`）
  会 abort 在途任务并回 `-32800`。
- **对话框**：`dialog` 命中缓存会话时**不抢会话互斥锁**，直接用共享的同一条 WS 发
  `Page.handleJavaScriptDialog` —— 页面弹 `confirm()` 卡住渲染进程时，`dialog accept` 仍毫秒级返回。
- **`approve:"gui"`**：MCP 的 `approve:"gui"` 会透传 `Approval::Gui`（交给 GUI 弹窗），不再被当成拒绝。
- 验收脚本：`bash tests/mcp-http.sh`（14 项）、`bash tests/mcp-mrtr.sh`（40 项：MRTR 两轮 /
  篡改 / 拒绝 / skills digest / 夹具 / 工具表计数）与 `bash tests/mcp-latency.sh`（8 项：会话池
  p50 / 并发 `wait_for` + `spaces` / `notifications/cancelled` / iframe+OOPIF ref / serve dialog 快通道）。
- **Streamable HTTP**：`reticle mcp --http --port 8788 --token <t>` → `POST http://127.0.0.1:8788/mcp`（只绑本机）。
  - 必须带 `Authorization: Bearer <t>`（缺失/错误 → 401）、`MCP-Protocol-Version`、`Mcp-Method`；
    `tools/call` / `resources/read` 还要 `Mcp-Name`。头与 body 不一致 → 400 + `-32020 HeaderMismatch`。
  - 不支持的版本 → 400 + `-32022 UnsupportedProtocolVersion`（`data.requested` / `data.supported`）；
    未知方法 → 404 + `-32601`。
  - 2026-07-28 没有会话、没有批量、没有 GET 流：`GET`/`DELETE /mcp` → 405；通知 → 202 空 body。
  - 老客户端仍可走 stdio 的 `initialize` 握手；HTTP 上也接受 `initialize`（不做镜像头校验）。
- 验收脚本：`bash tests/mcp-http.sh`（11 项：discover / 401 / -32020 / 405 / 注解 / resources / 老版握手）。

## 3. 差分（`--diff` / `diff:true`）

动作后只回变化：

```json
{"ok":true,"space":"work","unchanged":false,"diff":{…},"diff_text":"…","url":"…"}
```

无变化时 `unchanged=true`；页面换了文档、没有基线时退化为整页快照（CLI 会打印说明）。

### 观测（`--observe`）

全局参数 `--observe` 让命令的返回体多一个 `observe` 对象，回答「这次动作之后页面到底发生了什么」：

```json
{"ok":true,"space":"work", "...","observe":{
  "net":{"count":3,"failed":[{"url":"http://127.0.0.1:8797/missing.json","status":404}]},
  "console":[{"level":"error","text":"bad thing"}],
  "page_errors":["Error: boom\n    at …"]
}}
```

- `net.failed`：这期间的 4xx/5xx 响应（`{url,status}`），或 `Network.loadingFailed`
  （`{url,status:null,error}`；`canceled=true` 的不算）；
- `console`：`console.*` 的输出（`level` = log/error/…，`text`）；
- `page_errors`：未捕获异常（`Runtime.exceptionThrown`）。
- 只在 `--observe` 时启用（动作前 `Network.enable` + 订阅 CDP 事件）；不开时无 `observe` 字段、零开销。
- 有在飞请求时最多等 250 ms 让它收尾（没有在飞请求时立即返回）。
- serve 转发时 CLI 自动带上 `"observe": true`，两条路的输出一致。

#### observe v2：`network` / `console` / `errors` / `har`

动作期的观测同时落盘到 `spaces/<space>.events.jsonl`（每 Space 最多 1000 条，超出裁旧），之后可以单独查：

```bash
reticle --space work network --limit 20        # 最近 20 条（method/url/status/mime/ms）
reticle --space work network --failed          # 只看 4xx/5xx / 连接失败
reticle --space work network --id 42           # 单条详情（含请求/响应头）
reticle --space work network --count           # 条数
reticle --space work network --clear           # 清空
reticle --space work console --level error     # 控制台（可按级别过滤）
reticle --space work errors                    # 页面异常
reticle --space work har -o out.har            # 导出 HAR 1.2（可导入 Chrome DevTools）
```

- 每条事件带 `seq`（单调递增）与 `ts`（毫秒）；
- `network` 记录**所有**请求（不再只有失败），失败项额外带 `error`；`canceled` 的请求不参与 `--failed`，但保留在事件里；
- 写入用临时文件 + rename，读者不会看到半行；全局 `--json` 返回 `{ok,space,count,events}`；
- 验收：`bash tests/observe.sh`（7 项）。

### WebMCP（页面注册的工具）

Chrome 159 起二进制里已有 `document.modelContext`，但要显式打开特性：

```bash
reticle --space work --headless --chrome-arg=--enable-features=WebMCP open <url>
reticle --space work webmcp list
reticle --space work webmcp invoke add --args '{"a":1,"b":2}'
```

- **双形态**：读端 `window.toolManager || document.modelContext`（Chrome 160+ 主入口是前者）；
  工具元数据兼容 `origin ?? source.origin`，执行优先 `Tool.execute()`、退回 `executeTool(tool, args)`；
  字符串结果会尝试 `JSON.parse`（失败保留原文）。
- `webmcp list`：每个工具出 `name / title / description / inputSchema / outputSchema / origin / crossOrigin / api`；
- `webmcp invoke <name> --args <json>`：工具 `origin` 与当前页不同源时标 `crossOrigin`，
  默认拒绝（退出码 5），要放行必须加 `--allow-cross-origin`；
  **危险词闸门**：工具名或参数命中 `pay/purchase/checkout/buy/delete/remove/支付/付款/购买/下单/删除/移除` 时，
  没有 `--approve true` 直接拒绝（退出码 5）；配置 allowlist 时工具来源 origin 也必须在白名单里。
- `snapshot` 在页面注册了工具时，末尾附一行 `webmcp: N tool(s): a, b`（没有就不加）；
- 内核没开特性时错误信息直接给 `--chrome-arg=--enable-features=WebMCP`；
- 验收：`bash tests/webmcp.sh`（11 项，含新形态与危险词）。

## 4. 安全闸门

### allowlist
- `--allow-domain example.com` 匹配 `example.com` 与 `*.example.com`（逐标签，不误伤 `notexample.com`）。
- `--allowlist FILE`：每行一个域名，`#` 开头为注释；与 `--allow-domain` 合并。
- 未配置 = 不限制。`*` = 全放行；`file` / `about` / `data` 作为条目时放行对应 scheme。
- `open` 前检查；`click/type/press/scroll/evaluate` 之后还会检查当前 URL，
  越界会先导航到 `about:blank` 再返回 5。

### 危险动作
见 `click` 一节；`dblclick` 用同一套判定与审批。已知边界：词表判定，改名成「继续」的
付款按钮不会拦；`press Enter` 触发表单提交、`evaluate` 里直接 `form.submit()` 不在闸门内。
S9 补充的边界（如实记录）：

- `fetch` 不做 allowlist 检查（它本来就是「用页面身份发请求」，页面自己能发同样的请求；
  `evaluate` 里也能 `fetch`）。`--allow-domain` 管的是**导航**。
- `dialog accept` 会放行 `confirm` 的「确定」，是**显式动作**（你得自己敲这条命令），
  但不会替你判断弹的框该不该确认。
- `drag` / `select` / `upload` 不走向 `--approve` 的危险词表：拖拽的落点、被选的 option、
  目标输入框都不是「按钮」，词表判不准，宁可不给假保证。
- `script` 里每条 op 都按各自的规则过闸门；被拒的那条会让整段以退出码 5 停下。

## 5. TTL 回收（space reap）

- `reticle space reap`：常驻回收器。空闲超过 TTL（默认 600 s，`RETICLE_TTL_SECS` 覆盖，0/非法回默认）
  的 Space 内核被 `taskkill /T /F` 关闭（连渲染器一起；**profile 保留**），状态文件删除
  （`space list` 不再显示；下次 `open` 起全新内核复用旧 profile）。不做 CDP `Browser.close`：
  reap 是纯同步进程、不建 tokio runtime，与 CDP 的异步环境隔离（见 reports/TTL.md §2）。
- `space reap --once`：扫一轮就退出。**默认输出可读表格**（ACTION / SPACE / PID / IDLE_MS）；
  `--json` 才输出 JSONL：`{"reap":"reaped|reaped_failed|cleanup_stale_state|skip_fresh|skip_locked|skip_attached","space","pid","idle_ms"}`
  （脚本解析请显式加 `--json`）。
- **attached Space 一律 `skip_attached`**：不回收、不 taskkill、不删状态（那是用户自己的浏览器）。
- 不属于 20 工具契约，MCP 不暴露；它是部署侧的常驻进程（与 `serve`/GUI 同级）。
- doctor 增加「TTL 回收器」检查：心跳 `reaper.heartbeat` 5 s 内更新 = ok，否则 warn（不 fail）。
- 正在使用的 Space 持有 `spaces\<name>.lock`，回收器抢不到锁会跳过，不会杀到命令脚下的内核。

## 5.5 attach：接管已有浏览器（0.5.0）

把用户已经在运行的 Chrome/Edge 接过来用（保留登录态、扩展、当前标签页）；该 Space 标记为
`mode=attached`。**attached Space 的 pid 只做展示/存活判断，reticle 永不 taskkill / Browser.close 它。**

### `connect`（CLI；不进 20 工具契约）

- `reticle --space <name> connect <port|host:port|http://host:port|ws://…/devtools/browser/…>`
  - 端口/HTTP 目标：读 `/json/version` 拿 `webSocketDebuggerUrl`；ws 目标直接连（探测版本尽力而为）。
  - 目标浏览器要带 `--remote-debugging-port`（Chrome 136+ 还要求独立 `--user-data-dir`）。
- `reticle --space <name> connect --auto-connect [--user-data-dir DIR]`
  - 读 Chrome/Edge 默认 profile 的 `DevToolsActivePort`（Chrome 144+：浏览器打开
    `chrome://inspect/#remote-debugging` → 勾选 “Allow remote debugging for this browser instance”）。
  - 没找到 / 端口没人听 → 3 `kernel_unavailable`，文案带操作步骤。
- 全局参数 `--cdp <target>` / `--auto-connect`：任意浏览器命令前自动执行一次 connect
  （Space 已 attach 则直接复用；`space` 子命令与 `doctor`/`serve` 不做预处理）。
  目标与 `--auto-connect` 同时给 → 2。
- 选项：
  - `--pin-tab [<TARGET>]`：钉住一个标签页。不带值 = 默认标签页（第一个非内置页）；
    `<TARGET>` 可以是 1-based 序号 / targetId / URL 或标题片段。钉住后**不会**被悄悄换成别的 tab。
  - `--consent-timeout <SECS>`：等 Chrome 144+ 授权确认框的最长秒数（默认 auto 25s / 显式 10s；
    环境变量 `RETICLE_CONSENT_TIMEOUT_SECS`）。
  - `--on-timeout fail|fallback`：授权超时 / 被拒时。`fail`（默认）→ 退出码 3；`fallback` →
    降级为 reticle 托管的隔离内核（`mode=owned`，独立 profile，不含用户登录态），退出码 0，
    JSON 里 `degraded:true, reason:"consent_timeout"|"consent_denied"`。
- `--json` 成功返回：
  `{"ok":true,"space","mode":"attached","attached":true,"pid","port","ws_url","kernel","version","target_id","url","title","pinned","tabs","source","auto","used_token","token_issued","consent_reusable","notice","elapsed_ms"}`
  - `notice`：`auto` 且 Chrome 没发 auth token 时有值（见下「Chrome 144+ 授权」）。
- 重连到已 attached 的 Space：`connect` 可再执行一次（重新选 tab / 重新钉），`space new <名字>` 等价重连。

### attach 之后的行为

- 所有命令（open / snapshot / click / … / tabs / dialog / serve / script）照常工作；
  **不会** `Page.bringToFront`（不抢用户的前台标签）。
- `space list` / `spaces --json`：多 `mode`（owned|attached）、`attached`、`pinned` 字段；文本里标 `attached`。
- `space reap --once`：attached 一律输出 `{"reap":"skip_attached",...}`，**不回收、不杀进程、不删状态**。
- `space close <attached 名>`：只断开接管（删状态 + 释放标签页租约），浏览器保持运行；
  `--purge` 对 attached 拒绝（2）——不会删用户浏览器的数据。
- 已由 reticle 托管的 owned Space 不能被 `connect` 顶替 → 2（先 `space close` 或换 Space 名）。
- attached 的浏览器退出了：命令报 `kernel_unavailable`（文案提示重新 connect 或 `space close`）；
  attach 不会自动拉起新内核（那是不同的浏览器/登录态）。
- `doctor`：attached 的 Space 不参与「内核版本漂移」检查；失效文案是「需要重新 connect」。

### `tab_gone` / `tab_locked`（退出码 1）

`--pin-tab` 钉住的标签页一直绑定在 `state.target_id` 上：

- `tab_gone`：钉住的标签页被关掉/崩溃（不在 `Target.getTargets` 的 page 里了）。状态文件保留；
  重新 `reticle connect <target> --pin-tab …` 选一个标签页，或 `space close`。
- `tab_locked`：① 该标签页已被别的 attached Space 用 `--pin-tab` 占着（租约文件
  `spaces/.tab-locks/<targetId>.json`：owner 状态文件仍是 attached+pinned+同 target 才算活，
  `space close` 或重新 connect 到别的 tab 会释放）；② attach 时 `Page/Runtime/DOM.enable`
  3 秒内没回应（渲染进程被 JS 对话框/死循环卡住）。
- 没加 `--pin-tab` 时没有这两个错误：原 tab 没了会按 about:blank → 第一个非内置页 → 第一个 page 重新挑。

### Chrome 144+ 的远程调试授权（确认框）

- 走 `--auto-connect`（`DevToolsActivePort` + `chrome://inspect/#remote-debugging` 开关）时，Chrome 会在
  浏览器里弹「要允许远程调试吗？」确认框（允许 / 取消）；**每条新的 WebSocket 连接弹一次**。
- 握手等待：auto 默认 25s（覆盖 Chrome 侧约 20s 的确认框超时 + 余量），`--consent-timeout` 可调。
  - 超时 → 退出码 3，kind `consent_timeout`（文案：怎么点允许、别连续重试、fallback 怎么用）。
  - 用户点拒绝 / 403 → 退出码 3，kind `consent_denied`。
  - 显式 `connect <port|url|ws>` 默认 10s；若目标是 Chrome 144+ 的 active port，加 `--consent-timeout 25`。
- 若 Chrome 在 WebSocket 升级响应里回 `X-DevTools-Auth-Token`（新版 Chrome 的 token 绑定）：
  按 user-data-dir（或 host:port）缓存到 `<RETICLE_HOME>/attach-tokens.json`，后续连接自动带上（不再弹框）；
  服务端轮换 token 就更新；收到 403 就清掉、不带 token 重试一次。
- **Chrome 159 实测：授权框只对当前那条连接有效，不发 token（`token_issued:false`）** → 下一条
  CLI 命令重连还会再弹一次。要只确认一次：起 `reticle serve` 常驻（复用同一条 CDP 连接：第一条命令
  点一次允许，之后 `server_hit` 毫秒级返回），或改用 `--remote-debugging-port` 的独立 profile（不弹框）。
  `connect` 的 `notice` 字段会提醒这一点。
- 验收脚本：`bash tests/attach.sh`（93 项）。

## 6. Cookie / 登录态

- `cookies probe --from edge|chrome|chromium [--profile NAME]`：只统计，不输出值。
- `cookies import --from edge|chrome|file:<path> [--domain SUFFIX]... [--limit N] [--dry-run]`
- `cookies export -o <file.json> [--domain SUFFIX]...`：**明文**凭据，别提交进 git。
- 导出文件：`{"version":1,"exported_at","space","cookies":[{"domain","name","value","path","expires","secure","http_only","same_site","source_scheme"}]}`
- Edge/Chrome 127+ 的 `v20` 是 app-bound 加密，离线不可解；失败计数会如实报告。
  需要真实登录态时用 Plan B：在自有 Space 里登录一次，再 `cookies export/import` 复用。

## 7. GUI 控制（验收/自动化用，非 agent 契约）

`reticle-gui` 在 `127.0.0.1:<port>` 暴露：

| 端点 | 说明 |
|------|------|
| `GET /api/state` | Space、URL、title、pid/port、`spaces`（含 `mode/attached/pinned/alive`）、`paused`、frames、`screencast_starts`、`frame_age_ms`、`approval_shown` |
| `GET /api/frame.jpg` | 最近一帧 JPEG（内部用 `watch` 只保最新一帧） |
| `GET /ws` | 推流：`hello` / `frame` / `log` / `event`（事件流）/ `ripple` / `paused` / `space` |
| `POST /api/input` | `{type:"mouse"|"wheel"|"key"|"text", …}` → `Input.dispatch*`（mouse 支持 `button/buttons/clickCount`） |
| `POST /api/click` | `{x,y,button?}` 点击（含右键；会广播一次 `ripple`） |
| `POST /api/typing` | `{text}` → `Input.insertText` |
| `POST /api/switch` | `{space}` 切换所监控的 Space（重开会话 + 重启推流） |
| `POST /api/pause` | `{paused, space?}` 人工接管（写/删 `spaces/<space>.paused`） |
| `POST /api/ripple` | `{x,y,kind?}` 广播一次 300ms 准星涟漪 |
| `POST /api/screencast/restart` | 手动重启推流（resize 用；正常挂机不会自己重启） |
| `GET /api/approvals` | 待审批列表 |
| `POST /api/approval` | `{id,approved}` 写答复 |
| `POST /api/approval-seen` | 前端弹窗渲染完成回调（验收用） |

### 7.1 人工接管（Pause Agent）

- GUI 顶栏「接管中 / 交还 Agent」→ 写/删 `spaces/<space>.paused`。
- `cmd::exec` 在执行**有副作用**的动作前检查该标记：暂停期间动作挂起等待；
  超时（`RETICLE_PAUSE_TIMEOUT_SECS`，默认 60s）返回 `kind=paused_by_human`
  （退出码 1，建议「在 GUI 顶栏点交还」）。读操作（title/snapshot/evaluate）不受影响。
- 手工恢复：删掉 `spaces/<space>.paused` 即可。
- 验收：`tests/gui.sh`（暂停期间 CLI 动作挂起、交还后立即成功）。

## 8. v0.9.0 增量契约（Wave B / C）

### 8.1 MCP 工具面（默认 full 25 / core 20 / +attach 26）

- 默认 full 档新增只读工具 **`read`**（`readOnlyHint:true` / `idempotentHint:true` / 独立 `outputSchema`）：
  `{"root?": "ref|css", "max_chars?": 12000}` → `{ok, space, title, url, markdown, content, truncated, total_chars, container}`。
- `snapshot` 新增参数：`interactive?: bool`（只留可交互节点 + 标题上下文）、`depth?: int ≥1`（DOM 深度剪枝；`0` → 参数错）。
- `screenshot` 新增参数：`annotate?: bool`（返回 `annotations:[{ref,role,name,x,y,w,h}]` + `count`，PNG 像素由 Rust 侧画琥珀框/黑曜胶囊，**零 DOM 注入**）、`target?: string`（元素裁剪，文档坐标 + 4px 留白）；两者互斥（同时给 → `bad_arg`）。
- `click` / `dblclick` / `type` / `press` / `select` 新增 `delta?: bool` → 返回体多一个 `delta: {url_changed, prev_url, url, added[], removed[], truncated}`（added/removed 各 ≤30 行）；原字段不变。

### 8.2 CLI 新命令

- `reticle snapshot [-i|--interactive] [--depth N]`；`reticle read [--root <ref|sel>] [--max-chars N]`（<200 → rc2）。
- `reticle screenshot [--annotate] [--target <ref|sel>]`（`--annotate` + `--target` 互斥 → rc2）。
- `reticle back` / `reticle forward` / `reticle reload`；`reticle pdf <out.pdf> [--landscape] [--no-background] [--scale 0.1..2.0]`。
- `reticle assert-text --text <s> [--target <t>] [--mode contains|exact] [--negate]`、
  `reticle assert-url --contains <s> | --regex <re> [--negate]`、
  `reticle assert-selector <target> --state exists|visible|count [--count N] [--negate]`；
  均支持全局 `--record` 写入 flow 步骤（`assert-text` / `assert-url` / `assert-selector`），`flow run` 可回放。
- `@file` 扩面：`evaluate`、`wait-for --selector/--text/--fn`、`select` 的 value、`fetch --body`、`snapshot --root`、`assert-text --text`；
  `type` / `select` / `upload` 配全局 `--target-file` 时可省略位置参数 `<TARGET>`。
- `precheck` 静态预检覆盖 `Assert*` / `Tab` / `Pdf` / `Read` / 快照 depth / screenshot target 互斥（非法参数零冷启动 rc2）。

### 8.3 GUI 3.0 本地服务（安全模型）

- 启动生成每会话 32-byte 随机 token（hex 64）：`GET /` 把 token 内联进页面并种 `Set-Cookie: reticle_session=<token>; HttpOnly; SameSite=Strict`；
  token 同时写入 `<control_dir>/gui.token`（权限收紧，供 `--no-window` 验收脚本读取）。
- 所有请求：`Host` 必须为 `127.0.0.1:<port>` 或 `localhost:<port>`（否则 403）。
- `/api/*` 与 `/ws`：必须带 `X-Reticle-Token: <token>` 头，或 cookie，或 `?token=`（WS）；缺/错 token → 401。
- 若带 `Origin` 头：必须精确等于 `http://127.0.0.1:<port>` 或 `http://localhost:<port>`（跨站 → 403）。
- 新增/变更输出：`/api/state` 多 `viewport:{vw,vh}|null`（来自 screencastFrame metadata）且 browser PID 有缓存；
  WS `hello` 带 `viewport`，每帧 `frame` 带 `vw`/`vh`；`POST /api/flow/append` 仅允许 `op ∈ {click,dblclick,hover,type,press,scroll}`；
  `api_tabs("close")` 关最后一个标签时先开 `about:blank` 再关旧页。

## 9. v0.10.0 Wave 1 —— 双引擎（Chromium + Obscura）

- 全局参数：`--engine <chromium|obscura|auto>`（env `RETICLE_ENGINE`，默认 chromium）、`--obscura <PATH>`（或 env `RETICLE_OBSCURA`）。
- 落盘规则：`SpaceState.kernel_kind ∈ chrome|edge|obscura`；未显式 `--engine` 时沿用落盘引擎；显式冲突（Chromium↔Obscura）→ `bad_arg` 提示先 `reticle space close <name>`。
- `--engine auto`：新 Space 且本机有 Obscura → 选 Obscura；落盘 Space 沿用；Obscura 启动失败 / 不兼容错误 → 释放 Space 回退 Chromium 重试一次，JSON 附 `"engine":"chrome","fallback_from":"obscura"`。
- 持久化：Obscura 每 CDP WS 连接独占 isolate —— CLI 在无 `serve.json` 时自动后台拉起 `reticle serve --port 0`，`/cmd/*` 请求体可带 `"engine"`、`"engine_explicit"`、`"obscura"` 作 per-request 新建会话覆盖（`SessionPool::exec_with_launch`）。
- `reticle engine list|install obscura [--version|--variant|--url]|remove obscura [--yes]`；`doctor` 增「引擎（Obscura）」；`space list` / MCP `spaces` 增 `engine` 字段；MCP `open` 增 `engine` 参数。
- 能力差异（`EngineCaps`）：Obscura `true_isolated_world=false`（createIsolatedWorld 共享 window）、`system_info_pid=false`（用 spawn pid）、无 attach/screencast、`overlay_supported=true`、冷启 `~20ms`。

## 10. v0.10.0 Wave 2 —— 网络防护 · 设备模拟 · 链接 / 批量抽取

- **全局旗标**：`--block-trackers`（`RETICLE_BLOCK_TRACKERS=1`）、`--block-private-network`（`RETICLE_BLOCK_PRIVATE_NETWORK=1`）；serve 转发 `/cmd` 请求体带 `block_trackers`/`block_private_network`（进 Policy 与 per-request LaunchOptions）；MCP `open.block_trackers`、`fetch.block_private_network` 为 per-call。
- **`open`**：trackers 开 → `Network.enable` + `Network.setBlockedURLs` 灌 200+ 规则（关 → `urls:[]` 清空）；`--json` 仅在开启时附 `block_trackers:true` / `block_private_network:true`。
- **SSRF**：违规统一 `AbError::Policy`（exit 5，`block-private-network: …`）；`open` 导航前预检（scheme/IP/主机/DNS 全地址）+ 导航落点复核；`fetch` 初始 URL 校验 + CDP `Fetch` 域逐跳拦截（`Fetch.failRequest BlockedByClient`，被拦目标不发出）；Obscura spawn 在有该旗标时不再传 `--allow-private-network`。
- **`emulate`**：`Op::Emulate(EmulateArgs{device,viewport,dpr,color_scheme,reduced_motion,touch,ua,reset})`；CLI `reticle emulate`；MCP 工具 `emulate`（默认 full **26**：core 20 / full 26 / +attach 27）；`--record`/flow 可录可放；`Emulation.*` 是会话级状态 → 经常驻 serve 池跨 CLI 持久。
- **`links`**：`Op::Links{root,same_origin,limit}` → `{ok,url,count,total,links:[{href,text,rel,title,external}]}`。
- **`batch`**（CLI）：`reticle batch <url...> | --file <f|-> [--concurrency 1..16=4] [--mode read|links|text|eval] [--expr JS] [--timeout-ms 15000] [--output NDJSON]`；stdout=NDJSON（`--json`=数组），stderr=汇总；记录 `{index,url,ok,engine,elapsed_ms,title?,content?|links?|value?,error?}`；临时 Space 结束即回收。
- **GUI**：`/api/state` 顶层与每 Space 增 `engine`；`POST /api/capture`（静帧 JPEG 推 WS）；`POST /api/probe {kind:"read"|"snapshot"}`。
- **分发**：`scoop/reticle.json`（`checkver: github` + autoupdate + extract_dir）。

## 11. v0.11.0 —— Razor & Craft（瘦身 · 四档 Slim MCP · 三平台 · 6 项新原语）

### 11.1 错误契约增强：`code: "stale_ref"`
- CLI `--json`、MCP `tool_error`、HTTP `/cmd/{op}` 错误体统一新增稳定字段 **`code`**：
  - 过期/跨文档/未知 ref（`ref-stale` / `ref-unknown` / `stale_ref`）→ `"kind": "element_not_found"`, **`"code": "stale_ref"`**, 退出码 `4`；
  - 其余错误 `"code"` 与 `"kind"` 一致。
- `snapshot --root @ref` 与 `extract --root @ref` 均严格校验 `expect_doc` 并遵守 `stale_ref` 契约。

### 11.2 MCP 四档工具面（`--tools slim|minimal|core|full`）
- **`slim`（v0.11.0 新默认，12 工具，约 7.1k 字符，−65%）**：`open`, `snapshot`, `read`, `click`（支持 `action: "click"|"dblclick"|"hover"`）, `type`（支持 `submit: true` 与 `approve`）, `press`, `scroll`, `wait_for`, `screenshot`, `evaluate`, `tab`, `script`。
- **`minimal`（3 工具，约 2.0k 字符，−90%）**：`run`（单 `op` 或批量 `ops` 数组，支持 `approve`/`space`/`observe` 顶层覆盖）, `snapshot`, `read`。
- **`core`（20 工具）** / **`full`（26 工具）** 保留 100% 兼容；**`--allow-attach`** 追加 `connect`（支持 `tab_group` + `tab_group_color` 九色枚举）。
- `script` 与 `run(ops)` 在 MCP 侧统一包装为 `{"ok":true,"space":...,"count":N,"results":[...]}` 对象，满足 `outputSchema` 与 `observe:true`。
- 危险动作闸门与 MRTR `elicitation` 覆盖 `click`、`dblclick` 及 `type(submit=true)`（高危付款/删除表单）；`tab new <url>` 全链路覆盖 `precheck_ssrf` / `guard_landing`。

### 11.3 API 清理与 CLI 分组 / 自省
- HTTP API 移除绕过安全策略的遗留 `/open` `/title` `/url`（404），统一走 `POST /cmd/{op}`；`guard_landing` 对 `current_url()` 报错采用 fail-closed。
- CLI 新增规范分组：`observe <network|console|errors|har>`、`assert <text|url|selector>`、`connect --launch-profile <NAME>`；旧平铺命令（`spaces`/`tabs`/`network`/`console`/`errors`/`har`/`assert-*`/`script`/`profile`/`--headless`）作为隐藏别名 100% 保留。
- 全局 `--help-json` 输出机器可读命令树 JSON（支持任意子命令前缀，未知子命令返回退出码 `2`）。
- `flow run -` 支持从 stdin 直接读取裸 JSON `op` 数组（`[{...}]`）或标准 Flow 文件。

### 11.4 六项新原语与跨平台
- **`reticle skills get [core|mcp|flow|all]`** / **`skills install --harness claude|codex|cursor|agents|all [--global|--dir <DIR>]`**（`--global` 与 `--dir` 互斥）。
- **`reticle extract table [--root <TARGET>] [--index N] [--format json|csv]`**（按 HTML 节序 `tHead → tBodies → tFoot` 忽略嵌套内表、`colspan`/`rowspan` 节内展开、表头去重 `Score`/`Score_2`、多表空行分隔 CSV）与 **`extract meta`**（title/lang/canonical/meta/OpenGraph/Twitter/JSON-LD）。
- **`reticle type <TARGET> <TEXT> [--submit]`**（隐藏别名 `fill`）：提交前走高危表单审批闸门，支持子 frame 内提交并在返回 / `--diff` 前 `settle`。
- **`reticle diff <A> <B> [--mode snapshot|visual] [--threshold N] [--fail-on-diff] [--out diff.png] [--tolerance N]`**：纯 Rust 忽略 ref 编号漂移的文本差分 + 128 MiB 封顶的 RGBA 像素视觉差分（徕卡朱红差异叠加图）；`--out` 仅限 visual 模式。
- **`reticle memory <show|save|list|clear>`**：本地 `<RETICLE_HOME>/sites/<domain>.md` 站点记忆，域名归一化 + 排他锁 + 原子落盘 + 拒绝路径穿越与 Windows 保留设备名。
- **`reticle connect --tab-group <NAME> [--tab-group-color <COLOR>]`**：创建并钉住独立 Agent 标签页（绝不劫持用户原标签页），`tab switch`/`tab new`/`tab close <other>` 均受隔离策略拦截（退出码 `5`）。
- **跨平台**：支持 Windows / macOS / Linux（标准数据目录、Unix 脱离进程组 `process_group(0)` + 进程组树杀、`reticle engine install chromium` 支持 macOS `.app` bundle 与 confined 相对符号链接）。
