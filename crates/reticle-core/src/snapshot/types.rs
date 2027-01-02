//! Snapshot 数据类型：Scope / Options / SnapshotNode / Snapshot（从 snapshot/mod.rs 拆出）。

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::error::Result;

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

    pub(crate) fn as_str(self) -> &'static str {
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
    /// 局部快照 `--root @ref` 时用于跨文档过期校验的 `doc_id`（不匹配 → `ref-stale`）
    pub expect_doc: Option<String>,
}

/// 单个元素引用。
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
    /// 所属子 frame：`Some(frameId)` 或 `Some("unreachable")`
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

    /// JSON 格式（给程序用，保留 S1 的 `refs` 字段）。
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
