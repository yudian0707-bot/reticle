//! `reticle emulate`：移动端设备与媒体偏好模拟（0.10.0 Wave 2）。
//!
//! preset（desktop/mobile/tablet/iphone/android）+ 独立覆盖项；
//! 双引擎兼容：核心 setDeviceMetricsOverride 必须成功，次级 Emulation 域
//! （touch / media / UA）在 Obscura 上若不支持则记入 `warnings` 优雅降级。

use crate::cdp::CdpClient;
use crate::error::{AbError, Result};
use serde_json::{json, Value};

/// 内置设备预设。
#[derive(Debug, Clone, Copy)]
pub struct DevicePreset {
    pub name: &'static str,
    pub w: u32,
    pub h: u32,
    pub dpr: f64,
    pub mobile: bool,
    pub touch: bool,
    /// 空 = 不改 UA（桌面）。
    pub ua: &'static str,
}

const UA_ANDROID: &str = "Mozilla/5.0 (Linux; Android 14; Pixel 8) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Mobile Safari/537.36";
const UA_IPHONE: &str = "Mozilla/5.0 (iPhone; CPU iPhone OS 17_5 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.5 Mobile/15E148 Safari/604.1";
const UA_IPAD: &str = "Mozilla/5.0 (iPad; CPU OS 17_5 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.5 Mobile/15E148 Safari/604.1";

/// 全部预设（`--device` 取值）。
pub const PRESETS: &[DevicePreset] = &[
    DevicePreset {
        name: "desktop",
        w: 1440,
        h: 900,
        dpr: 1.0,
        mobile: false,
        touch: false,
        ua: "",
    },
    DevicePreset {
        name: "mobile",
        w: 412,
        h: 839,
        dpr: 2.625,
        mobile: true,
        touch: true,
        ua: UA_ANDROID,
    },
    DevicePreset {
        name: "android",
        w: 412,
        h: 839,
        dpr: 2.625,
        mobile: true,
        touch: true,
        ua: UA_ANDROID,
    },
    DevicePreset {
        name: "iphone",
        w: 390,
        h: 844,
        dpr: 3.0,
        mobile: true,
        touch: true,
        ua: UA_IPHONE,
    },
    DevicePreset {
        name: "tablet",
        w: 820,
        h: 1180,
        dpr: 2.0,
        mobile: true,
        touch: true,
        ua: UA_IPAD,
    },
];

/// 按名字找预设（大小写不敏感）。
pub fn preset(name: &str) -> Result<&'static DevicePreset> {
    let low = name.trim().to_ascii_lowercase();
    PRESETS.iter().find(|p| p.name == low).ok_or_else(|| {
        let names: Vec<&str> = PRESETS.iter().map(|p| p.name).collect();
        AbError::BadArg(format!(
            "未知 --device {name}（可选：{}）",
            names.join(" / ")
        ))
    })
}

/// 解析 `1280x720`（也接受 `X`）。
pub fn parse_viewport(raw: &str) -> Result<(u32, u32)> {
    let low = raw.trim().to_ascii_lowercase();
    let (w, h) = low
        .split_once(['x', '×'])
        .ok_or_else(|| AbError::BadArg(format!("--viewport 需形如 1280x720，收到: {raw}")))?;
    let w: u32 = w
        .trim()
        .parse()
        .map_err(|_| AbError::BadArg(format!("--viewport 宽不是数字: {raw}")))?;
    let h: u32 = h
        .trim()
        .parse()
        .map_err(|_| AbError::BadArg(format!("--viewport 高不是数字: {raw}")))?;
    if !(200..=10000).contains(&w) || !(200..=10000).contains(&h) {
        return Err(AbError::BadArg(format!(
            "--viewport 宽高需在 200..10000，收到: {raw}"
        )));
    }
    Ok((w, h))
}

async fn try_call(
    client: &CdpClient,
    method: &str,
    params: Value,
    warnings: &mut Vec<String>,
) -> bool {
    match client.page_call(method, params).await {
        Ok(_) => true,
        Err(e) => {
            warnings.push(format!("{method}: {}", first_line(&e.to_string())));
            false
        }
    }
}

fn first_line(s: &str) -> String {
    s.lines().next().unwrap_or("").chars().take(160).collect()
}

/// 应用模拟参数；返回结果 JSON（`{ ok:true, ... }`）。
pub async fn emulate(client: &CdpClient, args: &crate::agent::cmd::EmulateArgs) -> Result<Value> {
    let mut warnings: Vec<String> = Vec::new();
    if args.reset {
        let _ = try_call(
            client,
            "Emulation.clearDeviceMetricsOverride",
            json!({}),
            &mut warnings,
        )
        .await;
        let _ = try_call(
            client,
            "Emulation.setEmulatedMedia",
            json!({"features": []}),
            &mut warnings,
        )
        .await;
        let _ = try_call(
            client,
            "Emulation.setTouchEmulationEnabled",
            json!({"enabled": false}),
            &mut warnings,
        )
        .await;
        let _ = try_call(
            client,
            "Emulation.setUserAgentOverride",
            json!({"userAgent": ""}),
            &mut warnings,
        )
        .await;
        return Ok(json!({"ok": true, "reset": true, "warnings": warnings}));
    }
    let dev = match &args.device {
        Some(name) => Some(preset(name)?),
        None => None,
    };
    // 校验性参数先验（错就 BadArg，不碰页面）。
    let vp = match &args.viewport {
        Some(v) => Some(parse_viewport(v)?),
        None => None,
    };
    if let Some(d) = args.dpr {
        if !d.is_finite() || !(0.5..=4.0).contains(&d) {
            return Err(AbError::BadArg(format!("--dpr 需在 0.5..=4.0，收到: {d}")));
        }
    }
    let scheme = match args.color_scheme.as_deref() {
        Some(v) => {
            let low = v.trim().to_ascii_lowercase();
            if !matches!(low.as_str(), "dark" | "light" | "no-preference") {
                return Err(AbError::BadArg(format!(
                    "--color-scheme 只支持 dark|light|no-preference，收到: {v}"
                )));
            }
            Some(low)
        }
        None => None,
    };
    let motion = match args.reduced_motion.as_deref() {
        Some(v) => {
            let low = v.trim().to_ascii_lowercase();
            if !matches!(low.as_str(), "reduce" | "no-preference") {
                return Err(AbError::BadArg(format!(
                    "--reduced-motion 只支持 reduce|no-preference，收到: {v}"
                )));
            }
            Some(low)
        }
        None => None,
    };

    let mut out = json!({"ok": true, "reset": false});
    // 1) 设备指标（preset 或 viewport/dpr/touch 任一给了就应用）
    let wants_metrics = dev.is_some() || vp.is_some() || args.dpr.is_some() || args.touch;
    if wants_metrics {
        let (mut w, mut h) = match (vp, dev) {
            (Some(v), _) => v,
            (None, Some(p)) => (p.w, p.h),
            (None, None) => {
                // 只给 --dpr/--touch：沿用当前 innerWidth/Height
                let cur = client
                    .evaluate("JSON.stringify([innerWidth, innerHeight])")
                    .await
                    .unwrap_or(Value::Null);
                let arr: Vec<u32> = cur
                    .as_str()
                    .and_then(|s| serde_json::from_str(s).ok())
                    .unwrap_or_else(|| vec![1280, 800]);
                (
                    arr.first().copied().unwrap_or(1280),
                    arr.get(1).copied().unwrap_or(800),
                )
            }
        };
        if w < 200 {
            w = 412;
        }
        if h < 200 {
            h = 839;
        }
        let dpr = args.dpr.or(dev.map(|p| p.dpr)).unwrap_or(1.0);
        let mobile = dev.map(|p| p.mobile).unwrap_or(false);
        let touch = args.touch || dev.map(|p| p.touch).unwrap_or(false);
        let res = client
            .page_call(
                "Emulation.setDeviceMetricsOverride",
                json!({
                    "width": w, "height": h, "deviceScaleFactor": dpr, "mobile": mobile,
                    "screenWidth": w, "screenHeight": h
                }),
            )
            .await;
        if let Err(e) = res {
            return Err(AbError::Cdp(format!(
                "Emulation.setDeviceMetricsOverride 失败: {}",
                first_line(&e.to_string())
            )));
        }
        let _ = try_call(
            client,
            "Emulation.setTouchEmulationEnabled",
            json!({"enabled": touch, "maxTouchPoints": if touch { 5 } else { 1 }}),
            &mut warnings,
        )
        .await;
        out["viewport"] = json!({"width": w, "height": h});
        out["dpr"] = json!(dpr);
        out["mobile"] = json!(mobile);
        out["touch"] = json!(touch);
        if let Some(p) = dev {
            out["device"] = json!(p.name);
        }
    }
    // 2) 媒体特性（color-scheme / reduced-motion）
    if scheme.is_some() || motion.is_some() {
        let mut features = Vec::new();
        if let Some(s) = &scheme {
            features.push(json!({"name": "prefers-color-scheme", "value": s}));
            out["color_scheme"] = json!(s);
        }
        if let Some(m) = &motion {
            features.push(json!({"name": "prefers-reduced-motion", "value": m}));
            out["reduced_motion"] = json!(m);
        }
        let _ = try_call(
            client,
            "Emulation.setEmulatedMedia",
            json!({"features": features}),
            &mut warnings,
        )
        .await;
    }
    // 3) UA（显式 --ua 优先，否则 preset 自带）
    let ua = args
        .ua
        .clone()
        .filter(|u| !u.is_empty())
        .or_else(|| dev.map(|p| p.ua.to_string()).filter(|u| !u.is_empty()));
    if let Some(ua) = ua {
        if try_call(
            client,
            "Emulation.setUserAgentOverride",
            json!({"userAgent": ua}),
            &mut warnings,
        )
        .await
        {
            out["ua"] = json!(ua);
        }
    }
    out["warnings"] = json!(warnings);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presets_match_spec() {
        assert_eq!(
            (preset("iphone").unwrap().w, preset("iphone").unwrap().h),
            (390, 844)
        );
        assert_eq!(preset("iphone").unwrap().dpr, 3.0);
        assert_eq!(
            (preset("android").unwrap().w, preset("android").unwrap().h),
            (412, 839)
        );
        assert_eq!(preset("mobile").unwrap().dpr, 2.625);
        assert_eq!(
            (preset("tablet").unwrap().w, preset("tablet").unwrap().h),
            (820, 1180)
        );
        assert_eq!(preset("tablet").unwrap().dpr, 2.0);
        assert_eq!(
            (preset("desktop").unwrap().w, preset("desktop").unwrap().h),
            (1440, 900)
        );
        assert!(!preset("desktop").unwrap().touch);
        assert!(preset("bogus").is_err());
    }

    #[test]
    fn viewport_parsing_and_bounds() {
        assert_eq!(parse_viewport("1280x720").unwrap(), (1280, 720));
        assert_eq!(parse_viewport("800X600").unwrap(), (800, 600));
        assert!(parse_viewport("1280").is_err());
        assert!(parse_viewport("50x50").is_err());
        assert!(parse_viewport("axb").is_err());
    }
}
