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

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::cdp::CdpClient;
use crate::error::Result;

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
#[derive(Debug, Clone, Copy, Default)]
pub struct Options {
    /// 快照范围
    pub scope: Scope,
    /// 是否相对上一次快照做差分
    pub diff: bool,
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

    // runImmediately 让新文档一创建就跑脚本（Edge 111+ 支持）；不支持时退回普通注册。
    let mut params = json!({ "source": source, "runImmediately": true });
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

    // 已加载的文档不会触发 onNewDocument，这里直接求值一次；
    // 脚本自带幂等标记，重复注入只会在第一行返回。
    client.evaluate(&source).await?;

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
        "window.__ab.snapshot({{ scope: {}, diff: {} }})",
        serde_json::to_string(opts.scope.as_str())?,
        opts.diff
    );
    let value = client.evaluate(&js).await?;
    if value.is_null() {
        return Err(crate::error::AbError::other(
            "快照脚本没有返回结果（页面里可能没有注入成功，请重试）",
        ));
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
    Ok(Snapshot {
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
    })
}

/// 让页面里所有 ref 失效（导航、raw CDP 操作之后调用）。
pub async fn invalidate(client: &CdpClient, reason: &str) -> Result<()> {
    let js = format!(
        "window.__ab && window.__ab.invalidate({})",
        serde_json::to_string(reason)?
    );
    client.evaluate(&js).await?;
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
