# agent-browser · 施工计划与验收标准

一个专供 AI agent 使用的浏览器外壳。借鉴 ego(lite) 的四条核心卖点，但用 Rust 自建外壳与接口层，**不自研渲染引擎**。

- 目标平台：Windows 10/11 优先（宿主 Edge/Chrome 内核），架构保留跨平台
- 项目根：`D:\本地项目\agent-browser\`
- 计划立定：2026-12-16
- 验收原则：每一期（S）都有**可执行的验收命令 + 可量化的判据**，不靠"看起来能跑"

---

## 0. 产品定义（要抄的四件事）

| # | 能力 | ego(lite) 的做法 | 我们的实现 |
|---|------|------------------|-----------|
| 1 | 继承真实登录态 | 导入 Chrome profile | 离线解密 Chrome/Edge Cookie DB → CDP `Network.setCookies` 注入 Space |
| 2 | Space 隔离 | 每 Space 独立工作区 | 每 Space = 独立 `--user-data-dir` + 独立浏览器进程 + 独立端口 |
| 3 | 压缩语义输入 | ax 树 + `@N` ref + `loc=` | 注入脚本维护 ref 映射表，输出紧凑文本 + JSON，支持差分 |
| 4 | 给 agent 的接口 | `ego-browser` CLI + skill | 本地 HTTP 底座 → MCP server + CLI + skill 三件套 |

**非目标（明确不做）**：自研渲染引擎、自研 JS 引擎、Chrome 扩展商店兼容、移动端。

---

## 1. 架构

```
┌──────────────────────────────────────────────────────┐
│ 消费端   Claude Code / Codex / Alma / 脚本            │
└───────────────┬──────────────────┬───────────────────┘
        MCP(stdio/HTTP)         CLI(agent-browser ...)
                └────────┬─────────┘
                 ┌───────▼────────┐
                 │  axum 本地服务  │ 127.0.0.1:8787  (token 鉴权)
                 │  会话/工具路由  │
                 └───────┬────────┘
        ┌────────────────┼─────────────────┐
   ┌────▼────┐     ┌─────▼─────┐     ┌─────▼─────┐
   │ Space A │     │  Space B  │     │  Space C  │   每 Space 一进程
   │ CDP 9222│     │  CDP 9223 │     │  CDP 9224 │   + 独立 user-data-dir
   └────┬────┘     └─────┬─────┘     └─────┬─────┘
        └────────────────┼─────────────────┘
                  ┌──────▼───────┐
                  │ Edge / Chrome│   受控内核（锁版本）
                  └──────────────┘
```

**分层职责**

- **L0 内核层**：`kernel/` — 进程生命周期、CDP 连接、端口分配、崩溃重启
- **L1 Space 层**：`space/` — tab 管理、cookie 注入、profile 目录
- **L2 Snapshot 层**：`snapshot/` — 注入脚本、ref 表、裁剪、差分
- **L3 动作层**：`action/` — click/type/scroll/wait，DOM 优先、坐标回退
- **L4 接口层**：`api/`（axum）、`mcp/`（rmcp）、`cli/`（clap）
- **L5 壳层**（S5 起）：`gui/` — tauri 2 + screencast 画面

**技术栈固定**

| 用途 | crate | 备注 |
|------|-------|------|
| 异步运行时 | `tokio` | |
| CDP 协议 | `chromiumoxide` + `browser_protocol` | 不够用就自写 WS 客户端 |
| HTTP 服务 | `axum` | 127.0.0.1 only |
| 序列化 | `serde` / `serde_json` | |
| MCP | `rmcp` | stdio + streamable http |
| CLI | `clap` | |
| Cookie 解密 | `aes-gcm` + `windows` (DPAPI) | |
| 本地存储 | `rusqlite` | 审计日志、ref 历史 |
| GUI | `tauri` 2 | 仅 S5 |

---

## 2. 分期计划

### S0 · 工具链与骨架（0.5 天）

- 装 Rust 工具链（rustup，stable，MSVC）
- `cargo new --bin agent-browser`，建 workspace 骨架与目录
- 最小 axum：`GET /health` → `{"ok":true,"version":"0.1.0"}`
- 结构化日志（`tracing`），启动 banner 打印版本/内核路径/端口

**验收**
1. `cargo build --release` 零错误，警告 ≤ 5 条
2. `agent-browser --version` 输出 `agent-browser 0.1.0`
3. `agent-browser serve` 后 `curl 127.0.0.1:8787/health` 返回 `ok:true`
4. 无 Rust 环境的干净 shell 里 `cargo run` 可复现（写进 README）

### S1 · 单 Space 内核打通（1.5 天）

- 探测并锁定内核：优先 Chrome，回退 Edge；读版本号记录
- 启动内核：`--remote-debugging-port=<动态>` + 独立 `--user-data-dir` + `--no-first-run`
- CDP 连接、`target` 管理、`open <url>`、`title`/`url` 查询
- 4 个动作：`click`、`type`、`press`、`scroll`
- `screenshot` 落盘 PNG

**验收**
1. `agent-browser open https://example.com` 后 `title` 返回 `Example Domain`
2. 在本地静态表单页 `tests/fixtures/form.html` 上：填入 name/email → 点击按钮 → 页面显示的返回值与预期一致（脚本断言，退出码 0）
3. 关掉内核进程后下一条命令能自动重启内核并成功（崩溃恢复）
4. 连续 20 次 `open example.com` 无端口泄漏、无进程堆积（`tasklist` 计数稳定）

### S2 · Snapshot 引擎（2 天）

- 注入脚本（`addScriptToEvaluateOnNewDocument`）：MutationObserver 维护 ref 表
- 元素筛选：可交互标签/role/`contenteditable`/`cursor:pointer`；可见性判定（bbox 非零 + 非 `visibility:hidden` + 非 `display:none`）
- 每个元素产出：`ref`、`role`、`name`、`value`、状态位、稳定选择器候选链
- 输出两种格式：紧凑文本（LLM 用）、JSON（程序用）
- 差分：动作后只回传变化部分；无变化明确回 `unchanged`

**验收**
1. 5 个基准站点（example.com / news.ycombinator.com / wikipedia 首页 / bing 搜索页 / github 登录页）上，快照文本 token 数（按 chars/4 估算）≤ 原始 DOM `documentElement.outerHTML` 的 **15%**
2. 人工标注的"必须出现"元素召回率 **≥ 95%**（每站点 ≥ 10 个标注，脚本比对）
3. 同一页面连续两次 snapshot，ref 与元素一一对应（映射稳定，不漂移）
4. 页面 SPA 路由切换后，旧 ref 失效并给出明确错误，不误点

### S3 · 多 Space + 登录态（1.5 天）

- Space 生命周期：`space new / list / close`
- 并发调度：3 个 Space 同时跑任务，端口/进程互不干扰
- Cookie 导入：
  - 读 Chrome/Edge `Local State` + `Cookies` sqlite
  - v10/v11 老格式 + v20 AES-GCM 解密（DPAPI 取 key）
  - 实测 Chrome 127+ app-bound encryption 是否可解，不可解则实现 Plan B（引导在自有 Space 登录一次并持久化）
- 导出/导入 Space 之间的 cookie（便于复用登录态）

**验收**
1. 3 个 Space 并行访问同一站点，各自 cookie 独立（脚本写入标记 cookie 后交叉校验，100% 不串）
2. `space list` 显示进程 PID/端口/标签数/运行时长
3. 登录态导入：能成功读取并注入 **≥ 1 个真实站点**的登录 cookie，页面进入已登录状态（用本地可控站点做确定断言）
4. 内存：3 Space 空闲常驻 < 2.5 GB

### S4 · 对 agent 的接口（1.5 天）

- MCP server：以下工具全部可用
  `open` `snapshot` `click` `type` `press` `scroll` `wait_for` `screenshot` `evaluate` `tabs` `spaces` `cdp_raw`
- CLI 与 MCP 共用同一底座，参数/返回一致
- 生成 skill：`~/.claude/skills/agent-browser/SKILL.md` + Alma 技能目录
- 安全闸门：域名 allowlist、危险动作（submit/pay/delete）需 `--approve` 或 GUI 确认

**验收**
1. `agent-browser mcp --list` 输出 12 个工具，schema 合法（`jsonschema` 校验）
2. 用 MCP 客户端跑通一个真实任务：抓 HN 首页前 10 条标题并按序输出，与浏览器人工核对一致
3. 未在 allowlist 的域名被拒（退出码非 0 + 明确错误信息）
4. skill 装好后，agent 无需额外提示即可按 SKILL.md 完成任务（一次成功率 100%，3/3 次）

### S5 · GUI 壳（2 天）

- tauri 2 窗口：左 Space 列表、中画面、右事件日志
- 画面：CDP `Page.startScreencast` → JPEG 帧 → canvas，目标 ≥ 10 fps
- 人工接管：键盘/鼠标转发回 Space
- 审批弹窗：危险动作阻塞等待人工确认（超时默认拒绝）

**验收**
1. 窗口内画面延迟 < 500 ms（同一页面截图对比）
2. 在 GUI 里手动输入能到达页面（表单输入验证）
3. 审批弹窗出现时 agent 调用阻塞，拒绝后返回明确错误码
4. 关闭窗口不杀 Space 进程，重开可恢复视图

### S6 · 打磨与最终验收（1 天）

- 性能：冷启动、动作往返、snapshot 耗时全部打点
- 稳定性：100 次连续任务（含失败注入）无进程泄漏
- 可观测性：结构化日志、`agent-browser doctor` 自检
- 文档：README + `docs/protocol.md`（工具契约）+ 故障排查

**最终验收判据**
| 指标 | 门槛 |
|------|------|
| P95 动作往返 | < 800 ms（本地站点） |
| snapshot P95 | < 400 ms（中等页面） |
| 冷启动到可 open | < 3 s |
| 100 次任务稳定性 | 成功率 ≥ 98%，无僵尸进程 |
| 单 Space 内存 | < 800 MB |
| `cargo clippy` | 无 warning |

---

## 3. 已知风险与对策

| 风险 | 影响 | 对策 |
|------|------|------|
| Chrome 127+ app-bound encryption | Cookie 导不出来 | S3 先实测；失败走 Plan B（自有 Space 内登录一次） |
| CDP 行为随内核版本漂移 | 动作失效 | 锁定内核版本并在 `kernel/` 记录；`doctor` 检测版本不匹配 |
| 头部网站反自动化 | 被识别 | 真实 profile、非 headless、`--disable-blink-features=AutomationControlled`、`navigator.webdriver` 处理 |
| 多进程内存占用 | 爆内存 | 空闲 Space 自动回收（可配置 TTL） |
| `chromiumoxide` 维护状态 | 卡住 | 预留自写 WS 客户端接口，`CdpConn` trait 抽象 |

## 4. 工作方式

1. 一期一提交，`git` 记录可回溯
2. 每期完成后立即跑该期验收脚本，**结果落 `reports/S<n>.md`**
3. 验收不过不进下一期，先修
4. 全部 S0-S6 通过后 → 打磨轮（性能/体验/边界）→ 二次验收
