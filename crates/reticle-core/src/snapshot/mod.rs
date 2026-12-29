//! Snapshot 层（S2）：注入脚本 → ref 表 → 紧凑文本 / JSON / 差分。
//!
//! 分工：
//! - `injected.js` 是**采集 + 压缩 + 渲染**的唯一实现（在页面里跑一次完成）；
//! - Rust 侧只负责「把脚本常驻进去」「调用」「把结果整理成 CLI 契约里的两种格式」。
//!
//! 为什么压缩放在 JS 里做（而不是拿到完整树再在 Rust 侧剪）：
//! 注入脚本就是我们的「序列化阶段」，一次产出已压缩的文本，省掉一整次
//! 完整树的结构化克隆开销（`docs/ref-egolite.md` 第 6 节第 4 条）。
//!
//! ref 生命周期（照抄 ego 的硬规则，见 `docs/ref-egolite.md` 2.7）：
//! - ref 绑定「frame + document + 元素身份」，元素还在就有稳定 ref（连续两次快照不漂移）；
//! - 元素被移除/替换 → 该 ref 退休；整个文档换了（路由切换、大换血）→ 全表重编号（epoch++）；
//! - 缺失 / 过期 / 无法解析的 ref **必须要求重新拍快照**，绝不按 role/name 猜替身。

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::cdp::CdpClient;
use crate::error::Result;

pub mod frames;

/// 注入脚本源码（编译期嵌入，和二进制同版本）。
pub const INJECTED_JS: &str = include_str!("injected.js");

/// 快照范围。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Scope {
    /// 整个文档（默认：召回优先）
    #[default]
    Page,
    /// 仅当前视口（省 token；会显式提示视口外还有多少元素）
    Viewport,
}

impl Scope {
    /// 解析 `--scope page|viewport`。
    pub fn parse(raw: &str) -> Result<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "page" | "full" | "full_page" => Ok(Scope::Page),
            "viewport" | "view" => Ok(Scope::Viewport),
            other => Err(crate::error::AbError::BadArg(format!(
                "--scope 只支持 page 或 viewport，收到: {other}"
            ))),
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Scope::Page => "page",
            Scope::Viewport => "viewport",
        }
    }
}

/// 一次快照的选项。
#[derive(Debug, Clone, Default)]
pub struct Options {
    /// 快照范围
    pub scope: Scope,
    /// 是否相对上一次快照做差分
    pub diff: bool,
    /// 关闭「无名 clickable 折叠」（0.6.0 默认折叠；金标回归用 `--raw-clickable` 还原）
    pub raw_clickable: bool,
    /// 局部快照：只采集这个 `ref` 或 CSS 选择器对应的子树（突破 400 节点上限）
    pub root: Option<String>,
    /// 跳过 closed shadow root 的整树 `DOM.getDocument`（纯标准 HTML 页省一次大往返）
    pub no_closed_shadow: bool,
    /// `-i / --interactive`：只保留可交互节点 + 标题上下文（极致 token 压缩）
    pub interactive: bool,
    /// `--depth N`：限制遍历深度（N ≥ 1）
    pub depth: Option<u32>,
}

/// 单个元素引用。
///
/// 字段对齐 `docs/ref-egolite.md` 的真实行格式：
/// `角色 "可访问名" [ref=3, loc=...]`，其中 locator 只在唯一时存在。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SnapshotNode {
    /// 页码标识；文本/标题/具名容器为 0（不可操作）
    #[serde(rename = "ref", default)]
    pub id: u32,
    /// 语义角色（accessibility role 近似）
    pub role: String,
    /// 可访问名
    #[serde(default)]
    pub name: String,
    /// 当前值（输入框/下拉/可编辑区）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    /// 状态位：checked / disabled / expanded / collapsed / required / selected / pressed / mixed
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub states: Vec<String>,
    /// 链接地址（仅 `a[href]`）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub href: Option<String>,
    /// 首选稳定选择器（等价于 `sels[0]`）
    #[serde(default)]
    pub sel: String,
    /// 稳定选择器候选链：id > data-testid > role+name > href > 结构路径
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sels: Vec<String>,
    /// 语义缩进层级（只统计产出了节点的祖先）
    #[serde(default)]
    pub depth: u32,
    /// 所属子 frame：`Some(frameId)` = 正常采集到的子 frame；
    /// `Some("unreachable")` = 够不到的跨源/OOPIF frame（显式降级，不静默丢）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame: Option<String>,
    /// iframe 元素的绝对 `src`（只用于和子 frame 的 url 配对，不渲染）
    #[serde(default, rename = "frameUrl", skip_serializing_if = "Option::is_none")]
    pub frame_url: Option<String>,
}

/// 一次快照的结果。
#[derive(Debug, Clone)]
pub struct Snapshot {
    /// 当前 url
    pub url: String,
    /// 当前标题
    pub title: String,
    /// 紧凑文本（给 LLM 用，注入脚本已经压好）
    pub text: String,
    /// 结构化节点
    pub nodes: Vec<SnapshotNode>,
    /// ref 表代号：路由切换/重编号后会变（旧 ref 一律 stale）
    pub epoch: u64,
    /// 文档身份（每次新文档一个）
    pub doc_id: String,
    /// 采集统计（html 长度、节点数、字符数、耗时……）
    pub stats: Value,
    /// 差分结果（`diff: true` 时）
    pub diff: Option<Value>,
    /// 差分的紧凑文本（`unchanged` 或 `+2 -1 ~1` 明细）
    pub diff_text: Option<String>,
    /// 子 frame 里的 ref → frameId（动作侧按它投递到对应 frame）
    pub frame_refs: BTreeMap<u32, String>,
    /// 本次采集到的子 frame 摘要（JSON 里输出，便于验收断言）
    pub frames: Vec<Value>,
    /// 页面上是否有可见模态框（`role=dialog` / `aria-modal` / `<dialog open>`）
    pub modal: bool,
}

impl Snapshot {
    /// 紧凑文本（给 LLM 用）。
    pub fn to_text(&self) -> String {
        self.text.clone()
    }

    /// JSON 格式（给程序用）。
    ///
    /// 除 S2 新增的 `nodes` / `stats` / `diff` 外，**保留 S1 的 `refs` 字段**
    /// （`{ref, role, name, href, sel}`），这样 S1 的验收脚本与既有调用方不用改。
    pub fn to_json(&self) -> Value {
        let refs: Vec<Value> = self
            .nodes
            .iter()
            .filter(|n| n.id > 0)
            .map(|n| {
                json!({
                    "ref": n.id,
                    "role": n.role,
                    "name": n.name,
                    "href": n.href,
                    "sel": n.sel,
                    "sels": n.sels,
                    "value": n.value,
                    "states": n.states,
                })
            })
            .collect();
        json!({
            "url": self.url,
            "title": self.title,
            "epoch": self.epoch,
            "doc_id": self.doc_id,
            "nodes": self.nodes,
            "refs": refs,
            "count": refs.len(),
            "text": self.text,
            "stats": self.stats,
            "diff": self.diff,
            "diff_text": self.diff_text,
            "frames": self.frames,
            "modal": self.modal,
        })
    }

    /// 差分文本（没有差分时为 `None`）。
    pub fn diff_text(&self) -> Option<&str> {
        self.diff_text.as_deref()
    }

    /// 按 ref 查节点。
    pub fn find(&self, id: u32) -> Option<&SnapshotNode> {
        self.nodes.iter().find(|n| n.id == id)
    }

    /// 本次快照是否与上一次完全一致。
    pub fn unchanged(&self) -> bool {
        self.diff
            .as_ref()
            .map(|d| d.get("unchanged").and_then(Value::as_bool) == Some(true))
            .unwrap_or(false)
    }
}

/// 把注入脚本常驻到页面，并确保当前文档里已经生效。
///
/// `prev_script_id` 是上一次注册拿到的 identifier：会话 detach 之后注册通常已经随
/// 会话销毁，这里仍然尝试移除一次（失败忽略），避免同一 target 上越积越多。
/// `seed` 是本文档 ref 号的起点（Space 级递增），保证跨文档不撞号。
/// 返回本次注册的 identifier，调用方应当落盘（`SpaceState::snapshot_script_id`）。
pub async fn ensure(
    client: &CdpClient,
    prev_script_id: Option<&str>,
    seed: u64,
) -> Result<Option<String>> {
    // 种子先写进 window，注入脚本初始化时读它作为 ref 号起点。
    let source = format!(
        "window.__abSeed={seed};
{INJECTED_JS}"
    );

    if let Some(id) = prev_script_id {
        let _ = client
            .page_call(
                "Page.removeScriptToEvaluateOnNewDocument",
                json!({ "identifier": id }),
            )
            .await;
    }

    // 注册进引擎 isolated world（worldName）：新文档一创建就在那个世界里跑，
    // 页面主世界看不到 window.__ab。runImmediately 让当前文档也立即跑（Edge 111+ 支持）；
    // 不支持时退回普通注册，下面再显式求值一次。
    let mut params = json!({
        "source": source,
        "worldName": crate::cdp::ISOLATED_WORLD,
        "runImmediately": true
    });
    let registered = match client
        .page_call("Page.addScriptToEvaluateOnNewDocument", params.clone())
        .await
    {
        Ok(v) => Ok(v),
        Err(e) => {
            tracing::debug!(error = %e, "runImmediately 注册失败，退回普通注册");
            if let Some(obj) = params.as_object_mut() {
                obj.remove("runImmediately");
            }
            client
                .page_call("Page.addScriptToEvaluateOnNewDocument", params)
                .await
        }
    }?;

    // 已加载的文档不会触发 onNewDocument，这里在引擎 isolated world 里直接求值一次；
    // 脚本自带幂等标记，重复注入只会在第一行返回。
    client.evaluate_isolated(&source).await?;

    Ok(registered
        .get("identifier")
        .and_then(Value::as_str)
        .map(str::to_string))
}

/// 抓一次快照。
///
/// 调用前请先 [`ensure`]。`opts.diff = true` 时返回的 `diff_text` 会是
/// 每一条变化，或者就是 `unchanged`。
pub async fn capture(client: &CdpClient, opts: Options) -> Result<Snapshot> {
    let js = format!(
        "window.__ab.snapshot({{ scope: {}, diff: {}, rawClickable: {}, root: {}, noClosedShadow: {}, interactive: {}, depth: {} }})",
        serde_json::to_string(opts.scope.as_str())?,
        opts.diff,
        opts.raw_clickable,
        serde_json::to_string(&opts.root)?,
        opts.no_closed_shadow,
        opts.interactive,
        opts.depth.map_or_else(|| "null".to_string(), |d| d.to_string())
    );
    let value = client.evaluate_isolated(&js).await?;
    if value.is_null() {
        return Err(crate::error::AbError::other(
            "快照脚本没有返回结果（页面里可能没有注入成功，请重试）",
        ));
    }
    if let Some(err) = value.get("error").and_then(Value::as_str) {
        return Err(crate::error::AbError::BadArg(err.to_string()));
    }
    let mut nodes: Vec<SnapshotNode> = value
        .get("nodes")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|v| serde_json::from_value::<SnapshotNode>(v.clone()).ok())
                .collect()
        })
        .unwrap_or_default();
    for node in &mut nodes {
        if node.sel.is_empty() {
            if let Some(first) = node.sels.first() {
                node.sel = first.clone();
            }
        }
    }
    let epoch = value.get("epoch").and_then(Value::as_u64).unwrap_or(0);
    let doc_id = value
        .get("docId")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let diff = value.get("diff").cloned().filter(|v| !v.is_null());
    let diff_text = value
        .get("diffText")
        .and_then(Value::as_str)
        .map(str::to_string);
    let mut snap = Snapshot {
        url: value
            .get("url")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        title: value
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        text: value
            .get("text")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        nodes,
        epoch,
        doc_id,
        stats: value.get("stats").cloned().unwrap_or(Value::Null),
        diff,
        diff_text,
        frame_refs: BTreeMap::new(),
        frames: Vec::new(),
        modal: value.get("modal").and_then(Value::as_bool).unwrap_or(false),
    };
    // `--root` 子树快照：子 frame / closed shadow 的增强是全页级信息，混进来会越出子树边界。
    if opts.root.is_none() {
        enrich_frames(client, &mut snap).await?;
    }
    Ok(snap)
}

/// S7：把子 frame 的节点挂到 iframe 行下面，并把 closed shadow root 写成降级行。
///
/// 规则（`docs/ref-egolite.md` 第六节第 2 条）：
/// - 采到的子 frame：iframe 行的 `frame=` 填 frameId，子节点缩进一级接在后面；
/// - 够不到的：`frame=unreachable`，**保留 iframe 行本身**；
/// - closed shadow root：宿主行后面接一行 `shadow_root [mode=closed, unreachable]`。
async fn enrich_frames(client: &CdpClient, snap: &mut Snapshot) -> Result<()> {
    let base_seed = snap
        .stats
        .get("seed")
        .and_then(Value::as_u64)
        .unwrap_or(1000);
    // 没有 iframe 行就不必去枚举 frame tree（Target.getTargets + Page.getFrameTree 两次往返）：
    // 子 frame 的节点只会挂到 iframe 行下面，没有行就无处可挂。
    let has_iframe = snap.nodes.iter().any(|n| n.role == "iframe");
    let caps = if has_iframe {
        frames::capture_children(client, base_seed).await
    } else {
        Vec::new()
    };
    let (shadow_hosts, shadow_scanned) = closed_shadow_hosts(client, &snap.stats).await;
    if let Some(obj) = snap.stats.as_object_mut() {
        obj.insert("closedShadowScan".to_string(), json!(shadow_scanned));
    }
    if caps.is_empty() && shadow_hosts.is_empty() {
        return Ok(());
    }

    // --- iframe 行 ↔ frame tree 对齐：先按 name 配，剩下的按文档顺序配 ---
    let slots: Vec<usize> = snap
        .nodes
        .iter()
        .enumerate()
        .filter(|(_, n)| n.role == "iframe")
        .map(|(i, _)| i)
        .collect();
    let mut assign: Vec<Option<usize>> = vec![None; slots.len()];
    let mut used = vec![false; caps.len()];
    // 1) 权威匹配：DOM 文档顺序的 iframe 元素 frameId ↔ 采到的 frameId。
    //    多个 about:srcdoc、OOPIF 与同进程混合时也不会错挂。
    let iframe_ids = frames::iframe_frame_ids(client).await;
    if !iframe_ids.is_empty() {
        for (i, _idx) in slots.iter().enumerate() {
            let Some(fid) = iframe_ids.get(i).filter(|s| !s.is_empty()) else {
                continue;
            };
            for (ci, c) in caps.iter().enumerate() {
                if !used[ci] && &c.frame_id == fid {
                    used[ci] = true;
                    assign[i] = Some(ci);
                    break;
                }
            }
        }
    }
    // 2) 退路：按 iframe 的 src 与子 frame 的 url 配
    for (i, idx) in slots.iter().enumerate() {
        let url = snap.nodes[*idx]
            .frame_url
            .as_deref()
            .unwrap_or_default()
            .trim();
        if url.is_empty() {
            continue;
        }
        for (ci, c) in caps.iter().enumerate() {
            if !used[ci] && c.url.trim() == url {
                used[ci] = true;
                assign[i] = Some(ci);
                break;
            }
        }
    }
    let mut next = 0usize;
    for slot in assign.iter_mut() {
        if slot.is_some() {
            continue;
        }
        while next < caps.len() && used[next] {
            next += 1;
        }
        if next < caps.len() {
            used[next] = true;
            *slot = Some(next);
        }
    }

    // --- 合并节点 ---
    let mut merged: Vec<SnapshotNode> = Vec::with_capacity(snap.nodes.len());
    let mut frame_refs: BTreeMap<u32, String> = BTreeMap::new();
    let mut summary: Vec<Value> = Vec::new();
    let mut slot_cursor = 0usize;
    for node in snap.nodes.iter() {
        if node.role != "iframe" {
            merged.push(node.clone());
            continue;
        }
        let mut head = node.clone();
        let cap = assign.get(slot_cursor).and_then(|s| s.map(|i| &caps[i]));
        slot_cursor += 1;
        match cap {
            Some(c) if c.error.is_none() => {
                let short = short_frame_id(&c.frame_id);
                head.frame = Some(short.clone());
                let head_depth = head.depth;
                merged.push(head);
                summary.push(json!({
                    "frame": short,
                    "frameId": c.frame_id,
                    "url": c.url,
                    "reachable": true,
                    "nodes": c.nodes.len(),
                    "stats": c.stats,
                }));
                for mut child in c.nodes.iter().cloned() {
                    child.depth += head_depth + 1;
                    child.frame = None;
                    if child.id != 0 {
                        frame_refs.insert(child.id, c.frame_id.clone());
                    }
                    merged.push(child);
                }
            }
            other => {
                head.frame = Some("unreachable".to_string());
                let reason = other
                    .and_then(|c| c.error.clone())
                    .unwrap_or_else(|| "frame tree 里没有对应子 frame".to_string());
                let head_name = head.name.clone();
                merged.push(head);
                summary.push(json!({
                    "frame": "unreachable",
                    "name": head_name,
                    "url": other.map(|c| c.url.clone()).unwrap_or_default(),
                    "reachable": false,
                    "reason": reason,
                    "nodes": 0,
                }));
            }
        }
    }

    // --- closed shadow root 降级行 ---
    for (host_ref, note) in shadow_hosts {
        let marker = SnapshotNode {
            id: 0,
            role: "shadow_root".to_string(),
            name: String::new(),
            value: None,
            // 渲染时 states 用逗号连缀；这里合成一个，输出正好是
            // `shadow_root [mode=closed, unreachable]`（与 ref-egolite 文档一致）。
            states: vec!["mode=closed, unreachable".to_string()],
            href: None,
            sel: String::new(),
            sels: Vec::new(),
            depth: 0,
            frame: None,
            frame_url: None,
        };
        let at = if host_ref == 0 {
            None
        } else {
            merged.iter().position(|n| n.id == host_ref)
        };
        match at {
            Some(i) => {
                let mut m = marker;
                m.depth = merged[i].depth + 1;
                merged.insert(i + 1, m);
            }
            None => merged.push(marker),
        }
        summary.push(json!({ "shadowRoot": "closed", "hostRef": host_ref, "note": note }));
    }

    // --- 用主 frame 的渲染器重排文本（同一份代码，格式不漂移）---
    let refs = merged.iter().filter(|n| n.id != 0).count();
    let payload = json!({
        "title": snap.title,
        "url": snap.url,
        "nodes": merged,
        "refs": refs,
        "scope": snap.stats.get("scope").cloned().unwrap_or(json!("page")),
        "omitted": snap.stats.get("omitted").cloned().unwrap_or(json!(0)),
        "truncated": snap.stats.get("truncated").cloned().unwrap_or(json!(false)),
        "modal": snap.modal,
    });
    let js = format!(
        "window.__ab.renderMerged({})",
        serde_json::to_string(&payload)?
    );
    let text = client.evaluate_isolated(&js).await?;
    if let Some(t) = text.as_str() {
        snap.text = t.to_string();
    }
    snap.nodes = merged;
    snap.frame_refs = frame_refs;
    snap.frames = summary;
    if let Some(obj) = snap.stats.as_object_mut() {
        obj.insert("emitted".to_string(), json!(snap.nodes.len()));
        obj.insert("refs".to_string(), json!(refs));
        // 与 JS 侧 `render().length` 同口径：字符数，不是字节数（中文页面差很多）。
        obj.insert("totalChars".to_string(), json!(snap.text.chars().count()));
        obj.insert("frames".to_string(), json!(snap.frames));
    }
    Ok(())
}

fn short_frame_id(id: &str) -> String {
    id.chars().take(8).collect()
}

/// closed shadow root 的宿主 ref（JS 侧完全看不到 closed root，只能走 CDP DOM 域）。
///
/// 大页面直接跳过：`DOM.getDocument(depth=-1,pierce)` 是整棵树的一次序列化，
/// 8000 节点以上的页面不值得为「可能不存在的 closed root」付这个钱
/// （跳过时 `stats.frames` 里不会有 shadowRoot 项，不是静默丢节点）。
async fn closed_shadow_hosts(client: &CdpClient, stats: &Value) -> (Vec<(u32, String)>, bool) {
    let dom_nodes = stats.get("domNodes").and_then(Value::as_u64).unwrap_or(0);
    if dom_nodes > 8000 {
        return (Vec::new(), false);
    }
    // 轻门（0.6.0）：整树 `depth=-1 + pierce` 是复杂页面上最贵的一笔额外开销。
    // 但 **closed shadow root 从脚本里不可探测**（金标 shadow 夹具就是 div + attachShadow(closed)），
    // 小页面上跳过会丢 `shadow_root [mode=closed, unreachable]` 行，破坏逐字节金标。
    // 折中：只在「大页面 + 没有任何自定义元素 / open shadow」时跳过；小页面照旧全扫（本来就不贵）。
    const CLOSED_SHADOW_SCAN_MIN_NODES: u64 = 200;
    if stats.get("noClosedShadow").and_then(Value::as_bool) == Some(true) {
        return (Vec::new(), false);
    }
    let custom = stats
        .get("hasCustomElements")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if !custom && dom_nodes > CLOSED_SHADOW_SCAN_MIN_NODES {
        return (Vec::new(), false);
    }
    let doc = match client
        .page_call("DOM.getDocument", json!({ "depth": -1, "pierce": true }))
        .await
    {
        Ok(v) => v,
        Err(e) => {
            tracing::debug!(error = %e, "DOM.getDocument 失败，跳过 closed shadow root 检查");
            return (Vec::new(), false);
        }
    };
    let mut hosts: Vec<u64> = Vec::new();
    if let Some(root) = doc.get("root") {
        collect_closed_hosts(root, &mut hosts);
    }
    // closed shadow host 的 ref 要问引擎（window.__ab.refOf），而引擎在 isolated world：
    // 解析节点时带上引擎上下文 id，拿到的 objectId 就属于那个 world。
    let ctx = client.isolated_context().await.unwrap_or(-1);
    let mut out = Vec::new();
    for backend in hosts {
        let mut resolve_params = json!({ "backendNodeId": backend });
        if ctx >= 0 {
            resolve_params["executionContextId"] = json!(ctx);
        }
        let resolved = match client.page_call("DOM.resolveNode", resolve_params).await {
            Ok(v) => v,
            Err(_) => continue,
        };
        let Some(object_id) = resolved.pointer("/object/objectId").and_then(Value::as_str) else {
            continue;
        };
        let args = json!({
            "objectId": object_id,
            "functionDeclaration": "function(){try{return (window.__ab && window.__ab.refOf) ? window.__ab.refOf(this) : 0}catch(e){return 0}}",
            "returnByValue": true,
        });
        let value = match client.page_call("Runtime.callFunctionOn", args).await {
            Ok(v) => v,
            Err(_) => continue,
        };
        let host_ref = value
            .pointer("/result/value")
            .and_then(Value::as_u64)
            .unwrap_or(0_u64) as u32;
        out.push((host_ref, "closed shadow root 不暴露给脚本".to_string()));
    }
    (out, true)
}

fn collect_closed_hosts(node: &Value, out: &mut Vec<u64>) {
    if let Some(roots) = node.get("shadowRoots").and_then(Value::as_array) {
        let closed = roots.iter().any(|r| {
            r.get("shadowRootType").and_then(Value::as_str) == Some("closed")
                || r.pointer("/shadowRootType").and_then(Value::as_str) == Some("closed")
        });
        if closed {
            if let Some(b) = node.get("backendNodeId").and_then(Value::as_u64) {
                out.push(b);
            }
        }
    }
    if let Some(children) = node.get("children").and_then(Value::as_array) {
        for c in children {
            collect_closed_hosts(c, out);
        }
    }
    if let Some(roots) = node.get("shadowRoots").and_then(Value::as_array) {
        for r in roots {
            collect_closed_hosts(r, out);
        }
    }
}

/// 让页面里所有 ref 失效（导航、raw CDP 操作之后调用）。
pub async fn invalidate(client: &CdpClient, reason: &str) -> Result<()> {
    let js = format!(
        "window.__ab && window.__ab.invalidate({})",
        serde_json::to_string(reason)?
    );
    client.evaluate_isolated(&js).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scope_parses_both_forms() {
        assert_eq!(Scope::parse("page").unwrap(), Scope::Page);
        assert_eq!(Scope::parse(" FULL_PAGE ").unwrap(), Scope::Page);
        assert_eq!(Scope::parse("viewport").unwrap(), Scope::Viewport);
        assert!(Scope::parse("nope").is_err());
    }

    #[test]
    fn injected_js_is_non_empty_and_exposes_api() {
        assert!(INJECTED_JS.len() > 5000, "注入脚本太短，可能没嵌进去");
        assert!(INJECTED_JS.contains("window.__ab"));
        assert!(INJECTED_JS.contains("MutationObserver"));
        assert!(INJECTED_JS.contains("window.__ab.snapshot") || INJECTED_JS.contains("snapshot,"));
    }

    #[test]
    fn snapshot_json_keeps_s1_compat_refs() {
        let snap = Snapshot {
            url: "https://example.com/".into(),
            title: "Example".into(),
            text: "text".into(),
            nodes: vec![SnapshotNode {
                id: 3,
                role: "textbox".into(),
                name: "name".into(),
                sel: "#name".into(),
                sels: vec!["#name".into(), "body > input:nth-of-type(1)".into()],
                ..Default::default()
            }],
            epoch: 1,
            frame_refs: Default::default(),
            frames: Vec::new(),
            modal: false,
            doc_id: "abc".into(),
            stats: Value::Null,
            diff: None,
            diff_text: None,
        };
        let json = snap.to_json();
        let refs = json.get("refs").and_then(Value::as_array).unwrap();
        assert_eq!(refs.len(), 1);
        assert_eq!(refs[0].get("sel").and_then(Value::as_str), Some("#name"));
        assert_eq!(refs[0].get("ref").and_then(Value::as_u64), Some(3));
    }
}
