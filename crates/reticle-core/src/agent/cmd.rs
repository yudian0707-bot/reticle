//! 命令执行层：CLI 直连与「常驻 serve 转发」共用同一份实现。
//!
//! 一条命令在这里只做两件事：
//! 1. 在**已经打开**的 [`Session`] 上执行（不负责开/关 Space）；
//! 2. 产出一份 [`Reply`]，里面同时带 `--json` 结构与人类可读文本。
//!
//! 这样 serve 的 `/cmd/<name>` 路由和 CLI 的 `--direct` 路径走的是同一段代码，
//! 输出的字节一致性由结构保证，而不是靠两边各写一遍再祈祷一致。

use std::path::PathBuf;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::action::{self, Approval, ScrollSpec, Target};
use crate::cdp::CdpClient;
use crate::error::{AbError, Result};
use crate::snapshot::{self, Scope};
use crate::space::Session;
use crate::stability;

use super::Policy;

/// serve 能否直接接管的命令（`/cmd/<op>` 的 op 名与 CLI 子命令一一对应）。
///
/// 反序列化：`{"op": "<名字>", …}`（serde tag）。**新加的字段一律 `#[serde(default)]`**，
/// 免得旧客户端少传一个字段就整个 op 解析不出来。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "kebab-case")]
pub enum Op {
    Open {
        url: String,
    },
    Title,
    Url,
    Snapshot {
        format: String,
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
    },
    Click {
        target: String,
        /// 缺省 false：手写 `{"op":"click","target":"1000"}` 时不用非写 diff 不可
        #[serde(default)]
        diff: bool,
    },
    Type {
        target: String,
        text: String,
        #[serde(default)]
        diff: bool,
    },
    Press {
        key: String,
        #[serde(default)]
        diff: bool,
    },
    Scroll {
        direction: String,
        #[serde(default)]
        diff: bool,
    },
    Screenshot {
        out: Option<String>,
    },
    Evaluate {
        expression: String,
    },
    Tabs,
    /// `tab list|new|switch|close`（0.6.0）：多标签页管理。`Tabs` 保留为 `list` 的别名。
    Tab {
        /// list | new | switch | close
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
        params: Value,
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
    },
    /// 给 `<input type=file>` 设文件
    Upload {
        target: String,
        files: Vec<String>,
        #[serde(default)]
        diff: bool,
    },
    /// 处理 JS 对话框：`accept` / `dismiss`
    Dialog {
        action: String,
    },
    /// 在页面上下文里 `fetch()`
    Fetch {
        url: String,
        #[serde(default = "default_fetch_method")]
        method: String,
        #[serde(default)]
        body: Option<String>,
        #[serde(default)]
        headers: Vec<String>,
    },
    /// 按顺序执行一串 op（多步批量入口，在同一个 Space 上跑）
    Script {
        ops: Vec<Op>,
    },
}

/// `wait-for` 缺省超时（与 CLI `--timeout-ms` 的默认值一致）。
fn default_wait_timeout_ms() -> u64 {
    10_000
}

/// `highlight` 的缺省停留时间。
fn default_highlight_ms() -> u64 {
    800
}

/// `fetch` 的缺省方法。
fn default_fetch_method() -> String {
    "GET".to_string()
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
            Op::Evaluate { .. } => "evaluate",
            Op::Tabs => "tabs",
            Op::Tab { .. } => "tab",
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
        }
    }

    /// 有副作用（重放会改页面状态）。serve 转发只在「请求没发出去」时才回退。
    ///
    /// `hover` 也算：它不点击，但 mouseover 处理器照样能改页面（下拉菜单、懒加载）；
    /// `fetch` 更不用说（POST 重放就是重复下单）。宁可少重放一次，也别干两遍。
    pub fn has_side_effect(&self) -> bool {
        match self {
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

/// 打开会话**之前**就能判定的参数/策略错误。
///
/// 语义与 S1/S2 一致：参数错、域名被拦，都不该先把内核拉起来
/// （否则内核恰好起不来时，退出码会从 2/5 变成 3）。
pub fn precheck(policy: &Policy, op: &Op) -> Result<()> {
    match op {
        Op::Open { url } => {
            let target = crate::url::normalise(url);
            policy.check_url(&target)?;
        }
        Op::Snapshot {
            format,
            scope,
            root,
            ..
        } => {
            match format.to_ascii_lowercase().as_str() {
                "json" | "text" => {}
                other => {
                    return Err(AbError::BadArg(format!(
                        "--format 只支持 text 或 json，收到: {other}"
                    )))
                }
            }
            if matches!(root, Some(r) if r.trim().is_empty()) {
                return Err(AbError::BadArg(
                    "--root 不能为空（传 ref 或 CSS 选择器）".to_string(),
                ));
            }
            Scope::parse(scope)?;
        }
        Op::Click { target, .. } | Op::Type { target, .. } => {
            Target::parse(target)?;
        }
        Op::Scroll { direction, .. } => {
            ScrollSpec::parse(direction)?;
        }
        Op::CdpRaw { method, params, .. } => {
            if method.trim().is_empty() {
                return Err(AbError::BadArg("cdp_raw 需要 method".to_string()));
            }
            if !params.is_null() && !params.is_object() {
                return Err(AbError::BadArg(
                    "cdp_raw 的 params 必须是 JSON 对象".to_string(),
                ));
            }
        }
        Op::WaitFor {
            selector,
            text,
            fn_expr,
            url,
            ..
        } => {
            wait_target(
                selector.as_deref(),
                text.as_deref(),
                fn_expr.as_deref(),
                url.as_deref(),
            )?;
        }
        Op::Hover { target, .. }
        | Op::Highlight { target, .. }
        | Op::DblClick { target, .. }
        | Op::Select { target, .. } => {
            Target::parse(target)?;
        }
        Op::Drag { from, to, .. } => {
            Target::parse(from)?;
            Target::parse(to)?;
        }
        Op::Upload { target, files, .. } => {
            Target::parse(target)?;
            if files.is_empty() {
                return Err(AbError::BadArg(
                    "upload 至少需要一个文件（例：upload 21 ./logo.png）".to_string(),
                ));
            }
        }
        Op::Dialog { action } => {
            parse_dialog_action(action)?;
        }
        Op::Fetch {
            url,
            method,
            body,
            headers,
        } => {
            if url.trim().is_empty() {
                return Err(AbError::BadArg("fetch 需要 url".to_string()));
            }
            check_fetch_method(method)?;
            if body.is_some()
                && matches!(method.trim().to_ascii_uppercase().as_str(), "GET" | "HEAD")
            {
                return Err(AbError::BadArg(format!(
                    "fetch: {} 请求不能带 body（浏览器会拒绝）",
                    method.trim().to_ascii_uppercase()
                )));
            }
            action::parse_headers(headers)?;
        }
        // 批量入口：逐条先校验参数，别跑到第 5 条才发现第 2 条写错了。
        Op::Script { ops } => {
            for inner in ops {
                precheck(policy, inner)?;
            }
        }
        _ => {}
    }
    Ok(())
}

/// `wait-for` 的四种目标：**恰好**给一个（给两个就报参数错，别猜哪个是用户要的）。
///
/// 抽出来给 precheck 与 exec 共用 —— 两处判定必须一致，否则「提前报错」与
/// 「真的执行时报错」会给出不同的口径。
fn wait_target(
    selector: Option<&str>,
    text: Option<&str>,
    fn_expr: Option<&str>,
    url: Option<&str>,
) -> Result<super::WaitTarget> {
    let given = [
        selector.map(|_| "selector"),
        text.map(|_| "text"),
        fn_expr.map(|_| "fn"),
        url.map(|_| "url"),
    ];
    let chosen: Vec<&str> = given.iter().copied().flatten().collect();
    if chosen.len() != 1 {
        return Err(AbError::BadArg(format!(
            "wait-for 需要 --selector / --text / --fn / --url 四选一（收到 {} 个）",
            chosen.len()
        )));
    }
    // 空串一律拒：`--selector ""` 会让页面里的 querySelector 抛语法错，报成「页面坏了」。
    let non_empty = |value: &str, flag: &str| -> Result<String> {
        if value.trim().is_empty() {
            return Err(AbError::BadArg(format!("{flag} 不能为空")));
        }
        Ok(value.to_string())
    };
    match chosen[0] {
        "selector" => Ok(super::WaitTarget::Selector(non_empty(
            selector.unwrap_or_default(),
            "--selector",
        )?)),
        "text" => Ok(super::WaitTarget::Text(non_empty(
            text.unwrap_or_default(),
            "--text",
        )?)),
        "fn" => Ok(super::WaitTarget::Function(non_empty(
            fn_expr.unwrap_or_default(),
            "--fn",
        )?)),
        _ => Ok(super::WaitTarget::Url(non_empty(
            url.unwrap_or_default(),
            "--url",
        )?)),
    }
}

/// 处理 JS 对话框（`accept` / `dismiss`）：走**轻量通道**，不碰完整会话。
///
/// 对话框开着时渲染进程被 JS 阻塞，`Session::open` 里的 `Page.enable` /
/// `Runtime.enable` 等不到回应（实测卡满 20 s 超时），所以这里只连 browser ws +
/// attach page target 就发 `Page.handleJavaScriptDialog`（见
/// [`crate::space::DialogChannel`]）。CLI 直连与 MCP 入口都先调本函数，
/// 免得为了「处理一个弹框」先把内核会话卡住。
pub async fn exec_dialog_light(space: &str, op: &Op) -> Result<Reply> {
    match op {
        Op::Dialog { action } => run_dialog(space, action).await,
        other => Err(AbError::BadArg(format!(
            "exec_dialog_light 只处理 dialog，收到: {}",
            other.name()
        ))),
    }
}

/// `dialog` 的实际动作 + 返回形状（`exec` 与 [`exec_dialog_light`] 共用）。
async fn run_dialog(space: &str, raw_action: &str) -> Result<Reply> {
    let accept = parse_dialog_action(raw_action)?;
    crate::space::DialogChannel::connect(space)
        .await?
        .handle_dialog(accept)
        .await?;
    Ok(dialog_reply(space, accept))
}

/// 已有缓存会话时，直接用它与页面的连接发 `Page.handleJavaScriptDialog`。
///
/// 与 [`exec_dialog_light`] 的区别：不新建连接（`Page.enable` 早已由缓存会话做过），
/// 也不抢 `sess` 互斥锁 —— 弹框会把渲染进程卡住，锁可能正被一条长命令握着。
pub async fn dialog_with_client(
    client: &crate::cdp::CdpClient,
    space: &str,
    raw_action: &str,
) -> Result<Reply> {
    let accept = parse_dialog_action(raw_action)?;
    let verb = if accept { "接受" } else { "取消" };
    match client
        .page_call("Page.handleJavaScriptDialog", json!({ "accept": accept }))
        .await
    {
        Ok(_) => Ok(dialog_reply(space, accept)),
        Err(e) => {
            let text = e.to_string().to_lowercase();
            if text.contains("no dialog") || text.contains("not showing") {
                Err(AbError::Other(format!(
                    "当前没有打开的 JS 对话框，无法{verb}（对话框得由页面自己触发：alert / confirm / prompt）"
                )))
            } else {
                Err(e)
            }
        }
    }
}

/// 危险动作预检（不点击）：给 MCP 的 MRTR 第一轮与 click 共用。
pub async fn danger_of(session: &Session, raw_target: &str) -> Result<(bool, String)> {
    let target = Target::parse(raw_target)?;
    // ref 落在 iframe/OOPIF 里：probe 必须进那个 frame 跑（主世界找不到它的 ref）。
    if let Target::Ref(r) = &target {
        if let Some(fid) = session.state.frame_refs.get(r) {
            return action::probe_danger_in_frame(&session.client, fid, &target).await;
        }
    }
    action::probe_danger(
        &session.client,
        &target,
        session.state.snapshot_doc_id.as_deref(),
    )
    .await
}

/// `dialog` 的返回形状（两条路共用：api 成功后的 Reply）。
fn dialog_reply(space: &str, accept: bool) -> Reply {
    let action = if accept { "accept" } else { "dismiss" };
    Reply {
        json: json!({
            "ok": true,
            "space": space,
            "action": action,
            "accepted": accept,
        }),
        human: format!(
            "已{} JS 对话框（Page.handleJavaScriptDialog accept={accept}）",
            if accept { "接受" } else { "取消" }
        ),
        raw: None,
    }
}

/// `dialog accept|dismiss` → `true`（接受）/ `false`（取消）。
pub(crate) fn parse_dialog_action(raw: &str) -> Result<bool> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "accept" | "ok" | "true" => Ok(true),
        "dismiss" | "cancel" | "false" => Ok(false),
        other => Err(AbError::BadArg(format!(
            "dialog 只接受 accept 或 dismiss，收到: {other}"
        ))),
    }
}

/// `fetch --method` 只放行这几个（其余方法浏览器会拒，或者拼不出预检请求）。
fn check_fetch_method(method: &str) -> Result<()> {
    match method.trim().to_ascii_uppercase().as_str() {
        "GET" | "POST" | "PUT" | "PATCH" | "DELETE" | "HEAD" => Ok(()),
        other => Err(AbError::BadArg(format!(
            "fetch --method 只支持 GET/POST/PUT/PATCH/DELETE/HEAD，收到: {other}"
        ))),
    }
}

/// ref → 所属子 frame 的 frameId（主 frame 的 ref 返回 None）。
fn frame_of(session: &Session, target: &Target) -> Option<String> {
    match target {
        Target::Ref(r) => session.state.frame_refs.get(r).cloned(),
        // text= / xpath= / CSS 都只在主文档里解析（子 frame 的文本定位没有 ref 表可依）
        _ => None,
    }
}

/// 在已打开的会话上执行一条命令。
///
/// 前后各做一次 allowlist 落点校验（只在配置了 allowlist 时生效）：
/// - 进入前：上一次动作或页面脚本可能已经把页面带出白名单（例如 `setTimeout(() => location=…)`）；
/// - 动作后：点击链接 / JS 跳转越界 → 把页面拉回 `about:blank` 并返回安全闸门错误。
pub async fn exec(
    session: &mut Session,
    space: &str,
    policy: &Policy,
    approve: Approval,
    op: Op,
) -> Result<Reply> {
    // 人工接管（0.6.0）：GUI 里点了「接管中」时，有副作用的动作先挂起等交还，
    // 超时返回 paused_by_human（绝不偷偷点下去抢用户的鼠标）。
    if op.has_side_effect() {
        crate::pause::wait_if_paused(space).await?;
    }
    // 动作探针收口：确保页面里有 `window.__ab.resolveTarget`（没有就补注一次引擎）。
    if op.needs_query_api() {
        action::ensure_query_api(&session.client).await?;
    }
    guard_landing(policy, session).await?;
    // `--observe`：动作前订阅 CDP 事件，动作后把「期间发生了什么」折进返回体。
    let observer = if policy.observe {
        Some(crate::observe::Observer::start_for(&session.client, Some(space.to_string())).await)
    } else {
        None
    };
    let mut reply = exec_op(session, space, policy, approve, op).await?;
    guard_landing(policy, session).await?;
    if let Some(obs) = observer {
        reply.attach_observe(obs.finish().await);
    }
    Ok(reply)
}

/// allowlist 开启时校验当前落点；越界就把页面拉回 `about:blank` 并返回安全闸门错误。
async fn guard_landing(policy: &Policy, session: &mut Session) -> Result<()> {
    if !policy.is_enabled() {
        return Ok(());
    }
    let url = session.client.current_url().await.unwrap_or_default();
    if url.is_empty() || url == "about:blank" {
        return Ok(());
    }
    if let Err(err) = policy.check_url(&url) {
        let _ = session.client.navigate("about:blank").await;
        return Err(err);
    }
    Ok(())
}

async fn exec_op(
    session: &mut Session,
    space: &str,
    policy: &Policy,
    approve: Approval,
    op: Op,
) -> Result<Reply> {
    match op {
        Op::Open { url } => exec_open(session, space, policy, &url).await,
        Op::Title => {
            let value = session.client.current_title().await?;
            session.touch()?;
            Ok(Reply {
                json: json!({"ok": true, "space": space, "title": value}),
                human: value,
                raw: None,
            })
        }
        Op::Url => {
            let value = session.client.current_url().await?;
            session.touch()?;
            Ok(Reply {
                json: json!({"ok": true, "space": space, "url": value}),
                human: value,
                raw: None,
            })
        }
        Op::Snapshot {
            format,
            scope,
            diff,
            raw_clickable,
            root,
            no_closed_shadow,
        } => {
            let opts = snapshot::Options {
                scope: Scope::parse(&scope)?,
                diff,
                raw_clickable,
                root,
                no_closed_shadow,
            };
            exec_snapshot(session, space, &format, opts).await
        }
        Op::Click { target, diff } => {
            let raw_target = target.clone();
            let target = Target::parse(&target)?;
            let before = page_ids(&session.client).await;
            let frame = frame_of(session, &target);
            let outcome = match frame {
                Some(fid) => {
                    action::click_in_frame(&session.client, &fid, &target, approve, space).await?
                }
                None => {
                    action::click(
                        &session.client,
                        &target,
                        session.state.snapshot_doc_id.as_deref(),
                        approve,
                        space,
                    )
                    .await?
                }
            };
            session.touch()?;
            if diff {
                return exec_diff(session, space).await;
            }
            let new_tabs = new_tabs_json(&session.client, &before).await;
            Ok(Reply {
                json: json!({
                    "ok": true,
                    "space": space,
                    "target": raw_target,
                    "mode": outcome.mode,
                    "tag": outcome.tag,
                    "name": outcome.name,
                    "danger": outcome.danger,
                    "danger_reason": outcome.danger_reason,
                    "new_tabs": new_tabs,
                }),
                human: format!(
                    "已点击 {} · {}<{}> {}",
                    target.describe(),
                    outcome.mode,
                    outcome.tag,
                    outcome.name
                ),
                raw: None,
            })
        }
        Op::Type { target, text, diff } => {
            let raw_target = target.clone();
            let target = Target::parse(&target)?;
            let frame = frame_of(session, &target);
            let value = match frame {
                Some(fid) => action::type_in_frame(&session.client, &fid, &target, &text).await?,
                None => {
                    action::type_text(
                        &session.client,
                        &target,
                        &text,
                        session.state.snapshot_doc_id.as_deref(),
                    )
                    .await?
                }
            };
            session.touch()?;
            if diff {
                return exec_diff(session, space).await;
            }
            Ok(Reply {
                json: json!({"ok": true, "space": space, "target": raw_target, "value": value}),
                human: format!("已输入到 {}: {:?}", target.describe(), value),
                raw: None,
            })
        }
        Op::Press { key, diff } => {
            action::press(&session.client, &key).await?;
            session.touch()?;
            if diff {
                return exec_diff(session, space).await;
            }
            Ok(Reply {
                json: json!({"ok": true, "space": space, "key": key}),
                human: format!("已按键: {key}"),
                raw: None,
            })
        }
        Op::Scroll { direction, diff } => {
            let spec = ScrollSpec::parse(&direction)?;
            let outcome = action::scroll(&session.client, spec).await?;
            session.touch()?;
            if diff {
                return exec_diff(session, space).await;
            }
            Ok(Reply {
                json: json!({
                    "ok": true,
                    "space": space,
                    "before": outcome.before,
                    "after": outcome.after,
                    "max": outcome.max,
                    "via_wheel": outcome.via_wheel,
                }),
                human: format!(
                    "滚动: {} -> {}（可滚上限 {}）{}",
                    outcome.before,
                    outcome.after,
                    outcome.max,
                    if outcome.via_wheel {
                        " · 鼠标滚轮回退"
                    } else {
                        ""
                    }
                ),
                raw: None,
            })
        }
        Op::Screenshot { out } => {
            let out: Option<PathBuf> = out.map(PathBuf::from);
            let path = action::screenshot(&session.client, out.as_deref(), space).await?;
            session.touch()?;
            let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
            Ok(Reply {
                json: json!({"ok": true, "space": space, "path": path.display().to_string(), "bytes": size}),
                human: format!("截图: {}（{size} 字节）", path.display()),
                raw: None,
            })
        }
        Op::Evaluate { expression } => {
            let value = session.client.evaluate(&expression).await?;
            session.touch()?;
            let human = match &value {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            };
            Ok(Reply {
                json: json!({"ok": true, "space": space, "value": value}),
                human,
                raw: None,
            })
        }
        Op::Tabs => exec_tabs(session, space).await,
        Op::Tab {
            action,
            target,
            url,
        } => {
            exec_tab(
                session,
                space,
                policy,
                &action,
                target.as_deref(),
                url.as_deref(),
            )
            .await
        }
        Op::WaitFor {
            selector,
            text,
            fn_expr,
            url,
            timeout_ms,
        } => {
            let target = wait_target(
                selector.as_deref(),
                text.as_deref(),
                fn_expr.as_deref(),
                url.as_deref(),
            )?;
            exec_wait_for(session, space, target, timeout_ms).await
        }
        Op::Hover { target, diff } => {
            let raw_target = target.clone();
            let target = Target::parse(&target)?;
            let point = action::hover(
                &session.client,
                &target,
                session.state.snapshot_doc_id.as_deref(),
            )
            .await?;
            session.touch()?;
            if diff {
                return exec_diff(session, space).await;
            }
            Ok(Reply {
                json: json!({
                    "ok": true,
                    "space": space,
                    "target": raw_target,
                    "x": point.x,
                    "y": point.y,
                    "tag": point.tag,
                    "name": point.name,
                }),
                human: format!(
                    "已悬停 {} · <{}> {}（{}, {}）",
                    target.describe(),
                    point.tag,
                    point.name,
                    point.x.round(),
                    point.y.round()
                ),
                raw: None,
            })
        }
        Op::Highlight {
            target,
            duration_ms,
        } => {
            let raw_target = target.clone();
            let target = Target::parse(&target)?;
            let outcome = action::highlight(
                &session.client,
                &target,
                session.state.snapshot_doc_id.as_deref(),
                duration_ms,
            )
            .await?;
            session.touch()?;
            Ok(Reply {
                json: json!({
                    "ok": true,
                    "space": space,
                    "target": raw_target,
                    "tag": outcome.tag,
                    "name": outcome.name,
                    "w": outcome.width,
                    "h": outcome.height,
                    "duration_ms": duration_ms,
                }),
                human: format!(
                    "已高亮 {} · <{}> {}（{} ms，Overlay 叠加层，不改页面 DOM）",
                    target.describe(),
                    outcome.tag,
                    outcome.name,
                    duration_ms
                ),
                raw: None,
            })
        }
        Op::DblClick { target, diff } => {
            let raw_target = target.clone();
            let target = Target::parse(&target)?;
            let outcome = action::dblclick(
                &session.client,
                &target,
                session.state.snapshot_doc_id.as_deref(),
                approve,
                space,
            )
            .await?;
            session.touch()?;
            if diff {
                return exec_diff(session, space).await;
            }
            Ok(Reply {
                json: json!({
                    "ok": true,
                    "space": space,
                    "target": raw_target,
                    "mode": outcome.mode,
                    "tag": outcome.tag,
                    "name": outcome.name,
                    "danger": outcome.danger,
                    "danger_reason": outcome.danger_reason,
                }),
                human: format!(
                    "已双击 {} · {}<{}> {}",
                    target.describe(),
                    outcome.mode,
                    outcome.tag,
                    outcome.name
                ),
                raw: None,
            })
        }
        Op::Drag { from, to, diff } => {
            let from_target = Target::parse(&from)?;
            let to_target = Target::parse(&to)?;
            let outcome = action::drag(&session.client, &from_target, &to_target).await?;
            session.touch()?;
            if diff {
                return exec_diff(session, space).await;
            }
            Ok(Reply {
                json: json!({
                    "ok": true,
                    "space": space,
                    "from": from,
                    "to": to,
                    "from_point": {"x": outcome.from_x, "y": outcome.from_y},
                    "to_point": {"x": outcome.to_x, "y": outcome.to_y},
                    "from_tag": outcome.from_tag,
                    "from_name": outcome.from_name,
                    "to_tag": outcome.to_tag,
                    "to_name": outcome.to_name,
                    "steps": outcome.steps,
                }),
                human: format!(
                    "已拖拽 {} <{}> → {} <{}>（{},{} → {},{}，{} 步按住移动）",
                    from_target.describe(),
                    outcome.from_tag,
                    to_target.describe(),
                    outcome.to_tag,
                    outcome.from_x.round(),
                    outcome.from_y.round(),
                    outcome.to_x.round(),
                    outcome.to_y.round(),
                    outcome.steps
                ),
                raw: None,
            })
        }
        Op::Select {
            target,
            value,
            diff,
        } => {
            let raw_target = target.clone();
            let target = Target::parse(&target)?;
            let outcome = action::select_option(
                &session.client,
                &target,
                &value,
                session.state.snapshot_doc_id.as_deref(),
            )
            .await?;
            session.touch()?;
            if diff {
                return exec_diff(session, space).await;
            }
            Ok(Reply {
                json: json!({
                    "ok": true,
                    "space": space,
                    "target": raw_target,
                    "value": outcome.value,
                    "label": outcome.label,
                    "index": outcome.index,
                }),
                human: format!(
                    "已选中 {} 的 option: {}（value={:?}，第 {} 项）",
                    target.describe(),
                    outcome.label,
                    outcome.value,
                    outcome.index
                ),
                raw: None,
            })
        }
        Op::Upload {
            target,
            files,
            diff,
        } => {
            let raw_target = target.clone();
            let target = Target::parse(&target)?;
            let paths: Vec<PathBuf> = files.iter().map(PathBuf::from).collect();
            let outcome = action::upload(
                &session.client,
                &target,
                &paths,
                session.state.snapshot_doc_id.as_deref(),
            )
            .await?;
            session.touch()?;
            if diff {
                return exec_diff(session, space).await;
            }
            Ok(Reply {
                json: json!({
                    "ok": true,
                    "space": space,
                    "target": raw_target,
                    "count": outcome.count,
                    "names": outcome.names,
                    "multiple": outcome.multiple,
                }),
                human: format!(
                    "已设置 {} 的文件（{} 个，回读 input.files = {}）：{}",
                    target.describe(),
                    paths.len(),
                    outcome.count,
                    outcome.names.join(", ")
                ),
                raw: None,
            })
        }
        Op::Dialog { action: raw_action } => {
            // 会话已经建好的这条路上直接发 CDP：常驻 serve 的缓存会话「早就 enable 过
            // Page」，浏览器才把弹框交给它（新建会话在弹框开着时会卡在 Page.enable）。
            let accept = parse_dialog_action(&raw_action)?;
            action::dialog(&session.client, accept).await?;
            session.touch()?;
            Ok(dialog_reply(space, accept))
        }
        Op::Fetch {
            url,
            method,
            body,
            headers,
        } => {
            check_fetch_method(&method)?;
            let method = method.trim().to_ascii_uppercase();
            if body.is_some() && matches!(method.as_str(), "GET" | "HEAD") {
                return Err(AbError::BadArg(format!(
                    "fetch: {method} 请求不能带 body（浏览器会拒绝）"
                )));
            }
            let outcome =
                action::fetch(&session.client, &url, &method, body.as_deref(), &headers).await?;
            session.touch()?;
            let human = format!(
                "fetch {method} {url} → {}（{}）{}，正文 {} 字符{}",
                outcome.status,
                if outcome.content_type.is_empty() {
                    "content-type 未给出"
                } else {
                    &outcome.content_type
                },
                if outcome.status_ok { " ok" } else { "" },
                outcome.text.chars().count(),
                if outcome.truncated {
                    "（已截断）"
                } else {
                    ""
                }
            );
            Ok(Reply {
                json: json!({
                    "ok": true,
                    "space": space,
                    "url": outcome.url,
                    "request_url": url,
                    "method": method,
                    "status": outcome.status,
                    "status_ok": outcome.status_ok,
                    "content_type": outcome.content_type,
                    "json": outcome.json,
                    "text": outcome.text,
                    "truncated": outcome.truncated,
                }),
                human,
                raw: None,
            })
        }
        Op::Script { ops } => exec_script(session, space, policy, approve, ops).await,
        Op::CdpRaw {
            method,
            params,
            browser,
        } => {
            if method.trim().is_empty() {
                return Err(AbError::BadArg("cdp_raw 需要 method".to_string()));
            }
            if !params.is_null() && !params.is_object() {
                return Err(AbError::BadArg(
                    "cdp_raw 的 params 必须是 JSON 对象".to_string(),
                ));
            }
            let params = if params.is_null() { json!({}) } else { params };
            let page = !browser;
            let result = if page {
                session.client.page_call(&method, params).await?
            } else {
                session.client.browser_call(&method, params).await?
            };
            session.touch()?;
            let value = json!({
                "ok": true,
                "space": space,
                "method": method,
                "page": page,
                "result": result,
            });
            let human = serde_json::to_string_pretty(&value["result"]).unwrap_or_default();
            Ok(Reply {
                json: value,
                human,
                raw: None,
            })
        }
    }
}

async fn exec_open(
    session: &mut Session,
    space: &str,
    policy: &Policy,
    raw_url: &str,
) -> Result<Reply> {
    let target = crate::url::normalise(raw_url);
    policy.check_url(&target)?;
    let before = page_ids(&session.client).await;
    session.client.navigate(&target).await?;
    let settle = stability::wait(&session.client, stability::SettleOptions::open()).await;
    let notices = stability::notices(&session.client)
        .await
        .unwrap_or_default();
    let title = session.client.current_title().await.unwrap_or_default();
    let final_url = session.client.current_url().await.unwrap_or_default();
    session.touch()?;

    let kernel = json!({
        "pid": session.kernel.pid,
        "port": session.kernel.port,
        "version": session.kernel.version,
        "reused": session.kernel.reused,
    });
    let messages = notices.messages();
    let mut human = format!(
        "已打开: {final_url}\n标题: {}\n内核: pid={} port={} v{}{}\n页面: {}",
        if title.is_empty() { "(空)" } else { &title },
        session.kernel.pid,
        session.kernel.port,
        session.kernel.version,
        if session.kernel.reused {
            " (复用)"
        } else {
            " (新启动)"
        },
        settle.describe()
    );
    let new_tabs = new_tabs_json(&session.client, &before).await;
    let ready_timed_out = session.client.ready_timed_out();
    for msg in &messages {
        human.push_str(&format!("\n注意: {msg}"));
    }
    if ready_timed_out {
        human.push_str("\n注意: 页面 readyState 等待超时（ready_timed_out），内容可能仍在加载");
    }
    Ok(Reply {
        json: json!({
            "ok": true,
            "space": space,
            "url": final_url,
            "title": title,
            "kernel": kernel,
            "settle": settle.to_json(),
            "notices": notices.to_json(),
            "ready_timed_out": ready_timed_out,
            "new_tabs": new_tabs,
        }),
        human,
        raw: None,
    })
}

async fn exec_snapshot(
    session: &mut Session,
    space: &str,
    format: &str,
    opts: snapshot::Options,
) -> Result<Reply> {
    let _ = space;
    match format.to_ascii_lowercase().as_str() {
        "json" | "text" => {}
        other => {
            return Err(AbError::BadArg(format!(
                "--format 只支持 text 或 json，收到: {other}"
            )))
        }
    }
    let diff = opts.diff;
    session.ensure_snapshot().await?;
    let settle = stability::wait(&session.client, stability::SettleOptions::snapshot()).await;
    let mut snap = snapshot::capture(&session.client, opts).await?;
    attach_settle(&mut snap.stats, &settle);
    session.remember_snapshot_doc(&snap.doc_id);
    session.remember_frame_refs(&snap.frame_refs);
    session.touch()?;

    let mut raw = if diff {
        Some(render_diff(&snap))
    } else {
        Some(snap.to_text())
    };
    // WebMCP 公告：页面注册了工具就在快照末尾加一行（没有就不加）。
    if let Some(text) = raw.as_mut() {
        if let Some(line) = crate::webmcp::hint_session(session).await {
            text.push('\n');
            text.push_str(&line);
        }
    }
    Ok(Reply {
        json: snap.to_json(),
        human: String::new(),
        raw,
    })
}

/// 动作后的差分（`--diff`）。
async fn exec_diff(session: &mut Session, space: &str) -> Result<Reply> {
    session.ensure_snapshot().await?;
    let snap = snapshot::capture(
        &session.client,
        snapshot::Options {
            scope: Scope::Page,
            diff: true,
            ..Default::default()
        },
    )
    .await?;
    session.remember_snapshot_doc(&snap.doc_id);
    session.remember_frame_refs(&snap.frame_refs);
    Ok(Reply {
        json: json!({
            "ok": true,
            "space": space,
            "unchanged": snap.unchanged(),
            "diff": snap.diff,
            "diff_text": snap.diff_text,
            "url": snap.url,
        }),
        human: String::new(),
        raw: Some(render_diff(&snap)),
    })
}

async fn exec_tabs(session: &mut Session, space: &str) -> Result<Reply> {
    let current = session.client.target_id().to_string();
    let targets = session.client.list_targets().await?;
    session.touch()?;
    let tabs: Vec<Value> = targets
        .iter()
        .filter(|t| t.kind == "page")
        .map(|t| {
            json!({
                "id": t.target_id,
                "url": t.url,
                "title": t.title,
                "current": t.target_id == current,
            })
        })
        .collect();
    let value = json!({"ok": true, "space": space, "count": tabs.len(), "tabs": tabs});
    let mut human = format!(
        "Space `{space}` 共 {} 个标签页",
        value["count"].as_u64().unwrap_or(0)
    );
    if let Some(tabs) = value["tabs"].as_array() {
        for tab in tabs {
            human.push_str(&format!(
                "\n{} {:<44} {}",
                if tab["current"].as_bool().unwrap_or(false) {
                    "*"
                } else {
                    " "
                },
                tab["title"].as_str().unwrap_or(""),
                tab["url"].as_str().unwrap_or("")
            ));
        }
    }
    Ok(Reply {
        json: value,
        human,
        raw: None,
    })
}

/// 当前所有 page target 的 id（顺序 = CDP 返回顺序，用于 `new_tabs` 差集）。
async fn page_ids(client: &CdpClient) -> Vec<String> {
    client
        .list_targets()
        .await
        .map(|targets| {
            targets
                .into_iter()
                .filter(|t| t.kind == "page")
                .map(|t| t.target_id)
                .collect()
        })
        .unwrap_or_default()
}

/// `click` / `open` 之后新出现的 page target（`target="_blank"` 等）。
/// 只提示、不自动切走——切换由 agent 显式 `tab switch` 决定，保持确定性。
async fn new_tabs_json(client: &CdpClient, before: &[String]) -> Vec<Value> {
    let after = client.list_targets().await.unwrap_or_default();
    after
        .into_iter()
        .filter(|t| t.kind == "page" && !before.iter().any(|id| id == &t.target_id))
        .map(|t| json!({"id": t.target_id, "url": t.url, "title": t.title}))
        .collect()
}

/// 把当前会话切到另一个标签页：重新 attach（同一条 WS），并让状态文件指向它。
async fn switch_to(session: &mut Session, target_id: &str) -> Result<()> {
    let mut client = session.client.clone();
    client.attach_page_ex(Some(target_id), false).await?;
    session.client = client;
    session.state.target_id = Some(target_id.to_string());
    // 新标签页 = 新文档：旧 doc_id / frame 表 / 注入脚本 id 一律作废。
    session.state.snapshot_doc_id = None;
    session.state.snapshot_script_id = None;
    session.state.frame_refs.clear();
    session.touch()?;
    Ok(())
}

/// 解析 `tab switch` 的目标：1-based 序号 / targetId（可前缀）/ url 或标题片段。
async fn resolve_tab(session: &Session, want: &str) -> Result<String> {
    let want = want.trim();
    if want.is_empty() {
        return Err(AbError::BadArg("tab 目标不能为空".to_string()));
    }
    let pages: Vec<_> = session
        .client
        .list_targets()
        .await?
        .into_iter()
        .filter(|t| t.kind == "page")
        .collect();
    if let Ok(idx) = want.parse::<usize>() {
        if idx >= 1 && idx <= pages.len() {
            return Ok(pages[idx - 1].target_id.clone());
        }
        return Err(AbError::BadArg(format!(
            "tab 序号 {idx} 越界（共 {} 个标签页，序号从 1 开始）",
            pages.len()
        )));
    }
    if let Some(t) = pages.iter().find(|t| t.target_id == want) {
        return Ok(t.target_id.clone());
    }
    if let Some(t) = pages.iter().find(|t| t.target_id.starts_with(want)) {
        return Ok(t.target_id.clone());
    }
    if let Some(t) = pages
        .iter()
        .find(|t| t.url.contains(want) || t.title.contains(want))
    {
        return Ok(t.target_id.clone());
    }
    Err(AbError::BadArg(format!(
        "没有匹配的标签页: {want}（用 `tab list` 看看有哪些）"
    )))
}

/// `tab` 的统一返回体：动作 + 当前标签页 + 全部 page target。
async fn tab_reply(
    session: &mut Session,
    space: &str,
    action: &str,
    target: Option<String>,
) -> Result<Reply> {
    session.touch()?;
    let current = session.client.target_id().to_string();
    let targets = session.client.list_targets().await.unwrap_or_default();
    let tabs: Vec<Value> = targets
        .iter()
        .filter(|t| t.kind == "page")
        .map(|t| {
            json!({
                "id": t.target_id,
                "url": t.url,
                "title": t.title,
                "current": t.target_id == current,
            })
        })
        .collect();
    let human = format!("tab {action}: 当前 {current}（共 {} 个标签页）", tabs.len());
    Ok(Reply {
        json: json!({
            "ok": true,
            "space": space,
            "action": action,
            "target": target,
            "current": current,
            "count": tabs.len(),
            "tabs": tabs,
        }),
        human,
        raw: None,
    })
}

/// `tab list|new|switch|close`（0.6.0）。
async fn exec_tab(
    session: &mut Session,
    space: &str,
    policy: &Policy,
    action: &str,
    target: Option<&str>,
    url: Option<&str>,
) -> Result<Reply> {
    match action.trim().to_ascii_lowercase().as_str() {
        "" | "list" => exec_tabs(session, space).await,
        "new" => {
            let want = url.map(crate::url::normalise);
            if let Some(target) = want.as_deref() {
                policy.check_url(target)?;
            }
            let id = session
                .client
                .create_target(want.as_deref().unwrap_or("about:blank"))
                .await?;
            switch_to(session, &id).await?;
            // `Target.createTarget` 刚返回时地址栏可能还是 about:blank；显式导航兜底，
            // 保证 `tab new <url>` 返回时页面已经在目标地址上。
            if let Some(target) = want.as_deref().filter(|u| *u != "about:blank") {
                let current = session.client.current_url().await.unwrap_or_default();
                if current != target {
                    session.client.navigate(target).await?;
                }
            }
            tab_reply(session, space, "new", Some(id)).await
        }
        "switch" => {
            let want = target.ok_or_else(|| {
                AbError::BadArg("tab switch 需要 <序号|targetId|url片段>".to_string())
            })?;
            let id = resolve_tab(session, want).await?;
            switch_to(session, &id).await?;
            tab_reply(session, space, "switch", Some(id)).await
        }
        "close" => {
            let id = match target.map(str::trim).filter(|w| !w.is_empty()) {
                Some(w) => resolve_tab(session, w).await?,
                None => session.client.target_id().to_string(),
            };
            let closing_current = id == session.client.target_id();
            session
                .client
                .browser_call("Target.closeTarget", json!({ "targetId": id }))
                .await?;
            if closing_current {
                let remaining = page_ids(&session.client).await;
                if let Some(next) = remaining.first() {
                    switch_to(session, next).await?;
                } else {
                    let fresh = session.client.create_target("about:blank").await?;
                    switch_to(session, &fresh).await?;
                }
            }
            tab_reply(session, space, "close", Some(id)).await
        }
        other => Err(AbError::BadArg(format!(
            "tab 只支持 list/new/switch/close，收到: {other}"
        ))),
    }
}

async fn exec_wait_for(
    session: &mut Session,
    space: &str,
    target: super::WaitTarget,
    timeout_ms: u64,
) -> Result<Reply> {
    let started = Instant::now();
    let timeout = Duration::from_millis(timeout_ms);
    let deadline = started + timeout;
    let mut last_touch = Instant::now();
    // 保活间隔：最多 5s，且不超过 TTL 的一半（RETICLE_TTL_SECS=5 时每 2.5s 刷一次）。
    let keepalive = Duration::from_secs(5).min(crate::reaper::ttl_from_env() / 2);
    loop {
        // 长时间轮询时保活：RETICLE_TTL_SECS 很小时 reaper 会把正在 wait-for 的内核杀掉。
        if last_touch.elapsed() >= keepalive {
            session.touch()?;
            last_touch = Instant::now();
        }
        let expr = match &target {
            super::WaitTarget::Selector(sel) => format!(
                "!!document.querySelector({})",
                serde_json::to_string(sel).unwrap_or_else(|_| "\"\"".to_string())
            ),
            super::WaitTarget::Text(text) => format!(
                "!!document.body && document.body.innerText.includes({})",
                serde_json::to_string(text).unwrap_or_else(|_| "\"\"".to_string())
            ),
            // 用户给的表达式自己可能抛错（元素还没出现）：抛错一律当「还没到」，
            // 继续轮询到超时，而不是把一次未命中的求值变成命令失败。
            super::WaitTarget::Function(expr) => format!(
                "(() => {{ try {{ return !!({expr}); }} catch (e) {{ return false; }} }})()"
            ),
            super::WaitTarget::Url(substr) => format!(
                "String(location.href || '').includes({})",
                serde_json::to_string(substr).unwrap_or_else(|_| "\"\"".to_string())
            ),
        };
        // 用户 fn 跑主世界（例外，语义与 `reticle evaluate` 一致）；selector/text/url
        // 只用标准 DOM API，走引擎 isolated world，不受页面主世界投毒影响。
        // 单次求值最多占 min(剩余时间, 1s)：页面 JS 死循环时也能按时以超时（退出码 4）返回。
        let budget = deadline
            .saturating_duration_since(Instant::now())
            .min(Duration::from_secs(1));
        let evaluated: Option<crate::error::Result<Value>> = tokio::time::timeout(budget, async {
            if matches!(&target, super::WaitTarget::Function(_)) {
                session.client.evaluate(&expr).await
            } else {
                session.client.evaluate_isolated(&expr).await
            }
        })
        .await
        .ok();
        let found = match evaluated {
            Some(Ok(value)) => value.as_bool().unwrap_or(false),
            Some(Err(e)) => return Err(e),
            None => false,
        };
        if found {
            let waited_ms = started.elapsed().as_millis() as u64;
            session.touch()?;
            let value = match &target {
                super::WaitTarget::Selector(sel) => {
                    json!({"ok": true, "space": space, "selector": sel, "waited_ms": waited_ms})
                }
                super::WaitTarget::Text(text) => {
                    json!({"ok": true, "space": space, "text": text, "waited_ms": waited_ms})
                }
                super::WaitTarget::Function(expr) => {
                    json!({"ok": true, "space": space, "fn": expr, "waited_ms": waited_ms})
                }
                super::WaitTarget::Url(substr) => {
                    json!({"ok": true, "space": space, "url": substr, "waited_ms": waited_ms})
                }
            };
            let human = format!(
                "已就绪（{waited_ms} ms）：{}",
                value["selector"]
                    .as_str()
                    .map(|s| format!("selector={s}"))
                    .or_else(|| value["text"].as_str().map(|t| format!("text={t:?}")))
                    .or_else(|| value["fn"].as_str().map(|f| format!("fn={f}")))
                    .or_else(|| value["url"].as_str().map(|u| format!("url~{}", u)))
                    .unwrap_or_default()
            );
            return Ok(Reply {
                json: value,
                human,
                raw: None,
            });
        }
        if Instant::now() >= deadline {
            let what = match &target {
                super::WaitTarget::Selector(sel) => format!("选择器 {sel}"),
                super::WaitTarget::Text(text) => format!("文本 {text:?}"),
                super::WaitTarget::Function(expr) => format!("表达式 {expr}"),
                super::WaitTarget::Url(substr) => format!("URL 包含 {substr:?}"),
            };
            return Err(AbError::ElementNotFound(format!(
                "wait_for 超时（{} ms）：{} 没出现",
                timeout.as_millis(),
                what
            )));
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// 多步批量入口：按顺序在同一个会话上执行一串 op。
///
/// * 每条的结果收集进 `--json` 的数组（每个元素就是那条 op 自己的 JSON，另加
///   `"op"` 字段标明是哪条命令）；
/// * 人类可读输出逐条打印（`#1 <op>` + 那条 op 自己的渲染）；
/// * **遇到失败立刻停**并把错误原样抛出 —— 退出码就是失败那条 op 的退出码
///   （2 参数错 / 4 元素未找到 / 5 被闸门拒），调用方据此知道自己停在第几步。
async fn exec_script(
    session: &mut Session,
    space: &str,
    policy: &Policy,
    approve: Approval,
    ops: Vec<Op>,
) -> Result<Reply> {
    let mut results: Vec<Value> = Vec::with_capacity(ops.len());
    let mut human_lines: Vec<String> = Vec::new();
    for (index, op) in ops.into_iter().enumerate() {
        let name = op.name();
        // 每条都先过 precheck：参数错在拉起别的东西之前就报，错误位置也精确到第几条。
        precheck(policy, &op).map_err(|e| step_error(e, index, name))?;
        // Box::pin：exec 与 exec_script 互相调用（script 里可以再套 script），
        // 递归的 async fn 必须用 Box 打断，否则 future 大小无限。
        let reply = Box::pin(exec(session, space, policy, approve, op))
            .await
            .map_err(|e| step_error(e, index, name))?;
        let mut entry = reply.json.clone();
        if let Some(obj) = entry.as_object_mut() {
            obj.insert("op".to_string(), json!(name));
        }
        results.push(entry);
        let rendered = reply.render(false);
        human_lines.push(format!("#{} {name}", index + 1));
        human_lines.push(rendered.trim_end().to_string());
    }
    Ok(Reply {
        json: Value::Array(results),
        human: String::new(),
        raw: Some(format!("{}\n", human_lines.join("\n"))),
    })
}

/// 给批量执行的错误加上「第几步、哪条命令」的前缀（错误类型保持不变，退出码语义不变）。
fn step_error(err: AbError, index: usize, name: &str) -> AbError {
    let prefix = format!("script 第 {} 步（{name}）: ", index + 1);
    match err {
        AbError::BadArg(msg) => AbError::BadArg(format!("{prefix}{msg}")),
        AbError::ElementNotFound(msg) => AbError::ElementNotFound(format!("{prefix}{msg}")),
        AbError::Policy(msg) => AbError::Policy(format!("{prefix}{msg}")),
        AbError::Kernel(msg) => AbError::Kernel(format!("{prefix}{msg}")),
        AbError::Cdp(msg) => AbError::Cdp(format!("{prefix}{msg}")),
        AbError::Other(msg) => AbError::Other(format!("{prefix}{msg}")),
        other => other,
    }
}

/// 差分的人类可读输出：三条规则
/// * 无变化 → 就是一行 `unchanged`（要求 5 的硬要求，不能被「空输出」糊过去）；
/// * 有基线 → 只打变化部分；
/// * 页面换了（新文档没有基线）→ 退化成整页快照，避免 agent 以为「页面没变」。
fn render_diff(snap: &snapshot::Snapshot) -> String {
    let first = snap
        .diff
        .as_ref()
        .and_then(|d| d.get("first"))
        .and_then(Value::as_bool)
        .unwrap_or(true);
    match snap.diff_text() {
        Some(text) if !first => format!("{text}\n"),
        _ => format!(
            "# 页面已切换（新文档没有差分基线），下面是整页快照\n{}",
            snap.to_text()
        ),
    }
}

/// 把稳定判定的结果塞进快照 stats（`stats.settle`）。
///
/// 只进 JSON，不动紧凑文本：文本要与「上一次快照」逐字节可比（`--diff`/幂等），
/// 往里加一行时间戳式的东西会让每次快照都「变了」。
fn attach_settle(stats: &mut Value, settle: &stability::SettleReport) {
    if let Some(obj) = stats.as_object_mut() {
        obj.insert("settle".to_string(), settle.to_json());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(json_text: &str) -> Op {
        serde_json::from_str(json_text).unwrap_or_else(|e| panic!("解析失败 {json_text}: {e}"))
    }

    #[test]
    fn new_ops_deserialize_from_json() {
        // serve `/cmd/<op>` 与 `script` 的请求体都是这种形状（serde tag = op）。
        let op = parse(r#"{"op":"hover","target":"1000"}"#);
        assert_eq!(op.name(), "hover");
        assert!(op.has_side_effect());
        let op = parse(r#"{"op":"dblclick","target":"text=登录","diff":true}"#);
        assert_eq!(op.name(), "dblclick");
        let op = parse(r#"{"op":"drag","from":"21","to":"xpath=//div[@id='drop']"}"#);
        assert_eq!(op.name(), "drag");
        let op = parse(r#"{"op":"select","target":"21","value":"cn"}"#);
        assert_eq!(op.name(), "select");
        let op = parse(r#"{"op":"upload","target":"21","files":["a.png","b.png"]}"#);
        assert_eq!(op.name(), "upload");
        assert!(matches!(op, Op::Upload { ref files, .. } if files.len() == 2));
        let op = parse(r#"{"op":"dialog","action":"accept"}"#);
        assert_eq!(op.name(), "dialog");
        let op = parse(r#"{"op":"fetch","url":"/api/me","method":"POST","body":"{}"}"#);
        assert_eq!(op.name(), "fetch");
        assert!(op.has_side_effect());
    }

    #[test]
    fn wait_for_new_fields_default_safely() {
        // 老客户端只传 selector + timeout_ms
        let op = parse(r#"{"op":"wait-for","selector":"h1","timeout_ms":5000}"#);
        assert!(matches!(
            op,
            Op::WaitFor {
                ref fn_expr,
                ref url,
                ..
            } if fn_expr.is_none() && url.is_none()
        ));
        // --fn 的键名是 `fn`；timeout_ms 缺省 10 s
        let op = parse(r#"{"op":"wait-for","fn":"!!document.querySelector('h1')"}"#);
        assert!(matches!(
            op,
            Op::WaitFor {
                ref fn_expr,
                timeout_ms: 10_000,
                ..
            } if fn_expr.as_deref() == Some("!!document.querySelector('h1')")
        ));
        let op = parse(r#"{"op":"wait-for","url":"/done","timeout_ms":2000}"#);
        assert!(matches!(op, Op::WaitFor { ref url, .. } if url.as_deref() == Some("/done")));
    }

    #[test]
    fn script_op_is_recursive_and_reports_side_effects() {
        let op = parse(
            r#"{"op":"script","ops":[
                 {"op":"title"},
                 {"op":"click","target":"1000"},
                 {"op":"wait-for","selector":"h1","timeout_ms":5000}
               ]}"#,
        );
        assert_eq!(op.name(), "script");
        // 里面点了一下 → 整段都算有副作用（重放会点第二次）
        assert!(op.has_side_effect());
        let pure = parse(r#"{"op":"script","ops":[{"op":"title"},{"op":"tabs"}]}"#);
        assert!(!pure.has_side_effect());
    }

    #[test]
    fn precheck_rejects_bad_arguments_with_code_2() {
        let policy = Policy::new(Vec::<String>::new());
        let cases = [
            r#"{"op":"dialog","action":"maybe"}"#,
            r#"{"op":"upload","target":"21","files":[]}"#,
            r#"{"op":"select","target":"text=","value":"x"}"#,
            r#"{"op":"wait-for","selector":"h1","text":"x"}"#,
            r#"{"op":"wait-for","fn":"1","url":"/a"}"#,
            r#"{"op":"wait-for","selector":""}"#,
            r#"{"op":"fetch","url":""}"#,
            r#"{"op":"fetch","url":"/x","method":"GET","body":"nope"}"#,
            r#"{"op":"fetch","url":"/x","method":"TRACE"}"#,
            r#"{"op":"fetch","url":"/x","headers":["没有冒号"]}"#,
            r#"{"op":"drag","from":"21","to":""}"#,
        ];
        for case in cases {
            let op = parse(case);
            let err = precheck(&policy, &op).expect_err(case);
            assert_eq!(err.exit_code(), 2, "{case}: {err}");
        }
    }

    #[test]
    fn precheck_accepts_the_good_shapes() {
        let policy = Policy::new(Vec::<String>::new());
        let cases = [
            r#"{"op":"hover","target":"text=登录"}"#,
            r#"{"op":"dblclick","target":"xpath=//button"}"#,
            r##"{"op":"drag","from":"#a","to":"#b"}"##,
            r#"{"op":"select","target":"21","value":"cn"}"#,
            r#"{"op":"upload","target":"21","files":["a.png"]}"#,
            r#"{"op":"dialog","action":"dismiss"}"#,
            r#"{"op":"fetch","url":"https://example.com/api","method":"POST","body":"{}","headers":["X-A: 1"]}"#,
            r#"{"op":"wait-for","url":"/done"}"#,
            r#"{"op":"script","ops":[{"op":"title"}]}"#,
        ];
        for case in cases {
            let op = parse(case);
            precheck(&policy, &op).unwrap_or_else(|e| panic!("不该报错 {case}: {e}"));
        }
    }

    #[test]
    fn dialog_action_and_wait_target_are_normalised() {
        assert!(parse_dialog_action("ACCEPT").unwrap());
        assert!(!parse_dialog_action(" dismiss ").unwrap());
        assert!(parse_dialog_action("nope").is_err());

        let target = wait_target(None, None, Some("1 + 1"), None).unwrap();
        assert!(matches!(target, super::super::WaitTarget::Function(ref e) if e == "1 + 1"));
        let target = wait_target(None, None, None, Some("/done")).unwrap();
        assert!(matches!(target, super::super::WaitTarget::Url(ref u) if u == "/done"));
        // 一个都没给 → 参数错
        assert!(wait_target(None, None, None, None).is_err());
    }
}
