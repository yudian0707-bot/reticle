use super::*;
use crate::cdp::CdpClient;
use crate::error::{AbError, Result};
use serde_json::{json, Value};

/// 点击一个元素。
///
/// `expect_doc`：最近一次快照所属的文档身份（`Snapshot::doc_id`）。传了它，
/// 引擎会先校验 ref 是不是**当前文档**发出的，跨文档的旧 ref 一律判 stale。
/// S7：ref 落在子 frame 里时，把点击投递到该 frame 的上下文。
///
/// 为什么不复用真实鼠标点击：跨进程 frame 的鼠标坐标要把 iframe 在父文档里的
/// 位置和 frame 内的位置叠加，还要处理缩放/滚动，跨版本不稳；这里用 frame 内的
/// DOM click（`el.click()`），语义与 `mode:"dom"` 的回退路径一致。
/// 安全闸门（危险动作）在点击之前拦，规则与主 frame 完全相同。
pub async fn click_in_frame(
    client: &CdpClient,
    frame_id: &str,
    target: &Target,
    approval: Approval,
    space: &str,
) -> Result<ClickOutcome> {
    use crate::snapshot::frames;
    let probe = frames::eval_in_frame(
        client,
        frame_id,
        &with_target_inline(CLICK_PROBE_JS, target, None),
    )
    .await?;
    if probe.get("ok").and_then(Value::as_bool) != Some(true) {
        return Err(to_error(&probe, "click", target));
    }
    if probe.get("disabled").and_then(Value::as_bool) == Some(true) {
        return Err(AbError::Other(format!(
            "click {}: 元素处于 disabled 状态",
            target.describe()
        )));
    }
    let (danger, danger_reason) = danger_gate(&probe, target, approval, space, "CLICK").await?;
    let clicked = frames::eval_in_frame(
        client,
        frame_id,
        &with_target_inline(FRAME_CLICK_JS, target, None),
    )
    .await?;
    if clicked.get("ok").and_then(Value::as_bool) != Some(true) {
        return Err(to_error(&clicked, "click", target));
    }
    Ok(ClickOutcome {
        mode: "frame",
        tag: clicked
            .get("tag")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        name: clicked
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        danger,
        danger_reason,
    })
}

pub async fn click(
    client: &CdpClient,
    target: &Target,
    expect_doc: Option<&str>,
    approval: Approval,
    space: &str,
) -> Result<ClickOutcome> {
    // 引擎在 isolated world：探针（解析 ref / 读 __ab）必须去那个 world 里跑。
    let mut probe = client
        .evaluate_isolated(&probe_call(target, expect_doc))
        .await?;
    if probe.get("reason").and_then(Value::as_str) == Some("no-query-api") {
        ensure_query_api(client).await?;
        probe = client
            .evaluate_isolated(&probe_call(target, expect_doc))
            .await?;
    }
    if probe.get("ok").and_then(Value::as_bool) != Some(true) {
        return Err(to_error(&probe, "click", target));
    }
    if probe.get("disabled").and_then(Value::as_bool) == Some(true) {
        return Err(AbError::Other(format!(
            "click {}: 元素处于 disabled 状态",
            target.describe()
        )));
    }
    // 安全闸门：危险动作（付款/删除、会提交表单的 submit/confirm/save）默认拒绝。
    // 必须在真正派发鼠标事件之前拦，否则「拒绝」已经点了。
    let (danger, danger_reason) = danger_gate(&probe, target, approval, space, "CLICK").await?;

    let x = probe.get("x").and_then(Value::as_f64).unwrap_or(0.0);
    let y = probe.get("y").and_then(Value::as_f64).unwrap_or(0.0);
    let w = probe.get("w").and_then(Value::as_f64).unwrap_or(0.0);
    let h = probe.get("h").and_then(Value::as_f64).unwrap_or(0.0);
    let tag = probe
        .get("tag")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let name = probe
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();

    let before_url = client.current_url().await.unwrap_or_default();
    let _ = (w, h);

    // probe 已经给出一个真实命中点（`elementFromPoint` 命中的是元素本身或其后代），
    // 不再有「坐标退化 → DOM click 回退」：那条路会在遮挡时点到别的元素。
    // 真实鼠标事件序列：move → press → release
    dispatch_mouse(client, "mouseMoved", x, y, 0).await?;
    dispatch_mouse(client, "mousePressed", x, y, 1).await?;
    dispatch_mouse(client, "mouseReleased", x, y, 1).await?;
    settle(client, &before_url).await;
    Ok(ClickOutcome {
        mode: "mouse",
        tag,
        name,
        danger,
        danger_reason,
    })
}

/// 只做「危险动作」判定，**不点击**（MCP 的 MRTR 第一轮用）。
///
/// 与 [`click`] 共用同一份探针：元素不可见 / 被遮挡 / 不存在时照样报错（语义与点击一致），
/// 省得「审批问了一个点不了的元素」。返回 `(danger, danger_reason)`。
pub async fn probe_danger(
    client: &CdpClient,
    target: &Target,
    expect_doc: Option<&str>,
) -> Result<(bool, String)> {
    let mut probe = client
        .evaluate_isolated(&probe_call(target, expect_doc))
        .await?;
    if probe.get("reason").and_then(Value::as_str) == Some("no-query-api") {
        ensure_query_api(client).await?;
        probe = client
            .evaluate_isolated(&probe_call(target, expect_doc))
            .await?;
    }
    if probe.get("ok").and_then(Value::as_bool) != Some(true) {
        return Err(to_error(&probe, "click", target));
    }
    Ok((
        probe
            .get("danger")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        probe
            .get("danger_reason")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
    ))
}

/// 子 frame 里的危险预检（`ref` 属于 iframe/OOPIF 时用）。
///
/// 语义与 [`probe_danger`] 一致，只是 probe 在那个 frame 的 isolated world 里跑：
/// 主世界的 `with_target` 找不到子 frame 的 ref，预检会误报「元素未找到」，
/// 进而让 MCP 的 MRTR 第一轮直接失败。
pub async fn probe_danger_in_frame(
    client: &CdpClient,
    frame_id: &str,
    target: &Target,
) -> Result<(bool, String)> {
    use crate::snapshot::frames;
    let probe = frames::eval_in_frame(
        client,
        frame_id,
        &with_target_inline(CLICK_PROBE_JS, target, None),
    )
    .await?;
    if probe.get("ok").and_then(Value::as_bool) != Some(true) {
        return Err(to_error(&probe, "click", target));
    }
    Ok((
        probe
            .get("danger")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        probe
            .get("danger_reason")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
    ))
}

/// 危险动作闸门：probe 已经带了 `danger` / `danger_reason`，这里按 `approval` 决定
/// 放行 / 拒绝（退出码 5）/ 交 GUI 审批（60 s 超时按拒绝）。返回 `(danger, 原因)`。
///
/// 抽出来给 click / frame 内 click / dblclick 共用：三处的判定与文案必须一致，
/// 各写一遍迟早漂移。
pub async fn danger_gate(
    probe: &Value,
    target: &Target,
    approval: Approval,
    space: &str,
    label: &str,
) -> Result<(bool, String)> {
    let danger = probe
        .get("danger")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let danger_reason = probe
        .get("danger_reason")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let reason = if danger_reason.is_empty() {
        "危险动作".to_string()
    } else {
        danger_reason.clone()
    };
    if danger {
        match approval {
            Approval::Auto => {}
            Approval::Deny => {
                return Err(AbError::Policy(format!(
                    "{}（{}）；确认要执行请加 --approve（MCP: \"approve\": true），或用 --approve gui 交给 GUI 审批",
                    target.describe(),
                    reason
                )))
            }
            Approval::Gui => {
                tracing::info!(target = %target.describe(), label, "gui-approval-wait");
                crate::control::request_approval(
                    space,
                    &target.describe(),
                    &reason,
                    std::time::Duration::from_secs(60),
                )
                .await?;
                tracing::info!(target = %target.describe(), label, "gui-approval-granted");
            }
        }
    }
    Ok((danger, danger_reason))
}

/// 派发一次鼠标事件。
///
/// 注意：`button` 是「哪个键」，`buttons` 是「按下状态位掩码」——
/// `mouseReleased` 必须是 `button:"left" + buttons:0`。写成 `button:"none"` 时
/// Chrome 会当成「没有键被释放」，页面收不到 `mouseup`/`click`（踩过的坑）。
///
/// `click_count`：`mouseMoved` 传 0；单击的 press/release 传 1；双击的第二次
/// press/release 传 2（浏览器据此才认成 `dblclick`）。
pub async fn dispatch_mouse(
    client: &CdpClient,
    kind: &str,
    x: f64,
    y: f64,
    click_count: i64,
) -> Result<()> {
    let (button, buttons) = match kind {
        "mousePressed" => ("left", 1),
        "mouseReleased" => ("left", 0),
        _ => ("none", 0),
    };
    let params = json!({
        "type": kind,
        "x": x,
        "y": y,
        "button": button,
        "buttons": buttons,
        "clickCount": click_count,
        "modifiers": 0,
        "pointerType": "mouse",
    });
    client.page_call("Input.dispatchMouseEvent", params).await?;
    Ok(())
}

/// 拖拽过程中的一次「按住移动」：`buttons=1` 表示左键还按着，浏览器才会把它
/// 当成拖拽而不是普通移动（HTML5 的 dragstart/dragover 就靠这条）。
pub async fn dispatch_drag_move(client: &CdpClient, x: f64, y: f64) -> Result<()> {
    client
        .page_call(
            "Input.dispatchMouseEvent",
            json!({
                "type": "mouseMoved",
                "x": x,
                "y": y,
                "button": "none",
                "buttons": 1,
                "clickCount": 0,
                "modifiers": 0,
                "pointerType": "mouse",
            }),
        )
        .await?;
    Ok(())
}

/// 动作后给页面一个渲染帧跑完处理器；若发生了跳转则等页面就绪。
///
/// 之前是固定 `sleep(150ms)` + 一次 `current_url()`（实测 click p50 157ms 里 95% 是
/// 这段空等）。现在改成一次页面内求值：等一帧 `requestAnimationFrame` 再让一个
/// 宏任务收尾（`setTimeout 0`），顺手把 `location.href` 与 `readyState` 带回来。
///
/// - 没跳转：一次 Runtime.evaluate 往返（约一帧）就返回；
/// - 跳转了：执行上下文被销毁 → evaluate 报错 → 交给 `wait_ready` 等新页面。
///
/// 后台节流导致 rAF 不触发时用 120ms 的定时器兜底（最坏不比旧实现慢）。
pub async fn settle(client: &CdpClient, before_url: &str) {
    const SETTLE_PROBE_JS: &str = r#"new Promise((resolve) => {
      let done = false;
      const finish = () => {
        if (done) return;
        done = true;
        resolve({ href: String(location.href || ''), ready: String(document.readyState || '') });
      };
      requestAnimationFrame(() => setTimeout(finish, 0));
      setTimeout(finish, 120);
    })"#;
    match client.evaluate_isolated(SETTLE_PROBE_JS).await {
        Ok(v) => {
            let href = v.get("href").and_then(Value::as_str).unwrap_or_default();
            let ready = v.get("ready").and_then(Value::as_str).unwrap_or_default();
            if href != before_url || ready != "complete" {
                let _ = client.wait_ready().await;
            }
        }
        // 执行上下文被销毁（多半是跳转了）或求值失败 → 等新页面就绪。
        Err(_) => {
            let _ = client.wait_ready().await;
        }
    }
}

/// 双击一个元素。
///
/// 事件序列：move → press(1)/release(1) → press(2)/release(2)。第二次的
/// `clickCount=2` 是浏览器认成 `dblclick` 的依据；漏了它页面只会收到两次单击。
/// 危险动作闸门与 [`click`] 完全相同（双击「付款」也是付款）。
pub async fn dblclick(
    client: &CdpClient,
    target: &Target,
    expect_doc: Option<&str>,
    approval: Approval,
    space: &str,
) -> Result<ClickOutcome> {
    // 引擎在 isolated world：探针（解析 ref / 读 __ab）必须去那个 world 里跑。
    let mut probe = client
        .evaluate_isolated(&probe_call(target, expect_doc))
        .await?;
    if probe.get("reason").and_then(Value::as_str) == Some("no-query-api") {
        ensure_query_api(client).await?;
        probe = client
            .evaluate_isolated(&probe_call(target, expect_doc))
            .await?;
    }
    if probe.get("ok").and_then(Value::as_bool) != Some(true) {
        return Err(to_error(&probe, "dblclick", target));
    }
    if probe.get("disabled").and_then(Value::as_bool) == Some(true) {
        return Err(AbError::Other(format!(
            "dblclick {}: 元素处于 disabled 状态",
            target.describe()
        )));
    }
    let (danger, danger_reason) = danger_gate(&probe, target, approval, space, "DBLCLICK").await?;
    let point = probe_point(&probe);
    let before_url = client.current_url().await.unwrap_or_default();
    dispatch_mouse(client, "mouseMoved", point.x, point.y, 0).await?;
    dispatch_mouse(client, "mousePressed", point.x, point.y, 1).await?;
    dispatch_mouse(client, "mouseReleased", point.x, point.y, 1).await?;
    dispatch_mouse(client, "mousePressed", point.x, point.y, 2).await?;
    dispatch_mouse(client, "mouseReleased", point.x, point.y, 2).await?;
    settle(client, &before_url).await;
    Ok(ClickOutcome {
        mode: "mouse",
        tag: point.tag,
        name: point.name,
        danger,
        danger_reason,
    })
}
