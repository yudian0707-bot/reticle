# reticle 维护 / 升级 / 维修计划

> 每天自动巡检一次（Alma cron `reticle 日检`，每天 09:30 Asia/Shanghai，isolated 模式），
> 每月 1 日 10:00 跑 `reticle 月检`（cron `1ace3f8b`），每周日 10:00 跑 `reticle Canary 周检`（cron `bc922a08`）。
> 结果写 `~/.config/alma/reticle-maint/last-report.md` 与 `reports/canary-history.jsonl`，并更新 `state.json`。
> 本文件是巡检的「检查项清单」；状态文件在 `~/.config/alma/reticle-maint/state.json`。

## 1. 三类事项总览

| 类别 | 做什么 | 频率 |
|---|---|---|
| **日常维护** | CI 绿不绿、版本号/tag/Release 是否一致、stress 套件还过不过、release 资产 hash 对得上 SHA256SUMS、.22 构建机磁盘/内核可用 | 每天（自动） |
| **版本升级** | Cargo 依赖更新（cargo update 看 diff）、Chrome 版本变化（宿主 159 → 新版）、Chromium 内核是否该重编、版本号 bump 规则 | 每天看一次；升级动作按月/按需 |
| **故障维修** | CI 红 / 安装包装不上 / 内核起不来 / 回归失败 → 建 issue、修、补回归用例 | 发现即做 |

## 2. 每天执行清单（cron 每次照这个跑）

> 旧称「每周执行清单」；2026-12-21 起节奏改为每天，内容不变。

### A. 日常维护（只读检查）
1. `git -C D:\本地项目\agent-browser status --short` 有未提交改动 → 记 ⚠️（可能是上次改到一半）。
2. `git log --oneline -5` + `git tag -l`：最新 commit 是否都有 tag；`Cargo.toml` 的 version 与最新 tag 是否一致（不一致记 ⚠️）。
3. `gh run list --limit 3`：最新 CI 是否 `success`；失败 → 看 `gh run view <id> --log-failed` 抓首条 error，写进报告并建 issue。
4. `gh release view vX --json assets`：资产 **7** 个齐不齐（zip / setup / setup-lite / reticle.exe / **reticle-gui.exe** / install.ps1 / SHA256SUMS.txt），
   本地 `dist/` 三个包 `sha256sum` 是否与 `SHA256SUMS.txt` 一致；不一致记 ⚠️。
5. 跑 `cargo test --workspace`（快，10s）+ `cargo clippy --workspace --all-targets -- -D warnings`：
   有失败 → 记 FAIL；**stress.sh 不每天全跑**（要 Chrome 窗口、70s），改为每月或发版前跑（见 §4）。
6. `reticle doctor` 与 `reticle --version`：本机 PATH 里的 exe 还能跑、版本号对。
7. 宿主 Chrome 版本：读 `C:\Program Files\Google\Chrome\Application\` 目录名（不要跑 `chrome.exe --version`）；
   与 `state.json` 里 `host_chrome` 不同 → 记「宿主 Chrome 变了，下月做兼容冒烟」。
8. 构建机（`<build-user>@<build-host>`，见 §环境变量）：`ssh "$RETICLE_BUILD_USER@$RETICLE_BUILD_HOST" "powershell -Command \"[math]::Round((Get-PSDrive C).Free/1GB,1)\""`；
   < 60GB 空闲 → ⚠️（重编内核前要清盘）；`C:\chromium\src\out\slim\chrome.exe` 是否还在。

### B. 版本升级（只读 + 记录，不动手升级）
9. `cargo update --dry-run 2>&1 | grep -E "Updating|Adding" | wc -l`（或 `cargo update -p ... --dry-run`）：
   记录「可更新依赖数」；每天变化不大就只记数字，数量骤增（>10）才写进报告。
10. 宿主 Chrome 版本号 vs `docs/build-chromium.md` 里记录的内核版本（162）：相差 ≥2 个大版本 → 建议「排期重编内核」。
11. 检查 `dist/` 是否有比 `Cargo.toml` 版本新的安装包（说明发了包没 bump 版本）→ ⚠️。

### C. 故障维修（只在有异常时）
12. CI 红：`gh run view <id> --log-failed` → 抓第一段 `error[E...]` / `error:` → 写报告 → `gh issue create`（带模板）。
13. 有用户 issue 未回（`gh issue list --state open --limit 5`）→ 列标题 + 建议回复（不自动回）。
14. 回归：把 A.5 失败或 B.10 的「需要重编」写进 `state.json` 的 `pending_actions`，下次巡检继续提醒直到处理。

## 3. 异常处理流程

```
发现异常
 ├─ 轻微（文档/版本号/警告）→ 写进报告「建议」，不建 issue
 ├─ 中（CI 红、stress 失败、hash 不符）→ 建 issue（label: bug）+ 报告置顶
 ├─ 重（安装包装不上、内核起不来、发布资产缺失）→ 报告置顶 ⚠️ + 立即在 thread 里说
 └─ 任何自动修复前：先备份（git stash / 记 sha），改完必须 `cargo test` 过
```
- 巡检**不改代码**（只读 + 写状态文件 + 建 issue）；要修的话，在报告里列成「待办」。
- 同一条 ⚠️ 连续 3 天没处理 → 报告里标 `🔴 逾期`。

## 4. 周期任务节奏

| 频率 | 内容 | 谁 |
|---|---|---|
| 每天 09:30 | 上面 A+B（只读巡检）+ 报告 + state | cron `reticle 日检` |
| 每月 1 号（或手动） | `cargo update` + 重跑 CI + 若宿主 Chrome 变了跑一次 stress.sh | 我手动 |
| 发版前 | 全量：cargo test + clippy + stress.sh 93 条 + 安装包装/卸 + 冒烟 | 我手动 |
| 每季度 | 评估是否重编 Chromium 内核（`docs/build-chromium.md`） | 我 + 你拍板 |

## 5. 升级维护原则

- **发出去不改**：tag 打上、Release 上传后不再覆盖资产；要改就发下一个 patch 版本。
- **每次修复必带一条 stress 断言**：这次 allowlist 落点回归就是这么漏掉的。
- **契约优先**：`docs/protocol.md` 是唯一契约；改 CLI flag / `--json` shape / MCP 工具 schema 必须同步改 doc + 测试。
- **内核双轨**：宿主 Chrome 变了先跑 `stress.sh` 看兼容；不兼容再动 `reticle-core::cdp`。
- **技术债**：`agent/mod.rs` 里与 `cmd.rs` 重复的旧 `guard_after` 路径（待删）、`docs/ref-egolite.md` 800 行调研挪 `docs/notes/`。


## 6. 月度 / 季度执行清单

> 日检只读；下面这些「要动东西」的检查按节奏手动或由月检 cron 做。
> 「做什么」按 `docs/ROADMAP.md` 排期，本文件只描述检查项。

### 月度（每月 1 号）

1. 先按 §9（cron `reticle 月检`）跑现行清单：`cargo audit` / 双二进制与安装器 / 四目录行数 / 文档同步。
2. `cargo update --dry-run` 记录可更新数；`cargo tree -d` 记录重复版本（跟随 tauri 上游，不强拆）。
3. 依赖升级只做「patch 级 + CI 绿」；minor 单独开分支并跑 `tests/stress.sh`。
4. 宿主 Chrome 目录名 vs 内核版本（`docs/build-chromium.md`）：差 ≥2 个大版本 → 写 `state.json.pending_actions`「重编内核」。
5. 写 `reports/maint/monthly-YYYY-MM.md`：可更新数、重复依赖、Chrome/内核版本、建议动作。

### 季度

1. 按 `docs/build-chromium.md` §0 的触发条件评估是否重编内核。
2. 复查 `docs/ROADMAP.md` §3 观望清单的「重新评估触发条件」是否已满足。
3. 跑一次干净机器安装包全流程：装 → 用自带内核开 example.com → 卸。

## 7. 维修手册（症状 → 处理）

| 症状 | 先查 | 处理 |
|---|---|---|
| CI 红 | `gh run view <id> --log-failed` 第一段 error | 本地复现 → 修 → 补一条 stress 断言 |
| Release 资产缺失 / hash 不符 | `gh release view --json assets` + `dist/SHA256SUMS.txt` | 重新上传缺的资产，不覆盖同版本其它资产 |
| 安装包报 14001 | `kernel\` 里是否缺 `*.manifest` | 见 `docs/build-chromium.md` §8 |
| `Sandbox cannot access executable` | `kernel\` 的 `S-1-15-2-1` ACL | `icacls kernel /grant *S-1-15-2-1:(OI)(CI)(RX) /T /Q` |
| 内核起不来（exit 3） | `reticle doctor`、端口占用、profile 锁 | `space close --purge` 重开；或换 `--space` 换端口段 |
| `space reap` 杀错 attach 的浏览器 | `spaces\<name>.json` 的 `mode` 是否 `attached` | 0.5.0 起 attached 一律 `skip_attached`、不杀；若见 attached 被杀，核对版本并看 `space reap --once` 输出 |
| MCP 宿主里工具连不上 | `claude mcp list` / `reticle mcp --list` | 用绝对 exe 路径重配，宿主重启后再生效 |
| 巡检连续 ⚠️ | `state.json.pending_actions` | 连续 3 天未处理标 🔴，按 ROADMAP 排期 |

## 8. 相关文档

- `docs/ROADMAP.md` —— 升级路线（0.4.0 / 0.5.0 / 观望项 / 发布门禁）
- `docs/build-chromium.md` —— 自编内核配方与验收（本文件 §2 B.10 引用）
- `docs/protocol.md` —— CLI / MCP 契约（改行为必须同步）

## 9. 月度清单（cron `reticle 月检`，每月 1 日 10:00）

1. `cargo audit`（RustSec）复查：记录漏洞数与新 ID；`cargo audit --json` 落 `reports/maint/`。
2. 双二进制与安装器：`target/release/reticle.exe`、`target/release/reticle-gui.exe` 的版本 / SHA256；
   `installer/reticle.iss`、`install.ps1`、`dist/install.ps1` 三处是否同步（GUI 资产 + PATH 旧副本处理）。
3. 五大目录源码行数健康度：`crates/reticle-cli/src/cli`、`crates/reticle-core/src/action`、
   `crates/reticle-core/src/agent/cmd`、`crates/reticle-cli/src/mcp`、`crates/reticle-gui/src` 下所有非测试 `.rs` 必须 ≤600 行；列出超限文件。
4. 文档同步：`docs/MAINTENANCE.md`、`docs/ROADMAP.md`、`skills/reticle/SKILL.md` 与当前版本 / 工作流是否一致，列出过时段落。
5. 报告写 `reports/maint/YYYY-MM.md`；仅 P0/P1 用 ⚠️ 追加 `state.json.pending_actions`。

## 10. Canary 周检（cron `reticle Canary 周检`，每周日 10:00，isolated / 15m）

```bash
CANARY_TIMEOUT=20 bash scripts/canary.sh          # 15 个真实站点：open → snapshot → scroll → observe
PYTHONIOENCODING=utf-8 python scripts/canary-record.py
```

- 汇总逐行追加到 `reports/canary-history.jsonl`（UTF-8）：`ts` / `version` / `passed` / `total` /
  `p95_open_ms` / `p95_snapshot_ms` / `failed_sites` / `warnings`。
- 告警阈值：**≥2 站点失败**，或 `open` / `snapshot` 的 p95 比历史基线均值退化 **>35%**；
  触发时脚本自动向 `~/.config/alma/reticle-maint/state.json` 的 `pending_actions` 追加带 `⚠️` 的条目。
- 只读检测 + 记账，不改代码、不发打扰消息。

## 11. 双远端发版铁律（先 550D Gitea → 再 GitHub）

> 用户长期硬要求：**「需要去本地 550D 电脑的 git 仓库更新，然后再在 GitHub 上更新。」**

| 远端 | URL | 角色 |
|---|---|---|
| `origin` | `http://192.168.3.231:3000/yudia/reticle.git` | **550D Gitea**（private）—— 先推这里，含 Release 与附件 |
| `github` | `https://github.com/yudian0707-bot/reticle.git` | GitHub —— 在上一步全部成功后推 `main` + `--tags` |

- 统一入口：`scripts\publish-remotes.ps1`（纯 ASCII、PS 5.1；`git credential fill` 内存取凭证，不落盘不回显；永不 `--force`）。
  - 日常同步：`powershell -NoProfile -ExecutionPolicy Bypass -File scripts\publish-remotes.ps1`
  - 发版同步：`... publish-remotes.ps1 -Version 0.8.0 -WithGiteaRelease`（推 origin → 建/更新 Gitea Release 并上传 `dist\` 7 资产 → 推 github → 核验 `origin/main == github/main` 且两端 tags 逐行一致）
  - 可选：`-SkipGithub`（只推 550D）、`-Title "..."`（Release 标题，默认 `reticle <Version>`）。
- Gitea Release 正文取 `docs/releases/v<Version>.md`（缺失时回退 CHANGELOG 对应章节）；同名附件重复运行会先删后传。
- `gh` 的默认仓库已 `gh repo set-default yudian0707-bot/reticle` 固定指向 GitHub；**裸 `gh release …` 永远指 GitHub，550D 的 Release 只走脚本 / Gitea API**。
- 巡检：日检 / 周检必须核对 `origin/main` 与 `github/main` 同 SHA、两端 `--tags` 一致，且不得把 `origin` 误当 GitHub。

## 官方 MCP conformance（0.2.0）复跑

```bash
bash scripts/conformance.sh            # 默认 8899，结果写 reports/conformance-latest.txt
CONF_PORT=8900 bash scripts/conformance.sh
```

等价手工命令（带夹具与 `--force`）：

```bash
RETICLE_MCP_TEST_FIXTURES=1 reticle mcp --http --port 8899 &
npx -y @modelcontextprotocol/conformance@0.2.0 server   --url http://127.0.0.1:8899/mcp --spec-version 2026-07-28 --force
```

## 12. 0.11.0 Lite-First 构建与引擎按需安装

- **引擎按需装**（Lite 安装包不再内置 403 MB 内核）：
  - `reticle engine install chromium [--version stable|140.x] [--url <zip|path>]` → `<root>/engines/chromium/`（Chrome for Testing 官方 zip；icacls 授 AppContainer `*S-1-15-2-1:(OI)(CI)(RX)`；写 `version.txt`；暂存 `--version` 验收 → 原子替换）；`reticle engine remove chromium --yes` 只卸自装引擎、永不碰系统 Chrome/Edge。
  - 探测优先级：`<root>/engines/chromium/chrome.exe`（及 `chrome-win64/chrome.exe`）→ 系统 Chrome → Edge。
  - `reticle engine install|remove obscura` 原样保留。
- **构建顺序（GUI 必须单独构建，否则 workspace 特性合并会把 SQLite 拉回 GUI）**：
  1. `cargo build --release -p reticle-cli`（生产 CLI；默认 features，无 conformance 夹具、无 test-tools 二进制）
  2. `cargo build --release -p reticle-gui`（`reticle-core` default-features=false → 0 rusqlite / 0 C SQLite）
  3. `powershell -File scripts/build-portable-zip.ps1` → 默认 **Lite zip（~10 MB）**：reticle.exe + reticle-gui.exe + SKILL.md + 文本 README/LICENSE/CHANGELOG；`-BundleKernel <dir>` 才出旧式 full（带 kernel/docs/assets）。
  4. `powershell -File installer/build.ps1` → 默认 **Lite 安装包** `dist\reticle-setup-<ver>.exe`；`-BundleKernel <dir>` → `-full`（`/DBUNDLE_KERNEL=1`）。
- **门禁**：`bash tests/gate.sh` 现在自动构建**测试用** release 二进制：`cargo build --release -p reticle-cli --features mcp-conformance,test-tools`（= 带 conformance 夹具的 `reticle.exe` + `reticle-testserver.exe` + `reticle-bench.exe`）与 `cargo build --release -p reticle-gui`；`GATE_NO_BUILD=1` 可跳过构建。**发版二进制绝不能用带 features 的构建产物**（按上面第 1 步单独编）。
- **Feature 矩阵**：默认 / `reticle-core --no-default-features`（无 cookies）/ `reticle-cli --features mcp-conformance,test-tools`；`cargo tree -p reticle-gui | grep rusqlite` 必须为空，`cargo tree | grep reqwest` 必须为空。
- **旧 API 已删**：`/open`、`/title`、`/url`（S0 遗留，空 Policy 会绕过 allowlist/SSRF）——一律走 `/cmd/{op}`。
