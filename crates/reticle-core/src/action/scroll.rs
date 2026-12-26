use super::*;
use crate::cdp::CdpClient;
use crate::error::{AbError, Result};
use serde_json::{json, Value};

/// 滚动方向。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrollSpec {
    /// 向上滚一屏（0.8 视口）
    Up,
    /// 向下滚一屏（0.8 视口）
    Down,
    /// 回到顶部
    Top,
    /// 到底部
    Bottom,
    /// 按像素滚动（正数向下）
    By(i64),
}

impl ScrollSpec {
    /// 解析 `scroll <up|down|top|bottom|N>`。
    pub fn parse(raw: &str) -> Result<Self> {
        let trimmed = raw.trim();
        match trimmed.to_ascii_lowercase().as_str() {
            "up" => Ok(ScrollSpec::Up),
            "down" => Ok(ScrollSpec::Down),
            "top" => Ok(ScrollSpec::Top),
            "bottom" => Ok(ScrollSpec::Bottom),
            _ => {
                let n: i64 = trimmed.parse().map_err(|_| {
                    AbError::BadArg(format!(
                        "scroll 的参数必须是 up/down/top/bottom 或整数像素，收到: {trimmed}"
                    ))
                })?;
                Ok(ScrollSpec::By(n))
            }
        }
    }

    fn mode(self) -> &'static str {
        match self {
            ScrollSpec::Up => "up",
            ScrollSpec::Down => "down",
            ScrollSpec::Top => "top",
            ScrollSpec::Bottom => "bottom",
            ScrollSpec::By(_) => "by",
        }
    }

    fn amount(self, viewport: f64) -> i64 {
        match self {
            ScrollSpec::By(n) => n.abs(),
            _ => ((viewport * 0.8) as i64).max(200),
        }
    }
}

/// 滚动结果。
#[derive(Debug, Clone)]
pub struct ScrollOutcome {
    /// 滚动前位置
    pub before: f64,
    /// 滚动后位置
    pub after: f64,
    /// 可滚动上限
    pub max: f64,
    /// 是否使用了鼠标滚轮回退
    pub via_wheel: bool,
}

/// 滚动页面。
pub async fn scroll(client: &CdpClient, spec: ScrollSpec) -> Result<ScrollOutcome> {
    // 0.6.0：一次求值搞定（之前是「读 viewport → 滚 → 再读 scrollY」三次往返）。
    // viewport 由 JS 自己读；只有回退到滚轮事件的分支才需要补读一次 scrollY。
    let amount_expr = match spec {
        ScrollSpec::By(n) => n.to_string(),
        // 与 ScrollSpec::amount() 同口径：视口 80%，至少 200px。
        _ => "Math.max(200, Math.round(viewport * 0.8))".to_string(),
    };
    let js = SCROLL_JS
        .replace("/*MODE*/", &format!("{:?}", spec.mode()))
        .replace("/*AMOUNT*/", &amount_expr);
    let value = client.evaluate_isolated(&js).await?;
    let before = value.get("before").and_then(Value::as_f64).unwrap_or(0.0);
    let after = value.get("after").and_then(Value::as_f64).unwrap_or(0.0);
    let max = value.get("max").and_then(Value::as_f64).unwrap_or(0.0);
    let viewport = value
        .get("viewport")
        .and_then(Value::as_f64)
        .unwrap_or(900.0);

    // 文档本身滚不动（例如滚动发生在内部容器里）时，回退到鼠标滚轮。
    let mut via_wheel = false;
    if (after - before).abs() < 1.0 && matches!(spec, ScrollSpec::Up | ScrollSpec::Down) {
        let delta = match spec {
            ScrollSpec::Down => spec.amount(viewport),
            _ => -spec.amount(viewport),
        };
        let cx = 100.0_f64;
        let cy = (viewport / 2.0).max(10.0);
        client
            .page_call(
                "Input.dispatchMouseEvent",
                json!({
                    "type": "mouseWheel",
                    "x": cx,
                    "y": cy,
                    "deltaX": 0,
                    "deltaY": delta,
                    "pointerType": "mouse",
                }),
            )
            .await?;
        tokio::time::sleep(std::time::Duration::from_millis(120)).await;
        via_wheel = true;
    }

    let final_pos = if via_wheel {
        client
            .evaluate_isolated("Number(window.scrollY || (document.scrollingElement && document.scrollingElement.scrollTop) || 0)")
            .await
            .ok()
            .and_then(|v| v.as_f64())
            .unwrap_or(after)
    } else {
        after
    };

    Ok(ScrollOutcome {
        before,
        after: final_pos,
        max,
        via_wheel,
    })
}
