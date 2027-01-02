//! 0.10.0 Wave 2 命令执行：`emulate` 与 `links`（从 exec_op.rs 拆出，保持该文件 ≤600 行）。

use super::Policy;
use super::*;
use crate::action::{self, Target};
use crate::error::{AbError, Result};
use crate::space::Session;
use serde_json::json;

/// `reticle emulate`：设备 / 媒体偏好模拟。
pub(crate) async fn exec_emulate(
    session: &mut Session,
    space: &str,
    args: EmulateArgs,
) -> Result<Reply> {
    let mut value = action::emulate(&session.client, &args).await?;
    session.touch()?;
    if let Some(obj) = value.as_object_mut() {
        obj.insert("space".to_string(), json!(space));
    }
    let human = if args.reset {
        "已重置模拟（viewport / 媒体 / touch / UA 恢复默认）".to_string()
    } else {
        let mut parts: Vec<String> = Vec::new();
        if let Some(d) = value.get("device").and_then(|v| v.as_str()) {
            parts.push(format!("device={d}"));
        }
        if let Some(vp) = value.get("viewport") {
            parts.push(format!(
                "viewport={}x{}",
                vp["width"].as_u64().unwrap_or(0),
                vp["height"].as_u64().unwrap_or(0)
            ));
        }
        if let Some(d) = value.get("dpr").and_then(|v| v.as_f64()) {
            parts.push(format!("dpr={d}"));
        }
        if let Some(c) = value.get("color_scheme").and_then(|v| v.as_str()) {
            parts.push(format!("color-scheme={c}"));
        }
        if let Some(m) = value.get("reduced_motion").and_then(|v| v.as_str()) {
            parts.push(format!("reduced-motion={m}"));
        }
        let warns = value
            .get("warnings")
            .and_then(|v| v.as_array())
            .map(|a| a.len())
            .unwrap_or(0);
        let mut line = format!("已应用模拟: {}", parts.join(" · "));
        if warns > 0 {
            line.push_str(&format!("（{warns} 条降级警告）"));
        }
        line
    };
    Ok(Reply {
        json: value,
        human,
        raw: None,
    })
}

/// `reticle links`：抽取页面 `<a href>`（绝对 URL、去重；只读）。
pub(crate) async fn exec_links(
    session: &mut Session,
    space: &str,
    root: Option<&str>,
    same_origin: bool,
    limit: Option<u32>,
) -> Result<Reply> {
    let limit = limit.unwrap_or(200);
    if limit == 0 || limit > 5000 {
        return Err(AbError::BadArg(format!(
            "--limit 需在 1..=5000，收到: {limit}"
        )));
    }
    let target = match root {
        Some(r) if !r.trim().is_empty() => Some(Target::parse(r)?),
        _ => None,
    };
    let out = action::links(&session.client, target.as_ref(), same_origin, limit).await?;
    session.touch()?;
    let value = json!({
        "ok": true,
        "space": space,
        "url": out.url,
        "count": out.links.len(),
        "total": out.total,
        "same_origin": same_origin,
        "links": out.links,
    });
    // 精密仪器风纯文本表（等宽对齐；HREF · TEXT · 标记）
    let mut human = format!(
        "LINKS  {} 条（显示 {} / 去重后共 {}{}）\n",
        out.links.len(),
        out.links.len(),
        out.total,
        if same_origin { " · 仅同源" } else { "" }
    );
    let max_href = out
        .links
        .iter()
        .map(|l| l.href.chars().count())
        .max()
        .unwrap_or(4)
        .min(72);
    for l in &out.links {
        let href: String = l.href.chars().take(72).collect();
        let pad = " ".repeat(max_href.saturating_sub(href.chars().count()));
        human.push_str(&format!(
            "{href}{pad}  {}  {}{}\n",
            if l.text.is_empty() { "-" } else { &l.text },
            if l.external {
                "external"
            } else {
                "same-origin"
            },
            if l.rel.is_empty() {
                String::new()
            } else {
                format!(" rel={}", l.rel)
            }
        ));
    }
    Ok(Reply {
        json: value,
        human,
        raw: None,
    })
}

/// SSRF 预检（0.10.0 终局精修）：`--block-private-network` 开启且命令是 Open / Fetch 时，
/// 在 `Session::open` 拉起浏览器进程**之前**先校验一次，避免被拒的私网 URL 白起一个空闲 Space。
/// （相对 URL 的 Fetch 需页面基址，无法脱离会话解析 → 留给 exec 阶段的逐跳防护。）
pub async fn precheck_ssrf(policy: &Policy, op: &Op) -> Result<()> {
    use crate::net::ssrf;
    if !policy.block_private_network {
        return Ok(());
    }
    match op {
        Op::Open { url, .. } => {
            let target = crate::url::normalise(url);
            ssrf::check_url(&target).await?;
        }
        Op::Tab {
            action,
            target,
            url,
        } if action.trim().eq_ignore_ascii_case("new") => {
            if let Some(raw) = url.as_deref().or(target.as_deref()) {
                let norm = crate::url::normalise(raw);
                if norm != "about:blank" {
                    ssrf::check_url(&norm).await?;
                }
            }
        }
        Op::Fetch { url, .. } => {
            let t = url.trim();
            if t.starts_with("http://") || t.starts_with("https://") {
                ssrf::check_url(t).await?;
            }
        }
        Op::Script { ops } => {
            for o in ops {
                Box::pin(precheck_ssrf(policy, o)).await?;
            }
        }
        _ => {}
    }
    Ok(())
}
