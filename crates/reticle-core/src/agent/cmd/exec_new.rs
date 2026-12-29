//! Wave B 新命令执行：back / forward / reload / pdf / read / screenshot 扩展。

use super::*;
use crate::action::{self, Target};
use crate::error::{AbError, Result};
use crate::space::Session;
use base64::Engine as _;
use serde_json::{json, Value};
use std::path::Path;
use std::time::Duration;

/// back / forward：走浏览器历史（Page.getNavigationHistory + navigateToHistoryEntry）。
pub(crate) async fn exec_history(
    session: &mut Session,
    space: &str,
    forward: bool,
) -> Result<Reply> {
    let h = session
        .client
        .page_call("Page.getNavigationHistory", json!({}))
        .await?;
    let entries = h
        .get("entries")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let cur = h.get("currentIndex").and_then(Value::as_i64).unwrap_or(-1);
    let idx = cur + if forward { 1 } else { -1 };
    if idx < 0 || idx as usize >= entries.len() {
        let dir = if forward { "前进" } else { "后退" };
        return Err(AbError::BadArg(format!("没有可{dir}的页面历史")));
    }
    let entry_id = entries[idx as usize]
        .get("id")
        .cloned()
        .unwrap_or(Value::Null);
    session
        .client
        .page_call(
            "Page.navigateToHistoryEntry",
            json!({ "entryId": entry_id }),
        )
        .await?;
    tokio::time::sleep(Duration::from_millis(150)).await;
    let url = session.client.current_url().await.unwrap_or_default();
    session.touch()?;
    let action = if forward { "forward" } else { "back" };
    Ok(Reply {
        json: json!({"ok": true, "space": space, "action": action, "url": url}),
        human: format!("已{action} → {url}"),
        raw: None,
    })
}

/// reload：Page.reload（等一小会儿让新文档起来）。
pub(crate) async fn exec_reload(session: &mut Session, space: &str) -> Result<Reply> {
    session
        .client
        .page_call("Page.reload", json!({ "ignoreCache": false }))
        .await?;
    tokio::time::sleep(Duration::from_millis(150)).await;
    let url = session.client.current_url().await.unwrap_or_default();
    session.touch()?;
    Ok(Reply {
        json: json!({"ok": true, "space": space, "action": "reload", "url": url}),
        human: format!("已刷新 → {url}"),
        raw: None,
    })
}

/// pdf：Page.printToPDF 落盘。
pub(crate) async fn exec_pdf(
    session: &mut Session,
    space: &str,
    out: &str,
    landscape: bool,
    no_background: bool,
    scale: Option<f64>,
) -> Result<Reply> {
    let mut params = json!({
        "landscape": landscape,
        "printBackground": !no_background,
        "preferCSSPageSize": false,
    });
    if let Some(s) = scale {
        if !(0.1..=2.0).contains(&s) {
            return Err(AbError::BadArg(format!(
                "pdf --scale 必须在 0.1..2.0，收到 {s}"
            )));
        }
        params["scale"] = json!(s);
    }
    let data = session.client.page_call("Page.printToPDF", params).await?;
    let b64 = data.get("data").and_then(Value::as_str).unwrap_or("");
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(b64.as_bytes())
        .map_err(|e| AbError::Other(format!("PDF base64 解码失败: {e}")))?;
    let path = std::path::absolute(Path::new(out))?;
    if let Some(parent) = path.parent() {
        crate::paths::ensure_dir(parent)?;
    }
    std::fs::write(&path, &bytes)?;
    session.touch()?;
    let size = bytes.len();
    Ok(Reply {
        json: json!({"ok": true, "space": space, "path": path.display().to_string(), "bytes": size, "landscape": landscape}),
        human: format!("PDF: {}（{size} 字节）", path.display()),
        raw: None,
    })
}

/// `read` 默认最大字符数。
pub(crate) const READ_DEFAULT_MAX: u32 = 12_000;

/// read：干净 Markdown 正文（顶部带标题 + URL 元数据）。
pub(crate) async fn exec_read(
    session: &mut Session,
    space: &str,
    root: Option<String>,
    max_chars: Option<u32>,
) -> Result<Reply> {
    let max = max_chars.unwrap_or(READ_DEFAULT_MAX);
    if max < 200 {
        return Err(AbError::BadArg("read --max-chars 至少 200".to_string()));
    }
    let root_t = root.as_ref().map(|r| Target::parse(r)).transpose()?;
    // 顶部标题+URL 元数据也占 max_chars 预算：先从预算里扣掉头长度再抽正文。
    let title = session.client.current_title().await.unwrap_or_default();
    let url = session.client.current_url().await.unwrap_or_default();
    let head = if title.is_empty() {
        format!("# {url}\n\n")
    } else {
        format!("# {title}\n\n> {url}\n\n")
    };
    let head_chars = head.chars().count();
    let body_max = (max as usize).saturating_sub(head_chars).max(200) as u32;
    let out = action::read(&session.client, root_t.as_ref(), body_max).await?;
    session.touch()?;
    let markdown = format!("{head}{}", out.markdown);
    let total_chars = out.total_chars + head_chars;
    Ok(Reply {
        json: json!({
            "ok": true, "space": space, "title": out.title, "url": out.url,
            "markdown": markdown, "content": out.markdown,
            "truncated": out.truncated, "total_chars": total_chars,
            "container": out.container
        }),
        human: markdown,
        raw: None,
    })
}

/// screenshot 扩展：`--annotate`（Rust 端画光学标注）与 `--target`（元素裁剪）。
pub(crate) async fn exec_shot(
    session: &mut Session,
    space: &str,
    out: Option<String>,
    annotate: bool,
    target: Option<String>,
) -> Result<Reply> {
    let out_path: Option<std::path::PathBuf> = out.map(std::path::PathBuf::from);
    if !annotate && target.is_none() {
        let path = action::screenshot(&session.client, out_path.as_deref(), space).await?;
        session.touch()?;
        let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        return Ok(Reply {
            json: json!({"ok": true, "space": space, "path": path.display().to_string(), "bytes": size}),
            human: format!("截图: {}（{size} 字节）", path.display()),
            raw: None,
        });
    }
    if annotate && target.is_some() {
        return Err(AbError::BadArg(
            "--annotate 与 --target 不能同时使用（元素裁剪不做全屏标注）".to_string(),
        ));
    }
    let mut annotations: Option<Vec<action::Annotation>> = None;
    let png: Vec<u8>;
    if let Some(t) = &target {
        let parsed = Target::parse(t)?;
        action::ensure_query_api(&session.client).await?;
        let (x, y, w, h) = action::target_rect(
            &session.client,
            &parsed,
            session.state.snapshot_doc_id.as_deref(),
        )
        .await?;
        let pad = 4.0;
        let cx = (x - pad).max(0.0);
        let cy = (y - pad).max(0.0);
        png = action::capture_clip_png(
            &session.client,
            cx,
            cy,
            (w + pad * 2.0).max(2.0),
            (h + pad * 2.0).max(2.0),
        )
        .await?;
    } else if annotate {
        action::ensure_query_api(&session.client).await?;
        let input = action::collect_targets(&session.client).await?;
        let raw = action::capture_png(&session.client).await?;
        png = action::annotate_png(&raw, &input)?;
        annotations = Some(input.items);
    } else {
        png = action::capture_png(&session.client).await?;
    }
    let path = match out_path {
        Some(p) => std::path::absolute(p)?,
        None => {
            crate::paths::ensure_dir(&crate::paths::screenshots_dir())?;
            crate::paths::screenshots_dir().join(format!(
                "{}-{}.png",
                crate::paths::sanitize(space),
                crate::paths::now_ms()
            ))
        }
    };
    if let Some(parent) = path.parent() {
        crate::paths::ensure_dir(parent)?;
    }
    std::fs::write(&path, &png)?;
    session.touch()?;
    let size = png.len();
    let mut j =
        json!({"ok": true, "space": space, "path": path.display().to_string(), "bytes": size});
    if let Some(items) = annotations {
        j["count"] = json!(items.len());
        j["annotations"] = json!(items);
    }
    Ok(Reply {
        json: j,
        human: format!("截图: {}（{size} 字节）", path.display()),
        raw: None,
    })
}
