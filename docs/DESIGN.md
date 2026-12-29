# reticle · 视觉规范（v0.8）

一句话：**精密仪器，不是科技产品**。像取景器、像星图仪——不是游戏外设。
三条禁令：不用渐变、不用发光/霓虹、不用大圆角卡片堆叠 + 投影。

> v0.8（Craft & Precision）在 v0.2 的墨 / 纸 / 琥珀骨架上，把 `reticle-gui` 3.0 的
> 「光学取景器控制台」、Aim 准星 Overlay 与终端排版收进同一套 token。

## 1. 名称

| 项 | 值 |
|---|---|
| 英文名 | `reticle`（小写；句首 / 文档标题可写 Reticle） |
| 中文名 | 准星 |
| 标语 | The browser an agent can aim. / 让 agent 看得准、点得准的浏览器 |
| CLI / 仓库 | `reticle`（crate 前缀 `reticle-`） |

## 2. Logo

- 构成：四角括线（取景框 `⌜ ⌝ ⌞ ⌟`）+ 细圆环（视野）+ 中心琥珀点（准星）。
- 资产：`assets/reticle.svg`（96 viewBox）、`assets/favicon.svg`、`assets/icon.ico`、`assets/icon-256.png`。
- 用法：圆角方形墨底 `#14171A` + 1px 边 `#2A2E33`；括线/圆环 `#C9C7C0`；点 `#D7A052`。
- 不要：换色（除黑白单色版）、拉伸、加投影/外发光、改圆角比例。

## 3. 配色（墨 / 纸 / 琥珀）— v0.8 精调

### Dark（默认 · 光学仪器面）
| Token | 值 | 用途 |
|---|---|---|
| `--bg` | `#0C0E10` | 主画布（取景器底） |
| `--surface` | `#111418` | 精密仪器面：顶栏 / 侧栏 / 遥测条 |
| `--slot` | `#171B21` | 控件槽：地址栏 / 按钮 / 选中行 |
| `--slot-2` | `#1D2229` | 次级槽：悬停 / 激活胶囊 |
| `--line` | `#22272E` | 1px 光学发丝边 |
| `--line-2` | `#2E353E` | 强调边 / 滚动条 |
| `--text` | `#ECEAE4` | 暖纸白主文字 |
| `--muted` | `#9AA1A8` | 次要文字（在 surface 上 7.1:1） |
| `--faint` | `#7C838A` | 三级文字 / 编号（4.8:1，仅短标签） |
| `--accent` | `#D7A052` | 光学琥珀：准星、主按钮、Aim 高亮 |
| `--ok` | `#3E8E6A` | 翡翠绿：推流正常 / 2xx |
| `--danger` | `#E0694F` | 朱砂红：断连 / 4xx·5xx / 危险（对 surface 5.5:1） |

### Light（纸本模式）
| Token | 值 | 用途 |
|---|---|---|
| `--bg` | `#F5F3EE` | 纸底 |
| `--surface` | `#FFFFFF` | 卡片 / 顶栏 / 侧栏 |
| `--slot` | `#EFEBE2` | 控件槽 |
| `--line` | `#DDD8CC` | 发丝边 |
| `--text` | `#14161A` | 墨字 |
| `--muted` | `#55544F` | 次要文字 |
| `--accent` | `#9A5E18` | 琥珀（加深，白底 5.3:1 可读） |
| `--accent-strong` | `#8A5312` | 浅色下的琥珀文字（小字号用） |
| `--ok` | `#2F7A58` | 成功 |
| `--danger` | `#B6452F` | 危险 |

规则：强调色只给「准星点 / 主按钮 / 代码高亮 / Aim 选中框」，一屏不超过 3 处主强调；
语义色只用 ok / danger 两个；Light 的主题按钮/次级控件一律 ≥ 4.5:1。
落地：`reticle-gui` 3.0 的 `html[data-theme="light"]` 直接使用上表 token（跟随系统 + 手动 `T`）。

## 4. 字体与数字

- 标题 / 品牌：neo-grotesk（Segoe UI Variable / Inter / Geist），600–650，`letter-spacing: -0.02~-0.03em`。
- 正文：system sans 400，12.5–13px / 1.5。
- 一切数据、坐标、标识符：等宽（Cascadia Mono / JetBrains Mono / Consolas），`font-variant-numeric: tabular-nums`。
- 面板标题：等宽 10.5px、`letter-spacing: .16em`、全大写（SPACES / EVENTS / AIM · 元素检视）。
- 禁止：手写体、emoji 当图标、字号 < 9.5px（装饰性 kbd 除外）。

## 5. 版式（8px 基线）

- 间距用 4 / 8 / 12 / 16 / 24；顶栏 44px、Tab 条 30px、遥测条 28px、底部输入条 36px。
- 卡片：1px 边（`--line` / `--line-2`）+ 6–8px 圆角 + **无阴影**（仅浮层 Aim 卡与弹层允许极轻投影）。
- 按钮：实心琥珀（主）/ 1px 边 + 槽底（次）/ 透明 icon button；高度 28px（小 22–24px）。
- 一屏只留一个视觉焦点：取景器画面永远最大；琥珀只点在「准星 / 主操作 / 选中」。

## 6. reticle-gui 3.0 · 光学取景器控制台

| 区域 | 规格 |
|---|---|
| 顶栏 | 品牌 + `SPACE` 芯片 · 后退/前进/刷新 · 地址栏（scheme 淡显 + GO）· Aim / Focus / 接管 / 主题 / `?` |
| Tab 条 | 30px；活动页琥珀 2px 下划线 + 琥珀点；`×` 关闭；`+` 新建 |
| 左栏 SPACES | 状态点（绿=活 / 红=dead）+ 名称 + attach/owned/pin 徽章；底部 PID / PORT / FRAMES / GATE 元数据 |
| 取景器 | 画面四角 14px 括线 `⌜ ⌝ ⌞ ⌟`（1.5px，`--bracket`，外扩 8px；Aim 时变琥珀）；画面最大、居中、无边框堆叠 |
| 遥测条 | `1280×900 · 14.2 fps · xy (412, 288)` + 右端状态呼吸点 `LIVE`（翡翠，2.4s 呼吸）/ `PAUSED`（琥珀）/ `OFFLINE`（朱砂） |
| 右栏 EVENTS | 过滤胶囊 `ALL / NET / CONSOLE / ERR / ACT` + 清空；行 = 时间 + 类型 + 内容；网络行带状态码胶囊（2xx 绿 / 3xx 琥珀 / 4xx·5xx 红）与耗时；空态有仪器占位文案 |
| Aim 检视卡 | 宽 328px 浮层：`AIM · 元素检视` + 锁定态；`tag` + `name`；ROLE / REF / SIZE 三格；TARGETS 选择器链（首项琥珀）逐项复制；「复制目标」「加入 flow.json」 |

交互：`I` 开关 Aim（悬停 160ms 防抖调 `/api/inspect`，点击锁定）；`F` 紧凑专注模式（收起左右栏 / Tab 条 / 底栏）；
`T` 切换主题；`/` 聚焦地址栏；`?` 快捷键浮层；`Esc` 逐层退出。左右栏可拖拽调宽并写入 `localStorage`。

## 7. 终端与 Overlay（CLI / CDP）

- CLI：`--json`、非 TTY 管道、`NO_COLOR` 一律零 ANSI；仅交互 TTY 用语义色
  （琥珀 `#D7A052` 标识符、翡翠 `#3E8E6A` ok、朱砂 `#C8543F` fail、柔灰元数据）。
- 表格用等宽对齐列 + `─` 发丝线；命令回执逐行步进表（`01/05 ✓ click … 38 ms`）。
- CDP `Overlay.highlightNode` 用品牌琥珀：`content rgba(215,160,82,.16)`、`border rgba(215,160,82,.95)`，
  `showInfo:true`（CDP overlay 自带信息条；Aim 卡/终端仍可给同一元素做检视）；零 DOM 注入，不引入任何节点。

## 8. 动效

- 只允许两种：帧刷新（实时推流）与 300ms 准星涟漪；状态点用 1.2–2.4s 呼吸。
- 禁止弹跳、缩放爆点、霓虹脉冲、大面积过渡；过渡只用于 opacity ≤ 160ms。
- `prefers-reduced-motion: reduce` 时关闭呼吸/涟漪动画。

## 9. 验收铁律

- Vision 评审的每条意见必须先过 DOM `getBoundingClientRect()` / PIL 像素对比度复核，误报驳回后再动手。
- 列底余高差 ≤ 20px；容器无意外内部滚动；Light/Dark 次级文字对比度 ≥ 4.5:1；
  目标元素背景亮度 p90 ≤ 10（海报）。不接受只凭截图口头「看起来还行」。
