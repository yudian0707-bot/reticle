//! `screenshot --annotate`：纯 Rust 端往 PNG 像素画光学标注（零 DOM 注入，0.9.0）。
//!
//! 采集（isolated world）→ PNG 解码 → 画琥珀框 + 黑曜石编号胶囊 → PNG 编码。

use super::*;
use crate::cdp::CdpClient;
use crate::error::{AbError, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// 一个被标注的交互元素（视口 CSS 像素坐标）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Annotation {
    #[serde(rename = "ref")]
    pub r#ref: u32,
    pub role: String,
    pub name: String,
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

/// 采集结果：标注表 + 视口 CSS 尺寸 + dpr。
pub struct AnnotateInput {
    pub items: Vec<Annotation>,
    pub vw: f64,
    pub vh: f64,
    pub dpr: f64,
}

/// 从 isolated world 采集当前视口可见交互元素（`window.__ab.annotateTargets`）。
pub async fn collect_targets(client: &CdpClient) -> Result<AnnotateInput> {
    ensure_query_api(client).await?;
    let js = "window.__ab && window.__ab.annotateTargets ? window.__ab.annotateTargets() : null";
    let value: Value = client.evaluate_isolated(js).await?;
    if value.get("ok").and_then(Value::as_bool) != Some(true) {
        return Err(AbError::Other(
            "annotateTargets 不可用（页面未注入查询引擎）".to_string(),
        ));
    }
    let items: Vec<Annotation> =
        serde_json::from_value(value.get("items").cloned().unwrap_or_else(|| json!([])))
            .map_err(|e| AbError::Other(format!("annotateTargets 结果解析失败: {e}")))?;
    Ok(AnnotateInput {
        items,
        vw: value.get("vw").and_then(Value::as_f64).unwrap_or(0.0),
        vh: value.get("vh").and_then(Value::as_f64).unwrap_or(0.0),
        dpr: value.get("dpr").and_then(Value::as_f64).unwrap_or(1.0),
    })
}

/// RGBA8 画布。
struct Canvas {
    w: u32,
    h: u32,
    px: Vec<u8>,
}

fn decode_png(bytes: &[u8]) -> Result<Canvas> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder
        .read_info()
        .map_err(|e| AbError::Other(format!("PNG 解码失败: {e}")))?;
    let buf_len = reader
        .output_buffer_size()
        .ok_or_else(|| AbError::Other("PNG 输出缓冲尺寸未知".to_string()))?;
    let mut buf = vec![0u8; buf_len];
    let info = reader
        .next_frame(&mut buf)
        .map_err(|e| AbError::Other(format!("PNG 帧读取失败: {e}")))?;
    let data = &buf[..info.buffer_size()];
    let (w, h) = (info.width, info.height);
    let mut px = vec![0u8; (w as usize) * (h as usize) * 4];
    match info.color_type {
        png::ColorType::Rgba => px.copy_from_slice(data),
        png::ColorType::Rgb => {
            for (i, c) in data.chunks_exact(3).enumerate() {
                px[i * 4..i * 4 + 3].copy_from_slice(c);
                px[i * 4 + 3] = 255;
            }
        }
        png::ColorType::Grayscale => {
            for (i, g) in data.iter().enumerate() {
                px[i * 4] = *g;
                px[i * 4 + 1] = *g;
                px[i * 4 + 2] = *g;
                px[i * 4 + 3] = 255;
            }
        }
        png::ColorType::GrayscaleAlpha => {
            for (i, c) in data.chunks_exact(2).enumerate() {
                px[i * 4] = c[0];
                px[i * 4 + 1] = c[0];
                px[i * 4 + 2] = c[0];
                px[i * 4 + 3] = c[1];
            }
        }
        other => return Err(AbError::Other(format!("不支持的 PNG 颜色类型: {other:?}"))),
    }
    Ok(Canvas { w, h, px })
}

fn encode_png(c: &Canvas) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut out, c.w, c.h);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        let mut w = enc
            .write_header()
            .map_err(|e| AbError::Other(format!("PNG 写头失败: {e}")))?;
        w.write_image_data(&c.px)
            .map_err(|e| AbError::Other(format!("PNG 写图失败: {e}")))?;
    }
    Ok(out)
}

impl Canvas {
    fn blend(&mut self, x: i64, y: i64, rgb: [u8; 3], a: f32) {
        if x < 0 || y < 0 || x as u32 >= self.w || y as u32 >= self.h {
            return;
        }
        let i = ((y as usize) * (self.w as usize) + (x as usize)) * 4;
        for k in 0..3 {
            let d = self.px[i + k] as f32;
            self.px[i + k] = (d * (1.0 - a) + rgb[k] as f32 * a)
                .round()
                .clamp(0.0, 255.0) as u8;
        }
        self.px[i + 3] = 255;
    }

    fn fill_rect(&mut self, x: i64, y: i64, w: i64, h: i64, rgb: [u8; 3], a: f32) {
        for yy in y..y + h {
            for xx in x..x + w {
                self.blend(xx, yy, rgb, a);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn stroke_rect(&mut self, x: i64, y: i64, w: i64, h: i64, t: i64, rgb: [u8; 3], a: f32) {
        if w <= 0 || h <= 0 {
            return;
        }
        let t = t.max(1);
        self.fill_rect(x, y, w, t, rgb, a);
        self.fill_rect(x, y + h - t, w, t, rgb, a);
        self.fill_rect(x, y, t, h, rgb, a);
        self.fill_rect(x + w - t, y, t, h, rgb, a);
    }
}

/// 5×7 等宽点阵字（只含 `@` 与数字：编号胶囊用）。
const GLYPHS: [[u8; 7]; 11] = [
    [14, 17, 23, 21, 23, 16, 14], // @
    [14, 17, 19, 21, 25, 17, 14], // 0
    [4, 12, 4, 4, 4, 4, 14],      // 1
    [14, 17, 1, 2, 4, 8, 31],     // 2
    [30, 1, 1, 14, 1, 1, 30],     // 3
    [2, 6, 10, 18, 31, 2, 2],     // 4
    [31, 16, 30, 1, 1, 17, 14],   // 5
    [6, 8, 16, 30, 17, 17, 14],   // 6
    [31, 1, 2, 4, 8, 8, 8],       // 7
    [14, 17, 17, 14, 17, 17, 14], // 8
    [14, 17, 17, 15, 1, 2, 12],   // 9
];

fn glyph_index(ch: char) -> Option<usize> {
    match ch {
        '@' => Some(0),
        '0'..='9' => Some(ch as usize - '0' as usize + 1),
        _ => None,
    }
}

/// 返回 (像素宽, 像素高)。`scale` = 每个点阵像素放大的边长。
fn text_size(text: &str, scale: i64) -> (i64, i64) {
    let n = text.chars().count() as i64;
    (n * 6 * scale - scale, 7 * scale)
}

fn draw_text(c: &mut Canvas, text: &str, x: i64, y: i64, scale: i64, rgb: [u8; 3]) {
    let mut cx = x;
    for ch in text.chars() {
        if let Some(gi) = glyph_index(ch) {
            for (row, bits) in GLYPHS[gi].iter().enumerate() {
                for col in 0..5 {
                    if bits & (1 << (4 - col)) != 0 {
                        c.fill_rect(
                            cx + col as i64 * scale,
                            y + row as i64 * scale,
                            scale,
                            scale,
                            rgb,
                            1.0,
                        );
                    }
                }
            }
        }
        cx += 6 * scale;
    }
}

const AMBER: [u8; 3] = [0xD7, 0xA0, 0x52];
const INK: [u8; 3] = [0x14, 0x17, 0x1A];
const BONE: [u8; 3] = [0xEC, 0xEA, 0xE4];

/// 往 PNG 上画 Leica 墨/琥珀光学标注（不碰页面 DOM）。
pub fn annotate_png(bytes: &[u8], input: &AnnotateInput) -> Result<Vec<u8>> {
    let mut c = decode_png(bytes)?;
    let vw = if input.vw > 0.0 { input.vw } else { c.w as f64 };
    let vh = if input.vh > 0.0 { input.vh } else { c.h as f64 };
    let sx = c.w as f64 / vw;
    let sy = c.h as f64 / vh;
    let scale: i64 = if c.w >= 1200 { 3 } else { 1 };
    let border: i64 = if c.w >= 1200 { 2 } else { 1 };
    let mut placed: Vec<(i64, i64, i64, i64)> = Vec::new();
    for a in &input.items {
        let x = (a.x * sx).round() as i64;
        let y = (a.y * sy).round() as i64;
        let w = (a.w * sx).round().max(2.0) as i64;
        let h = (a.h * sy).round().max(2.0) as i64;
        c.fill_rect(x, y, w, h, AMBER, 0.07);
        c.stroke_rect(x, y, w, h, border, AMBER, 0.95);
        let label = format!("@{}", a.r#ref);
        let (tw, th) = text_size(&label, scale);
        let pad_x = 3 * scale;
        let pad_y = 2 * scale;
        let bw = tw + pad_x * 2;
        let bh = th + pad_y * 2;
        let mut bx = x.clamp(1, (c.w as i64 - bw - 1).max(1));
        let mut by = y - bh - 3;
        if by < 1 {
            by = (y + 3).min((c.h as i64 - bh - 1).max(1));
        }
        for _ in 0..6 {
            let clash = placed
                .iter()
                .any(|p| bx < p.0 + p.2 && bx + bw > p.0 && by < p.1 + p.3 && by + bh > p.1);
            if !clash {
                break;
            }
            let next_below = by + bh + 2;
            if next_below + bh < c.h as i64 {
                by = next_below;
            } else {
                bx = (bx - bw / 2 - 4).max(1);
            }
        }
        c.fill_rect(bx, by, bw, bh, INK, 0.96);
        c.stroke_rect(bx, by, bw, bh, 1, AMBER, 1.0);
        draw_text(&mut c, &label, bx + pad_x, by + pad_y, scale, BONE);
        placed.push((bx, by, bw, bh));
    }
    encode_png(&c)
}

/// 视口 PNG 字节（不落盘）。
pub async fn capture_png(client: &CdpClient) -> Result<Vec<u8>> {
    let _ = client.page_call("Page.bringToFront", Value::Null).await;
    let result = client
        .page_call(
            "Page.captureScreenshot",
            serde_json::json!({ "format": "png", "fromSurface": true, "captureBeyondViewport": false }),
        )
        .await?;
    let data = crate::cdp::protocol::parse_screenshot(&result)?;
    base64::engine::general_purpose::STANDARD
        .decode(data.as_bytes())
        .map_err(|e| AbError::Other(format!("截图 base64 解码失败: {e}")))
}

/// 按 CSS 像素矩形裁剪截 PNG（元素截屏用）。
pub async fn capture_clip_png(
    client: &CdpClient,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
) -> Result<Vec<u8>> {
    let _ = client.page_call("Page.bringToFront", Value::Null).await;
    let result = client
        .page_call(
            "Page.captureScreenshot",
            serde_json::json!({
                "format": "png",
                "fromSurface": true,
                "captureBeyondViewport": true,
                "clip": { "x": x, "y": y, "width": w, "height": h, "scale": 1 }
            }),
        )
        .await?;
    let data = crate::cdp::protocol::parse_screenshot(&result)?;
    base64::engine::general_purpose::STANDARD
        .decode(data.as_bytes())
        .map_err(|e| AbError::Other(format!("截图 base64 解码失败: {e}")))
}

/// 目标元素的视口 CSS 矩形（先滚入视口）：`(x, y, w, h)`。
pub async fn target_rect(
    client: &CdpClient,
    target: &Target,
    expect_doc: Option<&str>,
) -> Result<(f64, f64, f64, f64)> {
    const RECT_JS: &str = r#"(() => {
  'use strict';
/*TARGET*/
  if (!el.isConnected) return { ok: false, reason: 'detached', hint: '元素已从 DOM 移除，请重新 snapshot' };
  try { el.scrollIntoView({ block: 'center', inline: 'center' }); } catch (e) {}
  const r = el.getBoundingClientRect();
  // 返回文档坐标（加滚动偏移）：captureBeyondViewport 的 clip 用文档坐标。
  return { ok: true, x: r.left + window.scrollX, y: r.top + window.scrollY, w: r.width, h: r.height };
})()"#;
    let probe = client
        .evaluate_isolated(&super::probes::with_target(RECT_JS, target, expect_doc))
        .await?;
    if probe.get("ok").and_then(Value::as_bool) != Some(true) {
        return Err(super::probes::to_error(&probe, "screenshot", target));
    }
    Ok((
        probe.get("x").and_then(Value::as_f64).unwrap_or(0.0),
        probe.get("y").and_then(Value::as_f64).unwrap_or(0.0),
        probe.get("w").and_then(Value::as_f64).unwrap_or(0.0),
        probe.get("h").and_then(Value::as_f64).unwrap_or(0.0),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn annotate_draws_amber_border_and_ink_pill() {
        let mut c = Canvas {
            w: 160,
            h: 100,
            px: vec![255u8; 160 * 100 * 4],
        };
        for p in c.px.chunks_exact_mut(4) {
            p[3] = 255;
        }
        let png_in = encode_png(&c).expect("encode");
        let input = AnnotateInput {
            items: vec![Annotation {
                r#ref: 1000,
                role: "button".into(),
                name: "Go".into(),
                x: 40.0,
                y: 50.0,
                w: 60.0,
                h: 24.0,
            }],
            vw: 160.0,
            vh: 100.0,
            dpr: 1.0,
        };
        let out = annotate_png(&png_in, &input).expect("annotate");
        let img = decode_png(&out).expect("decode");
        let mut amber = 0;
        let mut ink = 0;
        for p in img.px.chunks_exact(4) {
            if p[0] > 180 && (130..195).contains(&p[1]) && p[2] < 120 {
                amber += 1;
            }
            if p[0] < 40 && p[1] < 40 && p[2] < 45 {
                ink += 1;
            }
        }
        assert!(amber > 100, "amber={amber}");
        assert!(ink > 100, "ink={ink}");
    }
}
