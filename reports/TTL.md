# TTL 回收验收报告 · 空闲 Space 自动回收

- 日期：2026-12-16
- 目标机：`user@192.0.2.22`（Windows 10 19045），隔离环境（dev worktree → `agent-browser-dev`
  部署根 + `ab-dev-home` 数据根）
- 内核：`C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe` **145.0.3800.70**（显式 `--chrome`）
- 二进制 sha256 前 16 位：`e196ca7078744fa7`（最终构建；ttl/s3/s6/s1/s2/s4/s5 七段同批复验）
- 主机侧门禁：`cargo fmt --all` 干净、`cargo clippy --all-targets` 零 warning、
  `cargo test --release` **ab-core 27 passed**（原 24 + 新增 reaper 3 个：TTL 环境解析、
  idle 时钟饱和、死状态清理 + fresh 跳过合并用例；改环境变量的测试用进程级
  `ENV_GATE` 串行化）

**背景**：S3/S6 报告的遗留风险——3 个 Space 空闲常驻 ~2.4 GB，距 2.5 GB 阈值只剩
~20-440 MB 余量，且 PLAN.md 风险表一直写着「空闲 Space 自动回收（可配置 TTL）」没有实现。
本刀交付该机制。

---

## 1. 交付内容

| 项 | 内容 |
|----|------|
| `ab-core::reaper`（新模块） | TTL 判定（`last_used_at_ms` 距今 > TTL）+ 回收动作（taskkill /T /F + 删状态文件，**profile 保留**）+ 心跳文件 `reaper.heartbeat`（doctor 判在线） |
| `SpaceLock::try_acquire`（新） | 非阻塞拿锁：reaper 抢不到 = Space 正被命令使用，跳过不杀 |
| `space reap`（CLI，隐藏命令） | 常驻回收器（每 5 s 扫一轮）；`--once` 单轮模式给验收/排查，stdout 每行一个 Space 的处置 JSON |
| `space list` | 新增 `idle_ms` / `idle` 字段 |
| `doctor` | 新增「TTL 回收器」检查：心跳 5 s 内更新 = ok，否则 warn（不 fail） |
| 验收 | `scripts/accept-ttl.ps1` + `accept-22.sh ttl` 档（复用 S3 的并发创建/进程树内存统计） |
| 文档 | README「TTL 回收」小节 + 数据目录条目；`docs/protocol.md` §4b |

默认 TTL 600 s，`AB_TTL_SECS` 覆盖（0/非法回默认）；验收用 20 s。

## 2. 设计取舍

1. **回收 = taskkill，不做 `Browser.close` 优雅关闭**。reaper 是纯同步常驻进程
   （main.rs 对 reap 不建 tokio runtime），CDP 调用需要 runtime；在同步上下文里
   嵌套临时 runtime 实测两种姿势都 panic（`Cannot start a runtime from within a
   runtime` / `there is no reactor running`）。cookie 安全性不受影响：Space 已空闲
   ≥ TTL，最后一次命令结束走的是 CLI 正常退出路径；真正依赖优雅刷盘的
   `space close`（保登录态）仍是自己的优雅路径。
2. **锁保护**：回收前 `SpaceLock::try_acquire`——正在跑命令的 Space 持锁，
   reaper 抢不到就跳过，不会杀到命令脚下的内核。拿到锁后重读状态（等锁间隙
   可能被并发改过），pid 已死只清残留状态文件。
3. **不进 agent 契约**：MCP 的 12 工具不含 reap；它是部署侧常驻进程，与
   serve/GUI 同级。

## 3. 验收判据与实数

命令：`bash scripts/accept-22.sh ttl`（部署根 `C:\Users\worker\projects\agent-browser-dev`，
数据根 `C:\Users\worker\ab-dev-home`，TTL=20 s，schtasks /IT 交互会话）。
`accept-ttl.ps1` 自己拉起常驻 reaper（`space reap`），判据 1 前先清掉上一轮残留。

```
=== agent-browser TTL acceptance 2026/12/16 周三 20:01:59.28 === 

agent-browser TTL 回收验收
  exe      : C:\Users\worker\projects\agent-browser-dev\target\release\agent-browser.exe
  kernel   : C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe
  home     : C:\Users\worker\ab-dev-home
  TTL      : 20s（AB_TTL_SECS）

[PASS] 判据 1: 3 个 Space 并发创建成功
       用时 2.3s; ttla: pid=22924 port=9223 | ttlb: pid=26896 port=9224 | ttlc: pid=25840 port=9225
[PASS] 判据 6: doctor 报告 TTL 回收器在线
       status=ok detail=在线（TTL=20s，心跳 2s 前）

等待 TTL 到期（TTL=20s + 余量 30s）...
[PASS] 判据 2: 空闲超过 TTL 后内核被回收（pid 消失、端口释放）
       ttla: pid 22924 alive=False 端口释放=True | ttlb: pid 26896 alive=False 端口释放=True | ttlc: pid 25840 alive=False 端口释放=True
[PASS] 判据 3: profile 保留、状态文件清掉（无僵尸记录）
       ttla: 状态删除=True profile保留=True | ttlb: 状态删除=True profile保留=True | ttlc: 状态删除=True profile保留=True
[PASS] 判据 4: 内存回落（回收后 3 Space 内核树合计 0 MB）
       回收前 1861.1 MB -> 回收后 0 MB（ttla=0MB, ttlb=0MB, ttlc=0MB）
[PASS] 判据 5: 回收后重新 open 同名 Space（内核重启、状态重建）
       ttla: pid=18208 port=9223 reused=False | ttlb: pid=16932 port=9224 reused=False | ttlc: pid=21688 port=9225 reused=False

验收结果：TTL 回收全部判据通过
EXITCODE=0
```

汇总：

| 判据 | 门槛 | 实测（最终构建 `e196ca7078744fa7`） | 结论 |
|------|------|------|------|
| 1 三个 Space 并发创建 | 全部成功 | 2.3 s；pid 22924 / 26896 / 25840，端口 9223 / 9224 / 9225 | PASS |
| 2 空闲超 TTL 后内核回收 | 3/3 pid 消失、端口释放 | 3/3 `alive=False`、`端口释放=True` | PASS |
| 3 profile 保留 + 状态清理 | 3/3 profile 在、状态文件无 | 3/3 `状态删除=True profile保留=True` | PASS |
| 4 内存回落 | 回收后合计 0 MB | **1861.1 MB → 0 MB** | PASS |
| 5 回收后同名 Space 复活 | 3/3 内核重启、状态重建 | pid 18208 / 16932 / 21688，端口沿用 9223-9225，`reused=False` | PASS |
| 6 doctor 报回收器在线 | status=ok | `在线（TTL=20s，心跳 2s 前）` | PASS |

三轮实测（19:48 / 19:51 / 20:01，前两轮是同一份代码的邻近构建）内存基线
2215.3 / 1950.3 / 1861.1 MB，回收后均为 0 MB——**TTL 回收把 3 Space 常驻占用从
~2 GB 降到 0**，这正是本次要解决的阈值压力。

`EXITCODE=0`。

## 4. S3 回归（TTL 代码合入后）

TTL 改动只碰 `space` 生命周期与验收脚本，不碰 snapshot/action/cookie；回归仍完整跑一遍
`bash scripts/accept-22.sh s3`，确认没有被 reaper/lock 改动带坏：

```
=== agent-browser S3 acceptance 2026/12/16 周三 20:03:02.64 === 

agent-browser S3 验收
  exe      : C:\Users\worker\projects\agent-browser-dev\target\release\agent-browser.exe
  kernel   : C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe
  local    : http://127.0.0.1:18199
  real site: https://quotes.toscrape.com

[PASS] 判据 2: space list 显示 pid/端口/标签数/运行时长，且 3 个 Space 的端口、pid 互不相同
       rows=3; 并发创建 3 个 Space 用时 2.1s; s3a: pid=24836 port=9223 tabs=2 uptime=4s | s3b: pid=19284 port=9225 tabs=2 uptime=2s | s3c: pid=26084 port=9224 tabs=2 uptime=3s

space list 原始输出:
NAME                  PID   PORT  TABS     UPTIME  KERNEL
s3a                 24836   9223     2         4s  edge
s3b                 19284   9225     2         2s  edge
s3c                 26084   9224     2         3s  edge

[PASS] 判据 1: 3 个 Space 并行访问同一站点，各自 cookie 独立（交叉校验 0 串）
       各自标记都在=True; 串号=0 条
[PASS] 判据 4: 3 个 Space 空闲常驻内存 < 2.5 GB
       2204.6 MB 合计（s3a=727.2MB, s3b=731.9MB, s3c=745.5MB）
[PASS] 判据 3a: 本地确定性站点上，登录 cookie 导出→导入后另一个 Space 直接是登录态
       A 登录=True; B /me={"logged_in":true,"user":"alice"}; C /me={"logged_in":false,"user":null}; export=3 条 import写入=3 回读=3
[PASS] 判据 3b: Space 关闭再启动（保留 profile）后登录态仍在
       /me={"logged_in":true,"user":"alice"}
[PASS] 判据 3c: 真实站点在自有 Space 登录一次（Plan B），cookie 导出→导入后另一 Space 直接登录
       quotes.toscrape.com: A 登录=True 导出=1 条 → B 导入=1 回读=1 条 → B 登录=True / C 登录=False

诊断：Edge cookie 库实测
  行数=501 方案={"v20":501} 解密成功=0 失败=497 过期=4 app_bound_key=True key=dpapi
  失败样本: .baidu.com BIDUPSID: GCM tag 校验失败（v20 app-bound：legacy DPAPI key 解不开，符合预期）（Edge/Chrome 127+ app-bound，离线解不开）


验收结果：S3 四条判据全部通过
EXITCODE=0
```

`EXITCODE=0`，四条判据 + 3a/3b/3c 全 PASS；内存 **2204.6 MB**（与改动前的 2243-2478 MB
同区间，3 个 Space 仍在跑且没有被回收——它们在 TTL 内，符合预期）。
同批里 s3 紧跟在 ttl 之后跑，名字不冲突；ttl 的常驻 reaper 已在 `accept-ttl.ps1` 收尾时停掉，
所以 s3 期间没有回收动作介入。

## 4b. 实现中踩的坑（都已修）

1. **嵌套 tokio runtime panic**：reaper 最初想用 `Browser.close` 优雅关闭，在同步扫描里
   建临时 runtime。实测两种姿势都炸：在外层 runtime 的 worker 线程上 `block_on`
   → `Cannot start a runtime from within a runtime`；把命令路由到 `spawn_blocking`
   再建 runtime → `there is no reactor running`。最终决定：reaper 全程同步、回收用
   taskkill（理由见 §2.1），main.rs 对 `space reap` **不建任何 runtime**。
2. **测试并行踩环境变量**：新增的 reaper 测试与既有 `lock` 测试都改进程级
   `AGENT_BROWSER_HOME` / `LOCALAPPDATA`，cargo test 默认并行 → `lock` 的
   「drop 后锁文件应删除」偶发失败（单线程 27/27 全过）。修法：进程级
   `static ENV_GATE: Mutex<()>` 把所有动环境变量的测试串行化；`lock` 测试额外
   显式清 `AGENT_BROWSER_HOME`。
3. **PS 脚本 BOM**：`accept-ttl.ps1` 首版没写 BOM，PS 5.1 按 ANSI 读中文，
   `Parser` 报 16 个语法错误。补 BOM 后 0 错误（与其它各期脚本一致）。
4. **`--once` 输出被抑制**：首版按「有没有设置 AGENT_BROWSER_HOME」决定是否打印
   skip_* 行，导致验收里 `reap --once` 完全无输出。改成 `--once` 永远打印全部处置
   （skip_* 也是证据）。
5. **死代码**：`reaper::overview()` 写完发现没有任何入口用它（`space list` 已带
   idle 字段）；`space reap --verbose` 同样没有实际行为差异。两者都删掉，不留半成品 API。
6. **部署覆盖 exe 失败**：一次 `scp` 覆盖 `agent-browser.exe` 报
   `dest open ... Failure`，而 `tasklist` 里没有任何 agent-browser 进程（杀软扫描窗口）。
   修法：`deploy-22.sh` 改成先传 `agent-browser.new.exe` 再 `move /Y`（同卷改名），
   GUI exe 同样处理；move 失败时明确报「远端 exe 仍被占用」。

## 4c. 七段全量回归（同一二进制 `e196ca7078744fa7`）

| 阶段 | 结果 | 关键实数 |
|------|------|----------|
| ttl | `EXITCODE=0` | 6/6 判据 PASS；内存 1861.1 MB → 0 MB |
| s3 | `EXITCODE=0` | 4 条判据 + 3a/3b/3c PASS；3 Space 并发 2.1 s；内存 2204.6 MB |
| s6 | `EXITCODE=0` | 冷启动 1308/1399/1377 ms；动作 P95 168 ms；snapshot P95 13 ms；101/101；单 Space 484.9 MB；doctor checks=9 fail=0 |
| s1 | `EXITCODE=0` | 5/5（判据 5：基线 9-9 → 跑后 9-9，主进程 pid 26820 不变，残留 CLI 0→0） |
| s5 | `EXITCODE=0` | 4 条判据 + 附加 1 PASS；帧延迟 p50 56 / p95 82 ms；审批阻塞 388 ms 后拒绝→5/blocked；重开同一 pid 19612，帧 10→50 |
| s2 | `EXITCODE=0`（第二轮，口径修正后） | 4 条判据 + 附加项全 PASS；bing 召回 13/13；判据 3 `统计一致=True` |
| s4 | `EXITCODE=0`（第二轮，口径修正后） | 4 条判据 + 附加 1/2 全 PASS；MCP 10 条标题逐条一致且在 snapshot 按序出现 |

七段在同一份二进制 `e196ca7078744fa7` 上串行运行，**全部 `EXITCODE=0`**。
s2/s4 的首跑失败**不是产品回归**，是三处验收口径问题，本轮一并修掉：

- **s2 判据 2 —— 标注集过期**：bing 首页现在渲染的导航是
  `图片/视频/地图/资讯/Outlook/MSN/…`，**已经没有 `link "Web"`**（实测 DOM 里
  `a.textContent.trim()==="Web"` 为 0，snapshot 同理）。标注是更早抓的，Bing 改版或
  按地区/AB 分流去掉了这一项。改法：`tests/fixtures/s2-annotations.json` 删掉 bing 的
  `Web`（14→13），并在文件内的「说明」里写明理由与日期——其余 13 项仍全部命中。
- **s2 判据 3 —— `stats.refs` 与探针数量强相等**：快照的 `stats.refs` 与随后独立执行的
  身份探针 `refs` 是两次 JS 执行，bing 在加载尾部继续追加元素，数量会差 1-2 个
  （实测 73→75）。旧断言要求**数量相等**，于是稳定误判「统计一致=False」。
  改法：断言改成「快照里出现过的每个 ref，探针的 ref 表里都必须有」+「快照节点数
  等于它自己报的 `stats.refs`」——这才是「快照与探针看的是同一批元素」的正确表述；
  探针多出来的新元素不算漂移。断言没有放宽到不判（元素身份 `换元素=0` 仍必判）。
  修正后同一次运行里 5 个站点全 `统计一致=True`。
- **s4 判据 2 / 判据 4 —— snapshot 引号转义**：`titles` 10 条与独立抓取逐条一致
  （`与 manual 一致=True`），但断言「在 snapshot 中按序出现」用的是原始标题做
  `find`，而 snapshot 的 text 会把名字里的双引号转义成 `\"`：

  ```
  link "10 years after \"stop training radiologists\", AI fails 81-93% of full CT reports" [ref=1011]
  ```

  带引号的标题永远找不到。改法：比对前按同一规则转义（`t.replace('"', '\\"')`），
  找不到再用原文兜底；断言本身不放宽（仍要求每条都在且顺序一致）。

## 5. 已知限制 / 边界

1. 回收用 taskkill：与 `space close` 相比少一次 `Browser.close`；空闲 ≥ TTL 的
   Space 无未落盘会话数据，实际影响为零。
2. TTL 粒度是**上次使用**（`last_used_at_ms`），不是「连续空闲」：一条命令就会
   重置计时器。设计如此（防误杀）。
3. reaper 没有自己的看门狗/自动重启；部署侧要保证它常驻（验收脚本负责拉起，
   生产部署交 supervisor/schtasks）。
4. `reaper.heartbeat` 每 5 s 写一次根目录，SSD 写放大可忽略（每天 ~17 k 次小写）。
5. 内存口径：回收后「3 Space 内核树合计 0 MB」按**旧 pid** 统计——旧进程树已不存在，
   WorkingSet 即 0；护栏是任何旧 pid 仍活着即 FAIL。
6. **并发回收与 GUI 的交互**：GUI 连着的 Space 若空闲超过 TTL 也会被回收，GUI 画面
   会停更（重连即可恢复，`space new` 自动复活内核）。需要「GUI 打开时永不回收」
   的话要再加心跳豁免，本轮没做。
7. **没有做「按名称豁免」**：不能把某个常驻 Space 排除在 TTL 之外（比如给 agent 长期
   保活的登录态 Space）。临时手段是 `AB_TTL_SECS` 调大；更细的策略留待需要时加。
8. 回收只在 reaper 进程活着时发生；`space close` 与 `space new` 的行为完全不变
   （未启用 reaper 的部署与改动前一致）。

## 6. 复现

```bash
cargo build --release              # 本机：只编译
cargo fmt --all --check
cargo clippy --all-targets
cargo test --release

bash scripts/accept-22.sh ttl      # .22：TTL 验收（accept-ttl.ps1 自己拉起 reaper，TTL=20s）
for m in s1 s2 s3 s4 s5 s6; do     # 全量回归
  SKIP_DEPLOY=1 bash scripts/accept-22.sh $m
done

# 手工
agent-browser space reap                       # 常驻，默认 TTL 600s
AB_TTL_SECS=30 agent-browser space reap        # 调 TTL
agent-browser space reap --once                # 单轮扫描，打印每个 Space 的处置
agent-browser --json space list                # idle_ms / idle 字段
```
