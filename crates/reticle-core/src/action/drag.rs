use super::*;
use crate::cdp::CdpClient;
use crate::error::Result;
use serde_json::Value;

/// 拖拽结果（起点 → 终点，视口坐标）。
#[derive(Debug, Clone)]
pub struct DragOutcome {
    /// 起点 x
    pub from_x: f64,
    /// 起点 y
    pub from_y: f64,
    /// 终点 x
    pub to_x: f64,
    /// 终点 y
    pub to_y: f64,
    /// 起点元素标签
    pub from_tag: String,
    /// 起点元素名字
    pub from_name: String,
    /// 终点元素标签
    pub to_tag: String,
    /// 终点元素名字
    pub to_name: String,
    /// 中间派发了多少次「按住移动」
    pub steps: usize,
}

/// 按住期间派发几次移动：至少 2 次，浏览器才会把 pressed 之后的移动认成拖拽
/// （HTML5 的 dragstart / dragover 靠的就是连续的 buttons=1 移动）。
const DRAG_STEPS: usize = 6;

/// 从 `from` 元素拖到 `to` 元素（dragAndDrop）。
///
/// 事件序列：move(起点) → press → N 次「按住移动」（线性插值，buttons=1）→ release(终点)。
/// 两个元素的坐标在**同一次注入**里算：两次独立注入各自 `scrollIntoView` 会把对方的
/// 坐标算错（第二次滚动让第一个元素挪了位置）。
pub async fn drag(client: &CdpClient, from: &Target, to: &Target) -> Result<DragOutcome> {
    let probe = client
        .evaluate_isolated(&with_two_targets(DRAG_PROBE_JS, from, to))
        .await?;
    if probe.get("ok").and_then(Value::as_bool) != Some(true) {
        let which = probe
            .get("target")
            .and_then(Value::as_str)
            .unwrap_or("from");
        let t = if which == "to" { to } else { from };
        return Err(to_error(&probe, &format!("drag({which})"), t));
    }
    let point_of = |key: &str, field: &str| {
        probe
            .get(key)
            .and_then(|v| v.get(field))
            .and_then(Value::as_f64)
            .unwrap_or(0.0)
    };
    let text_of = |key: &str, field: &str| {
        probe
            .get(key)
            .and_then(|v| v.get(field))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string()
    };
    let (from_x, from_y) = (point_of("from", "x"), point_of("from", "y"));
    let (to_x, to_y) = (point_of("to", "x"), point_of("to", "y"));
    let before_url = client.current_url().await.unwrap_or_default();

    dispatch_mouse(client, "mouseMoved", from_x, from_y, 0).await?;
    dispatch_mouse(client, "mousePressed", from_x, from_y, 1).await?;
    for step in 1..=DRAG_STEPS {
        let t = step as f64 / DRAG_STEPS as f64;
        let x = from_x + (to_x - from_x) * t;
        let y = from_y + (to_y - from_y) * t;
        dispatch_drag_move(client, x, y).await?;
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    dispatch_mouse(client, "mouseReleased", to_x, to_y, 1).await?;
    settle(client, &before_url).await;

    Ok(DragOutcome {
        from_x,
        from_y,
        to_x,
        to_y,
        from_tag: text_of("from", "tag"),
        from_name: text_of("from", "name"),
        to_tag: text_of("to", "tag"),
        to_name: text_of("to", "name"),
        steps: DRAG_STEPS,
    })
}
