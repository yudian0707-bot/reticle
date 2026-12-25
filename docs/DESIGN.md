# reticle · 视觉规范（v0.2）

一句话：**精密仪器，不是科技产品**。像取景器、像星图仪——不是游戏外设。
三条禁令：不用渐变、不用发光/霓虹、不用大圆角卡片堆叠 + 投影。

## 1. 名称

| 项 | 值 |
|---|---|
| 英文名 | `reticle`（小写；句首 / 文档标题可写 Reticle） |
| 中文名 | 准星 |
| 标语 | The browser an agent can aim. / 让 agent 看得准、点得准的浏览器 |
| CLI / 仓库 | `reticle`（crate 前缀 `reticle-`） |

## 2. Logo

- 构成：四角括线（取景框 `⌜ ⌝ ⌞ ⌟`）+ 细圆环（视野）+ 中心琥珀点（准星）。
- 资产：
  - `assets/reticle.svg` — 主 logo（96 viewBox）
  - `assets/favicon.svg` — 同形（小尺寸）
  - `assets/icon.ico` — 16/24/32/48/64/128/256 多尺寸（≤24px 用简化版：只留点）
  - `assets/icon-256.png`
- 用法：圆角方形墨底 `#14171A` + 1px 边 `#2A2E33`；括线/圆环 `#C9C7C0`；点 `#D7A052`。
- 不要：换色（除黑白单色版）、拉伸、加投影/外发光、改圆角比例。

## 3. 配色（墨 / 纸 / 琥珀）

### Dark（默认）
| Token | 值 | 用途 |
|---|---|---|
| `--bg` | `#0C0E10` | 画布 |
| `--surface` | `#14171A` | 面板 / 卡片 |
| `--surface-2` | `#1A1E22` | 次级面板 / 代码块 |
| `--line` | `#22262B` | 发丝边 |
| `--text` | `#ECEAE4` | 主文字 |
| `--muted` | `#7C838A` | 次要文字 |
| `--faint` | `#5E646A` | 三级文字 / 编号 |
| `--accent` | `#D7A052` | 琥珀：准星点、主按钮、高亮 |
| `--ok` | `#3E8E6A` | 成功 |
| `--danger` | `#C8543F` | 危险 / 拒绝 |

### Light
| Token | 值 | 用途 |
|---|---|---|
| `--bg` | `#F5F3EE` | 纸底 |
| `--surface` | `#FFFFFF` | 卡片 |
| `--line` | `#DDD8CC` | 发丝边 |
| `--text` | `#14161A` | 墨字 |
| `--muted` | `#6B6A64` | 次要文字 |
| `--accent` | `#A9691F` | 琥珀（加深，白底可读） |

规则：强调色只给「准星点 / 主按钮 / 代码高亮」，一屏不超过 3 处；语义色只用 ok/danger 两个。

> 落地：`reticle-gui` 2.0 的 `html[data-theme="light"]` 直接使用上表 token（跟随系统或手动切换）。

## 4. 字体

- 标题：neo-grotesk（Inter / Geist / system-ui），600，`letter-spacing: -0.03em`
- 正文：system sans 400，14px / 1.6
- 代码、数字：等宽（Consolas / JetBrains Mono / ui-monospace），`font-variant-numeric: tabular-nums`
- 中文：正文系统 sans；中文大标题可用思源宋体 600（可选，不混排衬线）
- 禁止：手写体、emoji 当图标、字号 < 11px

## 5. 版式

- 8px 基线网格；间距用 4 / 8 / 12 / 16 / 24。
- 最大内容宽 1080px；左对齐为主。
- 卡片：`1px` 边（`--line`）+ 8px 圆角 + **无阴影**；按钮：实心琥珀（主）/ 1px 边（次），圆角 8。
- 标题/正文对比强：40px / 14px（README 首屏），列表用 mono 编号 `01 02 03`。

## 6. 界面示意（README 首屏）

1. 居中 logo + `reticle` + 一句话 + 中文副标
2. 一句定位 + 6 层架构小表
3. Install → Quick start → CLI → MCP → GUI → Safety gates → Exit codes → env → data dir → layout → docs → license
