# 工具契约（CLI · MCP · 安全闸门）

本文件是 agent 侧的唯一契约来源：参数、返回形状、退出码、审批语义。
CLI 与 MCP 共用 `ab-core` 的同一套 Space/snapshot/action 实现；返回形状按本节为准。

## 1. 通用

- 全局参数（CLI）：`--space NAME`、`--json`、`--chrome PATH`、`--headless`、`-v`、
  `--allow-domain HOST`（可重复）、`--allowlist PATH`、`--approve [true|gui]`、`--log-json`。
- MCP：每个工具都接受可选 `space`，覆盖 server 启动时的默认 Space。
- 所有 `--json` 输出都是**单行 JSON**；人类可读输出不保证稳定，别用脚本解析。
- 失败：CLI 退出码见下表；MCP 返回 `result.isError=true`，内容是一段 JSON 文本：
  `{"ok":false,"error":"…","kind":"…","exit_code":N}`。

| 退出码 | kind | 含义 |
|--------|------|------|
| 0 | – | 成功 |
| 1 | `error` / `cdp` / `io` / `json` | 通用错误 |
| 2 | `bad_arg` | 参数错误 |
| 3 | `kernel_unavailable` | 内核探测/启动/连接失败 |
| 4 | `element_not_found` | ref/选择器找不到，或 wait_for 超时 |
| 5 | `blocked` | 安全闸门拒绝（allowlist / 危险动作未批准） |

## 2. 工具（12 个）

### `open`
- CLI：`open <url>`；MCP：`{"url": "…", "space?": "…"}`
- 返回：`{"ok":true,"space","url","title","kernel":{"pid","port","version","reused"},"settle","notices"}`
- 先做 allowlist 检查（未配置则放行）。

### `snapshot`
- CLI：`snapshot [--format text|json] [--scope page|viewport] [--diff]`
- MCP：`{"format?":"text|json","scope?":"page|viewport","diff?":bool,"space?"}`
- `--format json` 返回快照对象本身（`nodes/stats/doc_id/epoch/diff/url`），与 CLI 完全同形。
- ref 只在同一文档内有效；页面跳转/整页换血后旧 ref 返回 `ref-unknown`/`stale`（退出码 4）。

### `click`
- CLI：`click <ref|@ref|ref=N|selector|role=…|href=…>`；MCP：`{"target","diff?","approve?","space?"}`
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
- CLI：`wait-for [--selector S | --text T] [--timeout-ms N]`；MCP：`{"selector?","text?","timeout_ms?","space?"}`
- 每 100 ms 轮询；成功 `{"ok":true,"space","selector|text","waited_ms"}`；超时退出码 4。

### `screenshot`
- CLI：`screenshot [-o path]`；MCP：`{"out?","space?"}`
- MCP 返回文本 `{"ok":true,"space","path","bytes"}` + 一条 `type=image, mimeType=image/png` 内容。

### `evaluate`
- `{"expression":"…"}` → `{"ok":true,"space","value":<JSON>}`；表达式异常 → 1。

### `tabs`
- `{}` → `{"ok":true,"space","count","tabs":[{"id","url","title","current"}]}`

### `spaces`
- CLI：`spaces`（等价 `space list`）→ `{"ok":true,"count","spaces":[{"name","pid","port","alive","tabs","uptime_ms","idle_ms","kernel","version","profile"}]}`

### `cdp_raw`
- `{"method":"Page.getLayoutMetrics","params?":{},"session?":"page|browser","space?"}`
- 返回：`{"ok":true,"space","method","page":bool,"result":<CDP result>}`

## 3. 差分（`--diff` / `diff:true`）

动作后只回变化：

```json
{"ok":true,"space":"work","unchanged":false,"diff":{…},"diff_text":"…","url":"…"}
```

无变化时 `unchanged=true`；页面换了文档、没有基线时退化为整页快照（CLI 会打印说明）。

## 4. 安全闸门

### allowlist
- `--allow-domain example.com` 匹配 `example.com` 与 `*.example.com`（逐标签，不误伤 `notexample.com`）。
- `--allowlist FILE`：每行一个域名，`#` 开头为注释；与 `--allow-domain` 合并。
- 未配置 = 不限制。`*` = 全放行；`file` / `about` / `data` 作为条目时放行对应 scheme。
- `open` 前检查；`click/type/press/scroll/evaluate` 之后还会检查当前 URL，
  越界会先导航到 `about:blank` 再返回 5。

### 危险动作
见 `click` 一节。已知边界：词表判定，改名成「继续」的付款按钮不会拦；
`press Enter` 触发表单提交、`evaluate` 里直接 `form.submit()` 不在闸门内。

## 4b. TTL 回收（space reap）

- `agent-browser space reap`：常驻回收器。空闲超过 TTL（默认 600 s，`AB_TTL_SECS` 覆盖，0/非法回默认）
  的 Space 内核被 `taskkill /T /F` 关闭（连渲染器一起；**profile 保留**），状态文件删除
  （`space list` 不再显示；下次 `open` 起全新内核复用旧 profile）。不做 CDP `Browser.close`：
  reap 是纯同步进程、不建 tokio runtime，与 CDP 的异步环境隔离（见 reports/TTL.md §2）。
- `space reap --once`：扫一轮就退出，stdout 打每行一个 Space 的处置
  （`{"reap":"reaped|reaped_failed|cleanup_stale_state|skip_fresh|skip_locked","space","pid","idle_ms"}`）。
- 不属于 12 工具契约，MCP 不暴露；它是部署侧的常驻进程（与 `serve`/GUI 同级）。
- doctor 增加「TTL 回收器」检查：心跳 `reaper.heartbeat` 5 s 内更新 = ok，否则 warn（不 fail）。
- 正在使用的 Space 持有 `spaces\<name>.lock`，回收器抢不到锁会跳过，不会杀到命令脚下的内核。

## 5. Cookie / 登录态

- `cookies probe --from edge|chrome|chromium [--profile NAME]`：只统计，不输出值。
- `cookies import --from edge|chrome|file:<path> [--domain SUFFIX]... [--limit N] [--dry-run]`
- `cookies export -o <file.json> [--domain SUFFIX]...`：**明文**凭据，别提交进 git。
- 导出文件：`{"version":1,"exported_at","space","cookies":[{"domain","name","value","path","expires","secure","http_only","same_site","source_scheme"}]}`
- Edge/Chrome 127+ 的 `v20` 是 app-bound 加密，离线不可解；失败计数会如实报告。
  需要真实登录态时用 Plan B：在自有 Space 里登录一次，再 `cookies export/import` 复用。

## 6. GUI 控制（验收/自动化用，非 agent 契约）

`agent-browser-gui` 在 `127.0.0.1:<port>` 暴露：

| 端点 | 说明 |
|------|------|
| `GET /api/state` | Space、URL、title、kernel、frames、`frame_age_ms`、`approval_shown` |
| `GET /api/frame.jpg` | 最近一帧 JPEG |
| `GET /ws` | 推流：`frame` / `log` 事件 |
| `POST /api/input` | `{type:"mouse"|"key"|"text", …}` → `Input.dispatch*` |
| `POST /api/click` | `{x,y}` 点击 |
| `POST /api/typing` | `{text}` → `Input.insertText` |
| `GET /api/approvals` | 待审批列表 |
| `POST /api/approval` | `{id,approved}` 写答复 |
| `POST /api/approval-seen` | 前端弹窗渲染完成回调（验收用） |
