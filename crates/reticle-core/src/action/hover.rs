use super::*;
use crate::cdp::CdpClient;
use crate::error::Result;
use serde_json::Value;

/// 元素中心的视口坐标（hover / dblclick 用）。
#[derive(Debug, Clone)]
pub struct PointOutcome {
    /// 视口坐标 x
    pub x: f64,
    /// 视口坐标 y
    pub y: f64,
    /// 元素标签名
    pub tag: String,
    /// 元素可见名字
    pub name: String,
}

pub fn probe_point(probe: &Value) -> PointOutcome {
    PointOutcome {
        x: probe.get("x").and_then(Value::as_f64).unwrap_or(0.0),
        y: probe.get("y").and_then(Value::as_f64).unwrap_or(0.0),
        tag: probe
            .get("tag")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        name: probe
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
    }
}

/// 把鼠标移到元素中心（只派发 `mouseMoved`，不按下、不点击）。
///
/// 用与 [`click`] 同一份 probe：元素不可见 / 在视口外 / 被遮挡时如实报错，而不是
/// 「移到一个其实不在那儿的位置」。`disabled` 不拦 —— 禁用元素也能 hover。
pub async fn hover(
    client: &CdpClient,
    target: &Target,
    expect_doc: Option<&str>,
) -> Result<PointOutcome> {
    // 引擎在 isolated world：探针（解析 ref / 读 __ab）必须去那个 world 里跑。
    let probe = client
        .evaluate_isolated(&probe_call(target, expect_doc))
        .await?;
    if probe.get("ok").and_then(Value::as_bool) != Some(true) {
        return Err(to_error(&probe, "hover", target));
    }
    let point = probe_point(&probe);
    dispatch_mouse(client, "mouseMoved", point.x, point.y, 0).await?;
    // 给 mouseover / hover 菜单的处理器一点时间跑（不改变「不点击」的语义）。
    tokio::time::sleep(std::time::Duration::from_millis(80)).await;
    Ok(point)
}
