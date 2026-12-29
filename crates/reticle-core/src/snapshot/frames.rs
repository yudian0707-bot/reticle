//! 子 frame 采集（S7）：同一份注入脚本，逐帧求值，结果带回 `frameId`。
//!
//! 分工（对应 `docs/ref-egolite.md` 第六节第 2 条）：
//! - 主 frame：照旧跑注入脚本，`<iframe>` 元素产出一行 `iframe "name" [ref=N]`；
//! - 子 frame：本模块用 frame 级执行上下文再跑**同一份**脚本，节点带回 `frameId`，
//!   由 [`crate::snapshot`] 挂到 iframe 行下面；
//! - 够不到的 frame（attach 失败、沙箱禁脚本、导航中……）：不改写、不猜测，
//!   交由上层写 `frame=unreachable` 的降级行。
//!
//! 两类子 frame 的发现方式不一样（实测 Edge/Chrome 145+）：
//! - **同进程**（同站跨端口 / 同源）：在 `Page.getFrameTree` 的 `childFrames` 里，
//!   用父 page 会话 + 命名 isolated world 求值；
//! - **跨进程 OOPIF**（跨站点）：`Page.getFrameTree` **看不到**，只出现在
//!   `Target.getTargets`（`type=iframe`、`parentFrameId=<page targetId>`）里，
//!   必须 `Target.attachToTarget{flatten:true}` 拿一条独立会话才能求值。

use std::collections::HashMap;
use std::time::Duration;

use serde_json::{json, Value};

use crate::cdp::CdpClient;
use crate::error::Result;

use super::{SnapshotNode, INJECTED_JS};

/// 子 frame 里给注入脚本用的 world 名（同名 world 会被复用）。
pub const FRAME_WORLD: &str = "ab-frame";

/// 每帧的 ref 种子步长：frame k 用 `base + (k+1) * FRAME_SEED_STRIDE`。
///
/// 主 frame 的 ref 从 `base` 起最多涨到 `maxNodes`（400）个，
/// 步长给到 10 万，跨帧、跨快照都不会撞号。
pub const FRAME_SEED_STRIDE: u64 = 100_000;

/// 一个子 frame 的采集结果。
#[derive(Debug, Clone)]
pub struct FrameCapture {
    /// 完整 frameId（CDP 的 hex 串；OOPIF 时等于 targetId）
    pub frame_id: String,
    /// 子 frame 的 url（和 iframe 元素的 `src` 对得上就按 url 配，否则按文档顺序）
    pub url: String,
    /// 采到的节点（depth 是 frame 内自己的层级，由上层整体下移）
    pub nodes: Vec<SnapshotNode>,
    /// `Some(reason)` = 这个 frame 够不到（上层要写降级行）
    pub error: Option<String>,
    /// 子 frame 自己的快照统计（排查 + 验收读 `nodes`/`html`）
    pub stats: Value,
}

/// 一个待采集的子 frame。
#[derive(Debug, Clone)]
struct Child {
    frame_id: String,
    url: String,
    /// OOPIF 的扁平会话；同进程 frame 为 None（走父 page 会话 + isolated world）
    session: Option<String>,
}

/// 采集主 frame 的所有**直接子 frame**（同进程 + OOPIF）。
///
/// 顺序：先 OOPIF（`Target.getTargets` 的创建顺序，与 DOM 文档顺序一致），
/// 再 `Page.getFrameTree` 里剩下的同进程 frame。
pub async fn capture_children(client: &CdpClient, base_seed: u64) -> Vec<FrameCapture> {
    let children = child_frames(client).await;
    let mut out = Vec::new();
    for (i, child) in children.iter().enumerate() {
        let seed = base_seed + (i as u64 + 1) * FRAME_SEED_STRIDE;
        let captured =
            tokio::time::timeout(Duration::from_secs(4), capture_one(client, child, seed)).await;
        let cap = match captured {
            Ok(Ok((nodes, stats))) => FrameCapture {
                frame_id: child.frame_id.clone(),
                url: child.url.clone(),
                nodes,
                error: None,
                stats,
            },
            Ok(Err(e)) => FrameCapture {
                frame_id: child.frame_id.clone(),
                url: child.url.clone(),
                nodes: Vec::new(),
                error: Some(e.to_string()),
                stats: Value::Null,
            },
            Err(_) => FrameCapture {
                frame_id: child.frame_id.clone(),
                url: child.url.clone(),
                nodes: Vec::new(),
                error: Some("采集超时（4s）".to_string()),
                stats: Value::Null,
            },
        };
        if let Some(reason) = &cap.error {
            tracing::debug!(
                frame = %child.frame_id,
                url = %child.url,
                error = %reason,
                "子 frame 够不到，写降级行"
            );
        }
        // OOPIF 的扁平会话用完就断，否则 serve 长跑会线性堆积 target session。
        if let Some(sid) = child.session.as_deref() {
            let _ = client
                .browser_call("Target.detachFromTarget", json!({ "sessionId": sid }))
                .await;
        }
        out.push(cap);
    }
    out
}

/// 按 DOM 文档顺序返回每个 `<iframe>` 元素的原生 `frameId`（CDP `DOM.describeNode`）。
///
/// 这是 iframe 行 ↔ 子 frame 的**权威**对应关系：不再按 `src`/URL 或顺序猜。
/// 取不到的槽位给空串，由上层退回 URL/顺序匹配。
pub async fn iframe_frame_ids(client: &CdpClient) -> Vec<String> {
    let Ok(doc) = client
        .page_call("DOM.getDocument", json!({ "depth": 0 }))
        .await
    else {
        return Vec::new();
    };
    let Some(root) = doc.pointer("/root/nodeId").and_then(Value::as_i64) else {
        return Vec::new();
    };
    let Ok(list) = client
        .page_call(
            "DOM.querySelectorAll",
            json!({ "nodeId": root, "selector": "iframe" }),
        )
        .await
    else {
        return Vec::new();
    };
    let Some(ids) = list.get("nodeIds").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(ids.len());
    for id in ids {
        let node_id = id.as_i64().unwrap_or(0);
        if node_id <= 0 {
            out.push(String::new());
            continue;
        }
        let fid = client
            .page_call("DOM.describeNode", json!({ "nodeId": node_id, "depth": 0 }))
            .await
            .ok()
            .and_then(|v| {
                v.pointer("/node/frameId")
                    .and_then(Value::as_str)
                    .map(str::to_string)
            })
            .unwrap_or_default();
        out.push(fid);
    }
    out
}

/// 列出直接子 frame（OOPIF 优先，再补同进程的）。
async fn child_frames(client: &CdpClient) -> Vec<Child> {
    let mut out: Vec<Child> = Vec::new();
    let mut seen: HashMap<String, ()> = HashMap::new();

    // 1) 跨进程 iframe：Target.getTargets → attachToTarget{flatten}
    if let Ok(targets) = client.browser_call("Target.getTargets", json!({})).await {
        let me = client.target_id().to_string();
        let infos = targets
            .get("targetInfos")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        for info in infos {
            let kind = info.get("type").and_then(Value::as_str).unwrap_or_default();
            if kind != "iframe" {
                continue;
            }
            let parent = info
                .get("parentFrameId")
                .and_then(Value::as_str)
                .unwrap_or_default();
            if parent != me {
                continue;
            }
            let Some(id) = info.get("targetId").and_then(Value::as_str) else {
                continue;
            };
            let url = info
                .get("url")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            let session = match client
                .browser_call(
                    "Target.attachToTarget",
                    json!({ "targetId": id, "flatten": true }),
                )
                .await
            {
                Ok(v) => v
                    .get("sessionId")
                    .and_then(Value::as_str)
                    .map(str::to_string),
                Err(e) => {
                    tracing::debug!(frame = %id, error = %e, "attachToTarget 失败");
                    None
                }
            };
            seen.insert(id.to_string(), ());
            out.push(Child {
                frame_id: id.to_string(),
                url,
                session,
            });
        }
    }

    // 2) 同进程 iframe：Page.getFrameTree（OOPIF 不会出现在这里）
    if let Ok(tree) = client.page_call("Page.getFrameTree", json!({})).await {
        if let Some(children) = tree
            .pointer("/frameTree/childFrames")
            .and_then(Value::as_array)
        {
            for child in children {
                let Some(frame) = child.get("frame") else {
                    continue;
                };
                let Some(id) = frame.get("id").and_then(Value::as_str) else {
                    continue;
                };
                if seen.contains_key(id) {
                    continue;
                }
                out.push(Child {
                    frame_id: id.to_string(),
                    url: frame
                        .get("url")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string(),
                    session: None,
                });
            }
        }
    }
    out
}

/// 在子 frame 里跑一次注入脚本并快照。
async fn capture_one(
    client: &CdpClient,
    child: &Child,
    seed: u64,
) -> Result<(Vec<SnapshotNode>, Value)> {
    // 浏览器错误页（连接失败/被拦）算「拿不到内容」：显式降级，不当成空 frame。
    if let Ok(href) = eval_raw(
        client,
        &child.frame_id,
        child.session.as_deref(),
        "String(location.href)",
    )
    .await
    {
        if let Some(href) = href.as_str() {
            if href.starts_with("chrome-error://") {
                return Err(crate::error::AbError::other(format!(
                    "子 frame 加载失败（浏览器错误页）: {}",
                    child.url
                )));
            }
        }
    }
    let expression = format!(
        "window.__abSeed={seed};\n{INJECTED_JS}\nwindow.__ab.snapshot({{scope:'page',diff:false}})"
    );
    let result = crate::snapshot::frames::eval_raw(
        client,
        &child.frame_id,
        child.session.as_deref(),
        &expression,
    )
    .await?;
    let nodes = result
        .get("nodes")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|v| serde_json::from_value::<SnapshotNode>(v.clone()).ok())
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let stats = result.get("stats").cloned().unwrap_or(Value::Null);
    Ok((nodes, stats))
}

/// 在子 frame 的上下文里求值（动作侧用）。
pub async fn eval_in_frame(client: &CdpClient, frame_id: &str, expression: &str) -> Result<Value> {
    let children = child_frames(client).await;
    // 只保留目标 frame 的会话；child_frames 顺手 attach 的其它 OOPIF 立刻 detach，
    // 否则每调一次 eval_in_frame 就多一串挂着的 flattened session。
    let mut session: Option<String> = None;
    let mut found = false;
    for c in &children {
        if c.frame_id == frame_id && !found {
            found = true;
            session = c.session.clone();
            continue;
        }
        if let Some(sid) = c.session.as_deref() {
            let _ = client
                .browser_call("Target.detachFromTarget", json!({ "sessionId": sid }))
                .await;
        }
    }
    let out = eval_raw(client, frame_id, session.as_deref(), expression).await;
    // 一次性会话用完即断（OOPIF），避免 serve 长跑线性泄漏。
    if let Some(sid) = session.as_deref() {
        let _ = client
            .browser_call("Target.detachFromTarget", json!({ "sessionId": sid }))
            .await;
    }
    out
}

/// 低层：给定 frameId（+ 可选扁平会话），在命名 isolated world 里求值。
async fn eval_raw(
    client: &CdpClient,
    frame_id: &str,
    session: Option<&str>,
    expression: &str,
) -> Result<Value> {
    let world = json!({
        "frameId": frame_id,
        "worldName": FRAME_WORLD,
        "grantUniversalAccess": true,
    });
    let created = match session {
        Some(sid) => {
            client
                .session_call(sid, "Page.createIsolatedWorld", world)
                .await?
        }
        None => client.page_call("Page.createIsolatedWorld", world).await?,
    };
    let context_id = created
        .get("executionContextId")
        .and_then(Value::as_i64)
        .ok_or_else(|| crate::error::AbError::cdp("createIsolatedWorld 没给 executionContextId"))?;
    let params = json!({
        "expression": expression,
        "contextId": context_id,
        "returnByValue": true,
        "awaitPromise": true,
        "userGesture": true,
    });
    let value = match session {
        Some(sid) => client.session_call(sid, "Runtime.evaluate", params).await?,
        None => client.page_call("Runtime.evaluate", params).await?,
    };
    if let Some(exc) = value.get("exceptionDetails") {
        return Err(crate::error::AbError::cdp(format!(
            "子 frame 求值异常: {}",
            exc.get("text").and_then(Value::as_str).unwrap_or("unknown")
        )));
    }
    // CDP 把值包在 `result.value` 里（returnByValue），这里解一层；
    // 没有 value（undefined）时返回 null。
    let result = value.get("result").cloned().unwrap_or(Value::Null);
    if let Some(inner) = result.get("value") {
        return Ok(inner.clone());
    }
    if result.get("type").and_then(Value::as_str) == Some("undefined") {
        return Ok(Value::Null);
    }
    Ok(result)
}
