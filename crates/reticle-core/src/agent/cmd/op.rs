use super::*;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// serve 能否直接接管的命令（`/cmd/<op>` 的 op 名与 CLI 子命令一一对应）。
///
/// 反序列化：`{"op": "<名字>", …}`（serde tag）。**新加的字段一律 `#[serde(default)]`**，
/// 免得旧客户端少传一个字段就整个 op 解析不出来。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "kebab-case")]
pub enum Op {
    Open {
        url: String,
        /// `--block-trackers`：本次 open 用 Network.setBlockedURLs 拦广告/追踪域（0.10.0）
        #[serde(default)]
        block_trackers: bool,
    },
    Title,
    Url,
    Snapshot {
        #[serde(default = "default_snapshot_format")]
        format: String,
        #[serde(default = "default_snapshot_scope")]
        scope: String,
        #[serde(default)]
        diff: bool,
        /// 关闭「无名 clickable 折叠」（金标回归 / 排查用）
        #[serde(default)]
        raw_clickable: bool,
        /// 局部快照：ref 或 CSS 选择器（只采集该子树，突破 400 节点上限）
        #[serde(default)]
        root: Option<String>,
        /// 跳过 closed shadow root 的整树 DOM.getDocument
        #[serde(default)]
        no_closed_shadow: bool,
        /// `-i / --interactive`：只保留可交互节点与标题上下文（极致 token 压缩）
        #[serde(default)]
        interactive: bool,
        /// `--depth N`：限制遍历深度（N ≥ 1，缺省不限）
        #[serde(default)]
        depth: Option<u32>,
    },
    Click {
        target: String,
        /// 缺省 false：手写 `{"op":"click","target":"1000"}` 时不用非写 diff 不可
        #[serde(default)]
        diff: bool,
        /// 动作后返回增量快照 delta（url/added/removed，有界）
        #[serde(default)]
        delta: bool,
    },
    Type {
        target: String,
        text: String,
        /// `--submit`：输入完成后直接按 Enter 提交（0.11.0 Wave 3）
        #[serde(default)]
        submit: bool,
        #[serde(default)]
        diff: bool,
        #[serde(default)]
        delta: bool,
    },
    Press {
        key: String,
        #[serde(default)]
        diff: bool,
        #[serde(default)]
        delta: bool,
    },
    Scroll {
        #[serde(default = "default_scroll_direction")]
        direction: String,
        #[serde(default)]
        diff: bool,
    },
    Screenshot {
        #[serde(default)]
        out: Option<String>,
        /// `--annotate`：Rust 端在 PNG 上画光学编号标注（零 DOM 注入）
        #[serde(default)]
        annotate: bool,
        /// `--target`：只截某个元素（ref / CSS / text= / role= / xpath=）
        #[serde(default)]
        target: Option<String>,
    },
    /// 后退 / 前进 / 刷新
    Back,
    Forward,
    Reload,
    /// 导出 PDF（CDP Page.printToPDF）
    Pdf {
        out: String,
        #[serde(default)]
        landscape: bool,
        #[serde(default)]
        no_background: bool,
        #[serde(default)]
        scale: Option<f64>,
    },
    /// 干净 Markdown 正文抽取（isolated world）
    Read {
        #[serde(default)]
        root: Option<String>,
        #[serde(default)]
        max_chars: Option<u32>,
    },
    Evaluate {
        expression: String,
    },
    Tabs,
    /// `tab list|new|switch|close`（0.6.0）：多标签页管理。`Tabs` 保留为 `list` 的别名。
    Tab {
        /// list | new | switch | close
        #[serde(default = "default_tab_action")]
        action: String,
        /// switch/close 的目标：1-based 序号 / targetId（可前缀）/ url 或标题片段
        #[serde(default)]
        target: Option<String>,
        /// `new` 的初始地址（缺省 about:blank）
        #[serde(default)]
        url: Option<String>,
    },
    WaitFor {
        #[serde(default)]
        selector: Option<String>,
        #[serde(default)]
        text: Option<String>,
        /// 轮询这个 JS 表达式，为真即返回（CLI `--fn`；JSON 里键名就是 `fn`）
        #[serde(default, rename = "fn", alias = "fn_expr")]
        fn_expr: Option<String>,
        /// 等 `location.href` 包含这个串（CLI `--url`）
        #[serde(default)]
        url: Option<String>,
        /// 缺省 10 s（与 CLI 默认一致），免得 script 里的 wait-for 忘了写就 0 ms 超时
        #[serde(default = "default_wait_timeout_ms")]
        timeout_ms: u64,
    },
    CdpRaw {
        method: String,
        #[serde(default)]
        params: Value,
        #[serde(default)]
        browser: bool,
    },
    /// 把鼠标移到元素中心（不点击）
    Hover {
        target: String,
        #[serde(default)]
        diff: bool,
    },
    /// 高亮元素（CDP Overlay 叠加层，不往页面 DOM 里塞节点）
    Highlight {
        target: String,
        /// 高亮停留时间（毫秒）
        #[serde(default = "default_highlight_ms")]
        duration_ms: u64,
    },
    /// 双击
    #[serde(rename = "dblclick")]
    DblClick {
        target: String,
        #[serde(default)]
        diff: bool,
        #[serde(default)]
        delta: bool,
    },
    /// 从 `from` 元素拖到 `to` 元素
    Drag {
        from: String,
        to: String,
        #[serde(default)]
        diff: bool,
    },
    /// 对 `<select>` 选中一个 option（按 value 或可见文本）
    Select {
        target: String,
        value: String,
        #[serde(default)]
        diff: bool,
        #[serde(default)]
        delta: bool,
    },
    /// 给 `<input type=file>` 设文件
    Upload {
        target: String,
        #[serde(default)]
        files: Vec<String>,
        #[serde(default)]
        diff: bool,
    },
    /// 处理 JS 对话框：`accept` / `dismiss`
    Dialog {
        action: String,
    },
    /// 在页面上下文里 `fetch()`
    /// 设备与媒体偏好模拟（0.10.0 Wave 2）：preset + 独立覆盖项
    Emulate(EmulateArgs),
    /// 提取页面全部 `<a href>`（去重、绝对 URL；只读）
    Links {
        #[serde(default)]
        root: Option<String>,
        #[serde(default)]
        same_origin: bool,
        #[serde(default)]
        limit: Option<u32>,
    },
    /// 结构化抽取：table（表格 JSON/CSV）或 meta（JSON-LD / OpenGraph / Meta；只读）
    Extract {
        kind: String,
        #[serde(default)]
        root: Option<String>,
        #[serde(default)]
        index: Option<usize>,
        #[serde(default = "default_extract_format")]
        format: String,
    },
    Fetch {
        url: String,
        #[serde(default = "default_fetch_method")]
        method: String,
        #[serde(default)]
        body: Option<String>,
        #[serde(default)]
        headers: Vec<String>,
    },
    /// 断言：目标元素或整页文本包含/等于指定串
    AssertText {
        /// 缺省 = 整个 body 的可见文本
        #[serde(default)]
        target: Option<String>,
        text: String,
        #[serde(default)]
        mode: AssertMode,
        #[serde(default)]
        negate: bool,
    },
    /// 断言：当前 URL 包含子串或匹配正则
    AssertUrl {
        #[serde(default)]
        contains: Option<String>,
        #[serde(default)]
        regex: Option<String>,
        #[serde(default)]
        negate: bool,
    },
    /// 断言：选择器存在 / 可见 / 数量
    AssertSelector {
        target: String,
        #[serde(default)]
        state: SelectorState,
        #[serde(default)]
        count: Option<u64>,
        #[serde(default)]
        negate: bool,
    },
    /// 按顺序执行一串 op（多步批量入口，在同一个 Space 上跑）
    Script {
        ops: Vec<Op>,
    },
}

/// `assert-text` 的匹配方式。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum AssertMode {
    /// 包含（缺省）
    #[default]
    Contains,
    /// 全等（忽略首尾空白）
    Exact,
}

/// `assert-selector` 的判定维度。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum SelectorState {
    /// 存在即可（缺省）
    #[default]
    Exists,
    /// 可见（有面积、非 display:none/visibility:hidden）
    Visible,
    /// 命中数量等于 count（缺省 1）
    Count,
}

/// `highlight` 的缺省停留时间。
pub(crate) fn default_highlight_ms() -> u64 {
    800
}

/// `fetch` 的缺省方法。
pub(crate) fn default_fetch_method() -> String {
    "GET".to_string()
}

fn default_snapshot_format() -> String {
    "text".to_string()
}

fn default_snapshot_scope() -> String {
    "page".to_string()
}

fn default_scroll_direction() -> String {
    "down".to_string()
}

fn default_tab_action() -> String {
    "list".to_string()
}

fn default_extract_format() -> String {
    "json".to_string()
}

/// `reticle emulate` 的参数（preset + 独立覆盖项，字段全可选）。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct EmulateArgs {
    /// 预设：desktop | mobile | tablet | iphone | android
    #[serde(default)]
    pub device: Option<String>,
    /// `1280x720`
    #[serde(default)]
    pub viewport: Option<String>,
    /// 0.5..=4.0
    #[serde(default)]
    pub dpr: Option<f64>,
    /// dark | light | no-preference
    #[serde(default)]
    pub color_scheme: Option<String>,
    /// reduce | no-preference
    #[serde(default)]
    pub reduced_motion: Option<String>,
    #[serde(default)]
    pub ua: Option<String>,
    #[serde(default)]
    pub touch: bool,
    #[serde(default)]
    pub reset: bool,
}

impl Op {
    /// 命令名（日志/路由用）。
    pub fn name(&self) -> &'static str {
        match self {
            Op::Open { .. } => "open",
            Op::Title => "title",
            Op::Url => "url",
            Op::Snapshot { .. } => "snapshot",
            Op::Click { .. } => "click",
            Op::Type { .. } => "type",
            Op::Press { .. } => "press",
            Op::Scroll { .. } => "scroll",
            Op::Screenshot { .. } => "screenshot",
            Op::Back => "back",
            Op::Forward => "forward",
            Op::Reload => "reload",
            Op::Pdf { .. } => "pdf",
            Op::Read { .. } => "read",
            Op::Evaluate { .. } => "evaluate",
            Op::Tabs => "tabs",
            Op::Tab { .. } => "tab",
            Op::AssertText { .. } => "assert-text",
            Op::AssertUrl { .. } => "assert-url",
            Op::AssertSelector { .. } => "assert-selector",
            Op::WaitFor { .. } => "wait-for",
            Op::CdpRaw { .. } => "cdp-raw",
            Op::Hover { .. } => "hover",
            Op::Highlight { .. } => "highlight",
            Op::DblClick { .. } => "dblclick",
            Op::Drag { .. } => "drag",
            Op::Select { .. } => "select",
            Op::Upload { .. } => "upload",
            Op::Dialog { .. } => "dialog",
            Op::Fetch { .. } => "fetch",
            Op::Script { .. } => "script",
            Op::Emulate(_) => "emulate",
            Op::Links { .. } => "links",
            Op::Extract { .. } => "extract",
        }
    }

    /// 有副作用（重放会改页面状态）。serve 转发只在「请求没发出去」时才回退。
    ///
    /// `hover` 也算：它不点击，但 mouseover 处理器照样能改页面（下拉菜单、懒加载）；
    /// `fetch` 更不用说（POST 重放就是重复下单）。宁可少重放一次，也别干两遍。
    pub fn has_side_effect(&self) -> bool {
        match self {
            Op::Back | Op::Forward | Op::Reload => true,
            Op::Open { .. }
            | Op::Click { .. }
            | Op::Type { .. }
            | Op::Press { .. }
            | Op::Scroll { .. }
            | Op::Hover { .. }
            | Op::DblClick { .. }
            | Op::Drag { .. }
            | Op::Select { .. }
            | Op::Upload { .. }
            | Op::Dialog { .. }
            | Op::Fetch { .. }
            | Op::Emulate(_)
            | Op::Tab { .. } => true,
            // script 里只要有一条带副作用就算：重放整段可能把动作再做一遍。
            Op::Script { ops } => ops.iter().any(Op::has_side_effect),
            Op::Title
            | Op::Url
            | Op::Snapshot { .. }
            | Op::Highlight { .. }
            | Op::Screenshot { .. }
            | Op::Evaluate { .. }
            | Op::Tabs
            | Op::WaitFor { .. }
            | Op::AssertText { .. }
            | Op::AssertUrl { .. }
            | Op::AssertSelector { .. }
            | Op::Pdf { .. }
            | Op::Read { .. }
            | Op::Links { .. }
            | Op::Extract { .. }
            | Op::CdpRaw { .. } => false,
        }
    }

    /// 需要 `window.__ab.resolveTarget` 的动作（0.6.0：目标解析收口到注入脚本）。
    pub fn needs_query_api(&self) -> bool {
        matches!(
            self,
            Op::Click { .. }
                | Op::Type { .. }
                | Op::Hover { .. }
                | Op::Highlight { .. }
                | Op::DblClick { .. }
                | Op::Drag { .. }
                | Op::Select { .. }
                | Op::Upload { .. }
                | Op::Read { .. }
                | Op::Links { .. }
                | Op::Extract { .. }
        )
    }
}

/// 执行结果：CLI 只按 `want_json` 选一种写法，不做二次加工。
#[derive(Debug, Clone)]
pub struct Reply {
    /// 与 CLI `--json` 完全一致的结构。
    pub json: Value,
    /// 非 `--json` 时的文本（前面可能多行）。
    pub human: String,
    /// 原样写出的文本（snapshot 紧凑文本 / 差分），不追加换行。
    pub raw: Option<String>,
}

impl Reply {
    /// 渲染成 stdout 的最终字节。
    pub fn render(&self, want_json: bool) -> String {
        if want_json {
            let mut text = serde_json::to_string(&self.json).unwrap_or_default();
            text.push('\n');
            return text;
        }
        match &self.raw {
            Some(raw) => raw.clone(),
            None => format!("{}\n", self.human.trim_end()),
        }
    }

    /// `--observe`：把动作期观测折进 `--json` 结构与人类可读文本。
    ///
    /// JSON 里加一个 `observe` 对象；文本模式在末行补一句 `观测: …`（没观测到东西就不加）。
    pub fn attach_observe(&mut self, observe: Value) {
        if let Some(obj) = self.json.as_object_mut() {
            obj.insert("observe".to_string(), observe.clone());
        }
        if self.raw.is_none() {
            if let Some(line) = crate::observe::human_line(&observe) {
                if !self.human.ends_with('\n') {
                    self.human.push('\n');
                }
                self.human.push_str(&line);
            }
        }
    }
}
