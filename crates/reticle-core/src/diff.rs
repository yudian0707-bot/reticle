//! 纯 Rust 结构快照比对与 PNG 像素视觉比对（0.11.0 Wave 3，零新依赖）。
//!
//! 供 `reticle diff`（CLI 与 CI 门禁 `--fail-on-diff`）调用。

use std::collections::BTreeMap;
use std::path::Path;

use serde_json::{json, Value};

use crate::error::{AbError, Result};

/// 快照文本级结构比对结果。
#[derive(Debug, Clone)]
pub struct TextDiffReport {
    pub total_a: usize,
    pub total_b: usize,
    pub added: Vec<String>,
    pub removed: Vec<String>,
    pub unchanged: usize,
    pub diff_pct: f64,
}

impl TextDiffReport {
    pub fn to_json(&self) -> Value {
        json!({
            "total_a": self.total_a,
            "total_b": self.total_b,
            "unchanged": self.unchanged,
            "added_count": self.added.len(),
            "removed_count": self.removed.len(),
            "diff_pct": round2(self.diff_pct),
            "added": self.added,
            "removed": self.removed,
        })
    }
}

/// 忽略动态 ref 号（`[ref=1001]` → `[ref=*]`），聚焦真实语义增删变化。
fn normalize_snapshot_line(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut rest = line.trim_end();
    while let Some(pos) = rest.find("ref=") {
        out.push_str(&rest[..pos]);
        out.push_str("ref=*");
        let after = &rest[pos + 4..];
        let digits = after.bytes().take_while(|b| b.is_ascii_digit()).count();
        rest = &after[digits..];
    }
    out.push_str(rest);
    out
}

/// 计算两份快照文本的多重集行级差异（忽略 ref 编号漂移与空行）。
pub fn diff_snapshot_text(a: &str, b: &str) -> TextDiffReport {
    let lines_a: Vec<String> = a
        .lines()
        .map(normalize_snapshot_line)
        .filter(|l| !l.trim().is_empty())
        .collect();
    let lines_b: Vec<String> = b
        .lines()
        .map(normalize_snapshot_line)
        .filter(|l| !l.trim().is_empty())
        .collect();

    let mut counts_a: BTreeMap<&str, usize> = BTreeMap::new();
    for l in &lines_a {
        *counts_a.entry(l.as_str()).or_insert(0) += 1;
    }
    let mut counts_b: BTreeMap<&str, usize> = BTreeMap::new();
    for l in &lines_b {
        *counts_b.entry(l.as_str()).or_insert(0) += 1;
    }

    let mut added = Vec::new();
    let mut removed = Vec::new();
    let mut unchanged = 0usize;

    let mut rem_a = counts_a.clone();
    for l in &lines_b {
        if let Some(c) = rem_a.get_mut(l.as_str()) {
            if *c > 0 {
                *c -= 1;
                unchanged += 1;
                continue;
            }
        }
        added.push(l.clone());
    }
    let mut rem_b = counts_b;
    for l in &lines_a {
        if let Some(c) = rem_b.get_mut(l.as_str()) {
            if *c > 0 {
                *c -= 1;
                continue;
            }
        }
        removed.push(l.clone());
    }

    let denom = lines_a.len().max(lines_b.len());
    let diff_pct = if denom == 0 {
        0.0
    } else {
        let changed = added.len().max(removed.len());
        (changed as f64 / denom as f64) * 100.0
    };

    TextDiffReport {
        total_a: lines_a.len(),
        total_b: lines_b.len(),
        added,
        removed,
        unchanged,
        diff_pct,
    }
}

/// 纯 Rust PNG 视觉像素比对结果。
#[derive(Debug, Clone)]
pub struct VisualDiffReport {
    pub width_a: u32,
    pub height_a: u32,
    pub width_b: u32,
    pub height_b: u32,
    pub dimensions_match: bool,
    pub total_pixels: u64,
    pub diff_pixels: u64,
    pub diff_pct: f64,
    pub diff_png: Option<String>,
}

impl VisualDiffReport {
    pub fn to_json(&self) -> Value {
        json!({
            "width_a": self.width_a,
            "height_a": self.height_a,
            "width_b": self.width_b,
            "height_b": self.height_b,
            "dimensions_match": self.dimensions_match,
            "total_pixels": self.total_pixels,
            "diff_pixels": self.diff_pixels,
            "diff_pct": round2(self.diff_pct),
            "diff_png": self.diff_png,
        })
    }
}

/// 单张图片或合并对比画布的最大 RGBA 缓冲上限（128 MiB = 33,554,432 像素），防跨尺寸 OOM 炸弹。
const MAX_RGBA_BYTES: usize = 128 * 1024 * 1024;

fn checked_rgba_len(w: u32, h: u32, label: &str) -> Result<usize> {
    let bytes_u64 = u64::from(w)
        .checked_mul(u64::from(h))
        .and_then(|px| px.checked_mul(4))
        .ok_or_else(|| AbError::BadArg(format!("{label} 尺寸溢出（{w}x{h}）")))?;
    if bytes_u64 > MAX_RGBA_BYTES as u64 {
        return Err(AbError::BadArg(format!(
            "{label} 尺寸过大（{w}x{h}，RGBA 体积超过 128 MiB 上限）"
        )));
    }
    usize::try_from(bytes_u64)
        .map_err(|_| AbError::BadArg(format!("{label} 尺寸超出平台内存上限（{w}x{h}）")))
}

/// 把任意 PNG 解码成紧致 RGBA8 像素缓冲。
fn decode_rgba(path: &Path) -> Result<(u32, u32, Vec<u8>)> {
    let file = std::fs::File::open(path)
        .map_err(|e| AbError::BadArg(format!("打不开 PNG {}: {e}", path.display())))?;
    let mut decoder = png::Decoder::new(std::io::BufReader::new(file));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder
        .read_info()
        .map_err(|e| AbError::BadArg(format!("解析 PNG {} 失败: {e}", path.display())))?;
    let (hdr_w, hdr_h) = (reader.info().width, reader.info().height);
    checked_rgba_len(hdr_w, hdr_h, &format!("PNG {}", path.display()))?;
    let buf_size = reader
        .output_buffer_size()
        .ok_or_else(|| AbError::BadArg(format!("PNG {} 尺寸过大", path.display())))?;
    if buf_size > MAX_RGBA_BYTES {
        return Err(AbError::BadArg(format!(
            "PNG {} 解码体积超过 128 MiB 上限",
            path.display()
        )));
    }
    let mut buf = vec![0u8; buf_size];
    let info = reader
        .next_frame(&mut buf)
        .map_err(|e| AbError::BadArg(format!("读取 PNG 帧 {} 失败: {e}", path.display())))?;
    let raw = &buf[..info.buffer_size()];
    let (w, h) = (info.width, info.height);
    let expected = checked_rgba_len(w, h, &format!("PNG {}", path.display()))?;
    let rgba = match info.color_type {
        png::ColorType::Rgba => raw.to_vec(),
        png::ColorType::Rgb => {
            let mut out = Vec::with_capacity(expected);
            for chunk in raw.chunks_exact(3) {
                out.extend_from_slice(&[chunk[0], chunk[1], chunk[2], 255]);
            }
            out
        }
        png::ColorType::GrayscaleAlpha => {
            let mut out = Vec::with_capacity(expected);
            for chunk in raw.chunks_exact(2) {
                out.extend_from_slice(&[chunk[0], chunk[0], chunk[0], chunk[1]]);
            }
            out
        }
        png::ColorType::Grayscale => {
            let mut out = Vec::with_capacity(expected);
            for &g in raw {
                out.extend_from_slice(&[g, g, g, 255]);
            }
            out
        }
        other => {
            return Err(AbError::BadArg(format!(
                "不支持的 PNG 颜色类型 {other:?}: {}",
                path.display()
            )))
        }
    };
    if rgba.len() != expected {
        return Err(AbError::BadArg(format!(
            "PNG {} 像素长度异常（期望 {expected}，实得 {}）",
            path.display(),
            rgba.len()
        )));
    }
    Ok((w, h, rgba))
}

/// 像素级比对两张 PNG（单通道容差 `channel_tol`，默认 8，抗亚像素抗锯齿抖动），
/// 可选输出暗灰底 + 朱红差异高亮图 `out_png`。
pub fn diff_png_files(
    path_a: &Path,
    path_b: &Path,
    channel_tol: u8,
    out_png: Option<&Path>,
) -> Result<VisualDiffReport> {
    let (wa, ha, rgba_a) = decode_rgba(path_a)?;
    let (wb, hb, rgba_b) = decode_rgba(path_b)?;
    let w = wa.max(wb);
    let h = ha.max(hb);
    let canvas_bytes = checked_rgba_len(w, h, "合并比对画布")?;
    let total_pixels = u64::from(w) * u64::from(h);
    let mut diff_pixels = 0u64;
    let mut overlay = out_png.map(|_| vec![0u8; canvas_bytes]);

    let px_at = |rgba: &[u8], pw: u32, ph: u32, x: u32, y: u32| -> Option<[u8; 4]> {
        if x < pw && y < ph {
            let i = ((y as usize) * (pw as usize) + (x as usize)) * 4;
            Some([rgba[i], rgba[i + 1], rgba[i + 2], rgba[i + 3]])
        } else {
            None
        }
    };

    for y in 0..h {
        for x in 0..w {
            let pa = px_at(&rgba_a, wa, ha, x, y);
            let pb = px_at(&rgba_b, wb, hb, x, y);
            let changed = match (pa, pb) {
                (Some(a), Some(b)) => {
                    a[0].abs_diff(b[0]) > channel_tol
                        || a[1].abs_diff(b[1]) > channel_tol
                        || a[2].abs_diff(b[2]) > channel_tol
                        || a[3].abs_diff(b[3]) > channel_tol
                }
                _ => true,
            };
            if changed {
                diff_pixels += 1;
            }
            if let Some(buf) = overlay.as_mut() {
                let i = ((y as usize) * (w as usize) + (x as usize)) * 4;
                if changed {
                    // Leica 朱砂红高亮差异像素
                    buf[i] = 229;
                    buf[i + 1] = 57;
                    buf[i + 2] = 53;
                    buf[i + 3] = 255;
                } else {
                    let base = pb.or(pa).unwrap_or([16, 16, 18, 255]);
                    let luma = ((base[0] as u32 * 30 + base[1] as u32 * 59 + base[2] as u32 * 11)
                        / 100) as u8;
                    let dim = luma / 2;
                    buf[i] = dim;
                    buf[i + 1] = dim;
                    buf[i + 2] = dim;
                    buf[i + 3] = 255;
                }
            }
        }
    }

    let mut diff_png_str = None;
    if let (Some(out), Some(buf)) = (out_png, overlay) {
        if let Some(parent) = out.parent() {
            if !parent.as_os_str().is_empty() {
                let _ = std::fs::create_dir_all(parent);
            }
        }
        let file = std::fs::File::create(out)
            .map_err(|e| AbError::Other(format!("写差异图 {} 失败: {e}", out.display())))?;
        let mut enc = png::Encoder::new(std::io::BufWriter::new(file), w, h);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        let mut writer = enc
            .write_header()
            .map_err(|e| AbError::Other(format!("写 PNG 头失败: {e}")))?;
        writer
            .write_image_data(&buf)
            .map_err(|e| AbError::Other(format!("写 PNG 像素失败: {e}")))?;
        diff_png_str = Some(out.display().to_string());
    }

    let diff_pct = if total_pixels == 0 {
        0.0
    } else {
        (diff_pixels as f64 / total_pixels as f64) * 100.0
    };

    Ok(VisualDiffReport {
        width_a: wa,
        height_a: ha,
        width_b: wb,
        height_b: hb,
        dimensions_match: wa == wb && ha == hb,
        total_pixels,
        diff_pixels,
        diff_pct,
        diff_png: diff_png_str,
    })
}

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_solid_png(path: &Path, w: u32, h: u32, rgba: [u8; 4], patch: Option<(u32, u32)>) {
        let mut buf = vec![0u8; (w * h * 4) as usize];
        for y in 0..h {
            for x in 0..w {
                let i = ((y * w + x) * 4) as usize;
                let px = if patch == Some((x, y)) {
                    [255, 0, 0, 255]
                } else {
                    rgba
                };
                buf[i..i + 4].copy_from_slice(&px);
            }
        }
        let file = std::fs::File::create(path).unwrap();
        let mut enc = png::Encoder::new(std::io::BufWriter::new(file), w, h);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        enc.write_header().unwrap().write_image_data(&buf).unwrap();
    }

    #[test]
    fn text_diff_ignores_ref_drift_and_detects_real_changes() {
        let a = "heading \"Shop\"\nbutton \"Buy\" [ref=1001]\nlink \"Home\" [ref=1002]\n";
        let b = "heading \"Shop\"\nbutton \"Buy\" [ref=2001]\nbutton \"Checkout\" [ref=2002]\n";
        let rep = diff_snapshot_text(a, b);
        assert_eq!(rep.unchanged, 2);
        assert_eq!(rep.added, vec!["button \"Checkout\" [ref=*]"]);
        assert_eq!(rep.removed, vec!["link \"Home\" [ref=*]"]);
        assert!(rep.diff_pct > 30.0 && rep.diff_pct < 35.0);
    }

    #[test]
    fn png_diff_measures_exact_pixels_and_writes_overlay() {
        let dir = std::env::temp_dir().join(format!("reticle-diff-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let a = dir.join("a.png");
        let b = dir.join("b.png");
        let out = dir.join("diff.png");
        write_solid_png(&a, 10, 10, [20, 20, 20, 255], None);
        write_solid_png(&b, 10, 10, [20, 20, 20, 255], Some((5, 5)));
        let rep = diff_png_files(&a, &b, 8, Some(&out)).unwrap();
        assert_eq!(rep.total_pixels, 100);
        assert_eq!(rep.diff_pixels, 1);
        assert!((rep.diff_pct - 1.0).abs() < 0.01);
        assert!(out.is_file());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn png_diff_rejects_cross_dimension_oom_bomb() {
        let dir = std::env::temp_dir().join(format!("reticle-diff-oom-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let a = dir.join("wide.png");
        let b = dir.join("tall.png");
        // 两张单图都极小（64 KB），但合并画布 16384x16384 = 1 GiB > 128 MiB 上限
        write_solid_png(&a, 16_384, 1, [0, 0, 0, 255], None);
        write_solid_png(&b, 1, 16_384, [0, 0, 0, 255], None);
        let err = diff_png_files(&a, &b, 8, None).unwrap_err();
        assert!(matches!(err, AbError::BadArg(_)), "{err}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
