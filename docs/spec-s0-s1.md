# S0 + S1 施工规格（开发用）

> 本文件是给实现者的硬规格。与 `PLAN.md` 冲突时以 `PLAN.md` 的验收判据为准。

## 目录结构（crate 布局）

```
D:\本地项目\agent-browser\
  Cargo.toml                # workspace
  crates/
    ab-core/                # 内核 + CDP + Space + snapshot + 动作
      src/
        lib.rs
        cdp/
          mod.rs            # CdpConn: 自写 CDP 客户端
          transport.rs      # tokio-tungstenite 连接 + id 关联
          protocol.rs       # 需要的方法 typed 包装 / Value 透传
        kernel/
          mod.rs            # 内核探测、启动、端口分配、崩溃重启
          detect.rs         # 找 Chrome/Edge、读版本
        space/
          mod.rs            # Space 结构、生命周期
        snapshot/
          mod.rs            # 注入脚本 + 裁剪 + ref 表
          injected.js       # 注入到页面的 JS（include_str!）
        action/
          mod.rs            # click/type/press/scroll/wait
  crates/ab-api/         # axum 服务（S1 起只要 open/title/url/health）
  crates/ab-cli/         # clap CLI，二进制名 agent-browser
  tests/fixtures/form.html
  reports/
```

**为什么自写 CDP 客户端**：`chromiumoxide` 等 crate 会随 CDP 定义漂移，而我们只需要 ~15 个方法。用 `tokio-tungstenite` + `serde_json::Value` 自写，约 300 行，零版本风险。

## CLI 契约（S0/S1）

```
agent-browser --version
agent-browser serve [--port 8787] [--token <t>]
agent-browser doctor
agent-browser open <url> [--space default] [--json]
agent-browser title [--space default]
agent-browser url   [--space default]
agent-browser snapshot [--space default] [--format text|json]
agent-browser click <ref|selector> [--space default]
agent-browser type <ref|selector> <text> [--space default]
agent-browser press <Key> [--space default]
agent-browser scroll <up|down|top|bottom|N> [--space default]
agent-browser screenshot [--space default] [-o path.png]
```

- 所有命令默认输出人类可读；`--json` 输出单行 JSON 到 stdout
- 失败退出码：1 通用错误，2 参数错误，3 内核不可用，4 元素未找到
- 内核进程必须**独立于 CLI 进程存活**（CLI 退出后浏览器继续跑），因此 Space 的进程信息落盘到 `%LOCALAPPDATA%\agent-browser\spaces\<name>.json`

## 内核启动参数（固定）

```
--remote-debugging-port=<port>          # 从 9222 起找空闲
--user-data-dir=<LOCALAPPDATA>\agent-browser\profiles\<space>
--no-first-run --no-default-browser-check
--disable-blink-features=AutomationControlled
--disable-features=Translate,OptimizationHints
--restore-last-session=false
--window-size=1280,900
```
- 不用 `--headless`（S1 阶段要能看到窗口便于人工接管；后续可配置）
- 探测顺序：`%ProgramFiles%\Google\Chrome\Application\chrome.exe` → `%ProgramFiles(x86)%\Microsoft\Edge\Application\msedge.exe`；版本用 `--version` 解析，记进日志

## 连接流程

1. `GET http://127.0.0.1:<port>/json/version` → `webSocketDebuggerUrl`（重试 40 次 / 每次 250ms）
2. 连 browser WS；`Target.getTargets` 找到 `type=="page"` 的 target，或用 `Target.createTarget`
3. 对该 target `Target.attachToTarget {flatten:true}` → 拿 `sessionId`
4. 之后所有页面级命令带 `sessionId`
5. `Page.enable`、`Runtime.enable`、`DOM.enable`

## Snapshot 输出格式（S2 会扩展，S1 先简单版）

文本格式：

```
# Example Domain
url: https://example.com/
[1] link "More information..." -> https://www.iana.org/domains/example
[2] heading "Example Domain"
```

JSON 格式：`{"url":..,"title":..,"refs":[{"ref":1,"role":"link","name":"..","href":"..","sel":".."}],"text":".."}`

## S1 验收脚本（必须自己跑通并落 reports/S1.md）

`tests/fixtures/form.html`：含 name/email 两个 input、一个 button，点击后把 `#out` 文本设为 `submitted:<name>:<email>`。

脚本 `scripts/accept-s1.ps1`（或 .sh）逐条断言：

1. `open https://example.com` → `title` 含 `Example Domain`
2. `open file:///<abs>/tests/fixtures/form.html` → snapshot 里能拿到两个 input 的 ref
3. `type <ref> "alma"` / `type <ref2> "a@b.c"` / `click <btnRef>` → `evaluate` 或 snapshot 文本含 `submitted:alma:a@b.c`
4. 杀掉内核进程 → 再执行 `title` → 自动重启并成功
5. 连续 20 次 open，`tasklist` 里对应 chrome 进程数不增长

## 约束

- 所有网络监听只绑 `127.0.0.1`
- 不得写入用户真实 Chrome profile 目录
- 日志：`tracing` → 控制台 + `%LOCALAPPDATA%\agent-browser\logs\`
- 代码注释与文档用中文，标识符英文
- 提交前 `cargo fmt` + `cargo clippy -- -D warnings` 必须干净
