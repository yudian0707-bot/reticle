# 并入主树后的整体回归（收官复验）

- 日期：2026-12-16
- 验收基准树：`D:\本地项目\agent-browser`（main，HEAD `a89860f`，由 dev 分支 fast-forward 并入）
- 目标机：`user@192.0.2.22`（Windows 10 19045）
  - 部署根：`C:\Users\worker\projects\agent-browser`（**主部署根**，不是 dev 根）
  - 数据根：默认 `C:\Users\worker\AppData\Local\agent-browser`（主树部署**不生成** `ab-env.cmd`）
  - 验收端口：18095–18099 / GUI 18105（dev 树用 18195–18199 / 18205，两棵树互不重叠）
- 二进制：`agent-browser.exe` SHA-256 前 16 位 `41e680120a3a86af`（本机与 .22 远端哈希一致）
- 主机侧门禁：`cargo fmt --all --check` 干净、`cargo clippy --all-targets` 零 warning、
  `cargo test --release` **27 passed**

**结论：主树 `bash scripts/accept-22.sh s1…s6` 六档全部 `EXITCODE=0`，PLAN 全部里程碑的验收判据
在验收基准树（主树 → 主部署根 → 默认数据根）上复现通过。** 过程中发现并修掉 3 处问题，
其中一处（`dev-env.sh` 劫持部署根）若不修，主树验收会实际跑在 dev 环境上——已修在并入时点。

---

## 1. 并入方式与并入前修掉的一处隐患

**并入方式**：`git merge --ff-only dev`，main 从 `e1c8ecc` 快进到 `09b74ac`，
再快进到 `a89860f`。没有 rebase、没有改写历史、没有合并提交——线性历史保持。

**隐患与修法**（并入过程中发现，先修再并，commit `a89860f`）：

`scripts/dev-env.sh` 是隔离改造时加的 dev 树默认值（部署根、数据根、验收端口），
文件头的原意是「只存在于 dev worktree，不会进主树」。但它作为普通文件被提交了，
fast-forward 后自然出现在主树里；而 `accept-22.sh` / `deploy-22.sh` 是**只要文件
存在就 source**。后果：在主树跑 `accept-22.sh s3`，`REMOTE` 会被悄悄改成
`agent-browser-dev`、`AGENT_BROWSER_HOME` 会被改成 `ab-dev-home`、端口改成 18199
——主树作为「验收基准」就名不副实了，而且表面上一切正常（跑的还是同一份代码）。

修法：把「是否启用隔离默认值」的判断从「文件是否存在」改成「**工作树目录名是否以
`-dev` 结尾**」：

```bash
case "$(basename "$ROOT")" in
  *-dev)
    if [ -f "$ROOT/scripts/dev-env.sh" ]; then . "$ROOT/scripts/dev-env.sh"; fi
    ;;
esac
```

目录名是跟着 worktree 走的事实，不依赖调用者记得设环境变量（漏设变量正是这套隔离
机制最初踩过的坑）。验证：dev 树 `basename` = `agent-browser-dev` → 生效；
主树 `basename` = `agent-browser` → 不生效。主树部署后远端 `scripts\ab-env.cmd`
确认**不存在**（`ENV-ABSENT`），验收走默认数据根与 18095–18099 端口。

## 2. 主树全量回归（S1→S6）

命令：`SKIP_DEPLOY=1 bash scripts/accept-22.sh <档>`（部署根 `C:\Users\worker\projects\agent-browser`，
数据根默认，schtasks /IT 交互会话）。

第一轮结果：

| 档位 | 结果 | 说明 |
|------|------|------|
| S1 | `EXITCODE=0`，5/5 | 判据 5：基线 9→26（Edge 渲染器起停），主进程 pid 10468 恒定，残留 CLI 0→0 |
| S2 | **`EXITCODE=1`**，判据 2 FAIL | github 只采到 3 个可交互元素（正常 15–20），召回 0/12 |
| S3 | `EXITCODE=0`，4/4 | |
| S4 | `EXITCODE=0`，4 条 + 2 附加 | |
| S5 | `EXITCODE=0`，4 条 + 附加 | 帧延迟 p50 49 / p95 79 ms；重开同一 pid 19812 |
| S6 | `EXITCODE=0`，六项指标 + 2 判据 | 冷启动 1577/1333/1458 ms；动作 P95 169 ms；snapshot P95 12 ms；101/101；单 Space 482.5 MB |

### S2 失败根因（不是引擎回归）

同一条判据的细节：`github: 命中 0/12 = 0.0%`，**页面可交互元素只有 3 个**，
而判据 1 在同一轮里对 github 采到的是 `refs=15`（正常）。也就是说判据 2 那次
`open` 拿到的是**还没渲染出主体结构的页面**——判据 1 刚连续跑完 5 个站点，
判据 2 立刻重开 github，撞上了页面自身未稳定的窗口。

直接探测证实（临时探测脚本，未随仓库提交）：

```
RUN1: refs=15 nodes=20   link:Skip to content | textbox:Username or email address | textbox:Password | …
RUN2: refs=15 nodes=20   （同上）
RUN3: refs=15 nodes=20   （同上）
```

连续快速加载时偶见 `refs=12`（少一组重复的元素），再开即恢复 15。**DOM 与快照内容
都是对的，只是采早了**，引擎没有漏采。

### 修法（改的是验收脚本的采集时机，断言不放宽）

`accept-s2.ps1` 的 `Get-PageSnapshot` 增加可选的重采门槛：

```powershell
param([string]$Url, [int]$MinRefs = 0, [int]$Retries = 0, [int]$RetryDelayMs = 1500)
```

判据 2 调用时传 `-MinRefs <标注条数> -Retries 2`：采到的 refs 少于标注条数
（页面还没装下它该有的元素）就等 1.5 s 重开重采，最多 2 次；仍不足则照常 FAIL。
**召回率断言、10 条下限、精确名匹配全部保持原样**，只是不再把「页面还没渲染完」
当成引擎缺陷。重试发生时会在日志里打印 `[retry] …`，不会被悄悄吞掉。

门槛只在**标注数 ≥ 10** 的站点启用：`example.com` 这类整页只有 1 个可交互元素的
豁免页，refs 小于标注数是常态（首版没加这个判断，日志里出现过对 example.com
的两次无意义重试——已修）。

### 环境对照（为什么这次结果才是「主树基准」）

| 项 | dev 树（隔离，上一轮） | 主树（本轮，验收基准） |
|----|----------------------|----------------------|
| 工作树 | `D:\本地项目\agent-browser-dev`（branch dev） | `D:\本地项目\agent-browser`（main） |
| .22 部署根 | `C:\Users\worker\projects\agent-browser-dev` | `C:\Users\worker\projects\agent-browser` |
| 数据根 | `C:\Users\worker\ab-dev-home`（`ab-env.cmd` 注入） | `C:\Users\worker\AppData\Local\agent-browser`（默认，无 `ab-env.cmd`） |
| 验收端口 | 18195–18199 / GUI 18205 | **18095–18099 / GUI 18105** |
| 计划任务名 | `AB_ACCEPT*_D<cksum>`（带部署根指纹） | `AB_ACCEPT*`（原名） |
| 二进制 | `e196ca7078744fa7` | `41e680120a3a86af`（同源重建，`dev-env.sh` 守卫后） |

两套环境完全隔离：Space 名、profile、锁、状态文件、端口、计划任务都不重叠，
所以可以在同一台机器上并存；本轮主树验收期间 dev 树没有运行。

## 3. 修正后复验与一致性

**最终轮**（S2 重试门槛修正后，`scripts/accept-s2.ps1` 为本轮最终版；同一二进制 `41e680120a3a86af`）：

| 档位 | 结果 | 关键实数 |
|------|------|----------|
| S1 | `EXITCODE=0` | 5/5；判据 5 基线 10→27（Edge 渲染器起停），主进程 pid 24936 恒定，残留 CLI 0→0，端口 9225→9225 |
| S2 | `EXITCODE=0` | 四条判据 + 4 附加；**无一次重试**；github 12/12、bing 13/13；`统计一致=True` 全站点 |
| S3 | `EXITCODE=0` | 四条判据；3 Space 内存 **2402.4 MB**（791.5 / 809.4 / 801.5） |
| S4 | `EXITCODE=0` | 四条判据 + 2 附加；CLI `code=5 kind=blocked` / MCP `blocked=True code=5`；skill 3/3 |
| S5 | `EXITCODE=0` | 四条判据 + 附加 1；帧延迟 p50 51 / p95 96 ms；重开同一内核 pid 1816，帧 10→51 |
| S6 | `EXITCODE=0` | 冷启动 1529/1446/1448 ms；动作 P95 **169 ms**；snapshot P95 **12 ms**；101/101；单 Space **485 MB**；doctor checks=16 fail=0；README/protocol 就位 |

**六档全部 `EXITCODE=0`。** 完整轮次：21:02:52 → 21:07:17（约 4.5 分钟，
S1 48 s / S2 74 s / S3 42 s / S4 53 s / S5 32 s / S6 64 s）。

doctor 报 `checks=16` 而不是干净 home 的 9：主数据根
`C:\Users\worker\AppData\Local\agent-browser` 里有历史 Space 状态文件
（`accept-s1/accept-s2/alma/coldtest/default/s1test` 等），doctor 每个 Space 报一条。
fail 仍为 0，判据不受影响——这是主树作为长期验收基准的正常状态。

关注点：主树与 dev 树的差异只在**部署根/数据根/端口/任务名**，二进制来自同一份源码
（`dev-env.sh` 守卫修正后重建）。因此各档判据的**量级**应当一致；差异只应来自
外部站点的实时状态（bing/github 的加载抖动）与机器负载。


### 结论

主树（验收基准）与 dev 树（隔离开发）在同一份源码上得到同一组结论：六档判据全部通过，
量级一致（动作 P95 158→169 ms、snapshot P95 13→12 ms、单 Space 484→485 MB、冷启动
1.5 s 左右、100 次任务 101/101）。差异只在环境参数（端口 18095-18099 vs 18195-18199、
数据根不同、doctor 检查项数因历史 Space 多少而变）与外部站点的实时状态。

| 问题 | 性质 | 修法 |
|------|------|------|
| `dev-env.sh` 随合并进主树，无条件被 source | **真的会让主树验收跑在 dev 环境上** | 按 worktree 目录名（`*-dev`）判断是否启用（commit `a89860f`） |
| S2 判据 2：github 采到未渲染完的页面（refs=3 vs 正常 15） | 验收脚本采集时机，不是引擎缺陷 | `Get-PageSnapshot -MinRefs/-Retries`，仅对标注≥10 的站点启用 |
| 上述重试对 example.com（全页 1 个可交互元素）误触发 | 修法的副作用 | 门槛只在标注数 ≥10 时启用 |