# agent-browser 维护 / 升级 / 维修计划

> 每周自动巡检一次（Alma cron `agent-browser 周检`，周一 09:30 Asia/Shanghai，isolated 模式），
> 结果写 `~/.config/alma/agent-browser-maint/last-report.md` 并更新 `state.json`。
> 本文件是巡检的「检查项清单」；状态文件在 `~/.config/alma/agent-browser-maint/state.json`。

## 1. 三类事项总览

| 类别 | 做什么 | 频率 |
|---|---|---|
| **日常维护** | CI 绿不绿、版本号/tag/Release 是否一致、stress 套件还过不过、release 资产 hash 对得上 SHA256SUMS、.22 构建机磁盘/内核可用 | 每周（自动） |
| **版本升级** | Cargo 依赖更新（cargo update 看 diff）、Chrome 版本变化（宿主 159 → 新版）、Chromium 内核是否该重编、版本号 bump 规则 | 每周看一次；升级动作按月/按需 |
| **故障维修** | CI 红 / 安装包装不上 / 内核起不来 / 回归失败 → 建 issue、修、补回归用例 | 发现即做 |

## 2. 每周执行清单（cron 每次照这个跑）

### A. 日常维护（只读检查）
1. `git -C D:\本地项目\agent-browser status --short` 有未提交改动 → 记 ⚠️（可能是上次改到一半）。
2. `git log --oneline -5` + `git tag -l`：最新 commit 是否都有 tag；`Cargo.toml` 的 version 与最新 tag 是否一致（不一致记 ⚠️）。
3. `gh run list --limit 3`：最新 CI 是否 `success`；失败 → 看 `gh run view <id> --log-failed` 抓首条 error，写进报告并建 issue。
4. `gh release view vX --json assets`：资产 6 个齐不齐（zip / setup / setup-lite / exe / install.ps1 / SHA256SUMS.txt），
   本地 `dist/` 三个包 `sha256sum` 是否与 `SHA256SUMS.txt` 一致；不一致记 ⚠️。
5. 跑 `cargo test --workspace`（快，10s）+ `cargo clippy --workspace --all-targets -- -D warnings`：
   有失败 → 记 FAIL；**stress.sh 不每周全跑**（要 Chrome 窗口、70s），改为每月或发版前跑（见 §4）。
6. `agent-browser doctor` 与 `agent-browser --version`：本机 PATH 里的 exe 还能跑、版本号对。
7. 宿主 Chrome 版本：读 `C:\Program Files\Google\Chrome\Application\` 目录名（不要跑 `chrome.exe --version`）；
   与 `state.json` 里 `host_chrome` 不同 → 记「宿主 Chrome 变了，下月做兼容冒烟」。
8. `.22` 构建机：`ssh yudia@192.168.3.22 "powershell -Command \"[math]::Round((Get-PSDrive C).Free/1GB,1)\""`；
   < 60GB 空闲 → ⚠️（重编内核前要清盘）；`C:\chromium\src\out\slim\chrome.exe` 是否还在。

### B. 版本升级（只读 + 记录，不动手升级）
9. `cargo update --dry-run 2>&1 | grep -E "Updating|Adding" | wc -l`（或 `cargo update -p ... --dry-run`）：
   记录「可更新依赖数」；每周变化不大就只记数字，数量骤增（>10）才写进报告。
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
- 同一条 ⚠️ 连续 3 周没处理 → 报告里标 `🔴 逾期`。

## 4. 周期任务节奏

| 频率 | 内容 | 谁 |
|---|---|---|
| 每周一 09:30 | 上面 A+B（只读巡检）+ 报告 + state | cron `agent-browser 周检` |
| 每月 1 号（或手动） | `cargo update` + 重跑 CI + 若宿主 Chrome 变了跑一次 stress.sh | 我手动 |
| 发版前 | 全量：cargo test + clippy + stress.sh 85 条 + 安装包装/卸 + 冒烟 | 我手动 |
| 每季度 | 评估是否重编 Chromium 内核（`docs/build-chromium.md`） | 我 + 你拍板 |

## 5. 升级维护原则

- **发出去不改**：tag 打上、Release 上传后不再覆盖资产；要改就发下一个 patch 版本。
- **每次修复必带一条 stress 断言**：这次 allowlist 落点回归就是这么漏掉的。
- **契约优先**：`docs/protocol.md` 是唯一契约；改 CLI flag / `--json` shape / MCP 工具 schema 必须同步改 doc + 测试。
- **内核双轨**：宿主 Chrome 变了先跑 `stress.sh` 看兼容；不兼容再动 `ab-core::cdp`。
- **技术债**：`agent/mod.rs` 里与 `cmd.rs` 重复的旧 `guard_after` 路径（待删）、`docs/ref-egolite.md` 800 行调研挪 `docs/notes/`。
