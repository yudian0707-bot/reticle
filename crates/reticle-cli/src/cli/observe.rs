//! `cli` 的 observe 命令组（0.7.0 拆分）。

use super::*;

pub(crate) fn network_cmd(
    ctx: &Ctx,
    failed_only: bool,
    count_only: bool,
    clear: bool,
    limit: usize,
    id: Option<u64>,
) -> Result<u8> {
    if clear {
        reticle_core::events::clear(&ctx.space)?;
    }
    let mut items =
        reticle_core::events::read(&ctx.space, Some("network"), reticle_core::events::CAP)?;
    if let Some(id) = id {
        items.retain(|e| e.get("seq").and_then(Value::as_u64) == Some(id));
    }
    if failed_only {
        items.retain(network_is_failed);
    }
    let total = items.len();
    if count_only {
        ctx.emit(
            json!({"ok": true, "space": ctx.space, "count": total, "cleared": clear}),
            format!("{total}"),
        );
        return Ok(0);
    }
    if items.len() > limit {
        items.drain(0..items.len() - limit);
    }
    let human = if items.is_empty() {
        format!(
            "（{} 还没有 network 事件；先跑一条带 --observe 的命令）",
            ctx.space
        )
    } else {
        let st = Style::detect();
        let mut out = format!(
            "{}  {}
{}",
            st.bold(&st.accent("NETWORK")),
            st.muted(&format!("{} · {} 条", ctx.space, items.len())),
            st.hr(78)
        );
        for e in &items {
            let seq = e.get("seq").and_then(Value::as_u64).unwrap_or(0);
            let code = e.get("status").and_then(Value::as_u64);
            let status = match code {
                Some(c) if c >= 500 => st.danger(&format!("{c}")),
                Some(c) if c >= 400 => st.danger(&format!("{c}")),
                Some(c) if c >= 300 => st.accent(&format!("{c}")),
                Some(c) => st.ok(&format!("{c}")),
                None => st.muted("---"),
            };
            let method = e.get("method").and_then(Value::as_str).unwrap_or("?");
            let url = e.get("url").and_then(Value::as_str).unwrap_or("");
            let ms = e
                .get("ms")
                .and_then(Value::as_u64)
                .map(|m| format!("{m}ms"))
                .unwrap_or_default();
            let err = e.get("error").and_then(Value::as_str).unwrap_or("");
            out.push_str(&format!(
                "
{} {} {} {} {}",
                st.muted(&format!("#{seq}")),
                st.pad_left(&status, 3),
                st.pad(method, 6),
                st.trunc(url, 46),
                st.muted(&ms)
            ));
            if !err.is_empty() {
                out.push_str(&format!(" {}", st.danger(err)));
            }
        }
        out
    };
    ctx.emit(
        json!({"ok": true, "space": ctx.space, "count": total, "events": items}),
        human,
    );
    Ok(0)
}

pub(crate) fn console_cmd(
    ctx: &Ctx,
    count_only: bool,
    clear: bool,
    limit: usize,
    level: Option<&str>,
) -> Result<u8> {
    if clear {
        reticle_core::events::clear(&ctx.space)?;
    }
    let mut items =
        reticle_core::events::read(&ctx.space, Some("console"), reticle_core::events::CAP)?;
    if let Some(level) = level {
        items.retain(|e| e.get("level").and_then(Value::as_str) == Some(level));
    }
    let total = items.len();
    if count_only {
        ctx.emit(
            json!({"ok": true, "space": ctx.space, "count": total, "cleared": clear}),
            format!("{total}"),
        );
        return Ok(0);
    }
    if items.len() > limit {
        items.drain(0..items.len() - limit);
    }
    let human = if items.is_empty() {
        format!("（{} 还没有 console 事件）", ctx.space)
    } else {
        items
            .iter()
            .map(|e| {
                let level = e.get("level").and_then(Value::as_str).unwrap_or("log");
                let seq = e.get("seq").and_then(Value::as_u64).unwrap_or(0);
                let text = e.get("text").and_then(Value::as_str).unwrap_or("");
                format!("#{seq}  [{level}] {text}")
            })
            .collect::<Vec<_>>()
            .join("\n")
    };
    ctx.emit(
        json!({"ok": true, "space": ctx.space, "count": total, "events": items}),
        human,
    );
    Ok(0)
}

pub(crate) fn errors_cmd(ctx: &Ctx, count_only: bool, clear: bool, limit: usize) -> Result<u8> {
    if clear {
        reticle_core::events::clear(&ctx.space)?;
    }
    let mut items =
        reticle_core::events::read(&ctx.space, Some("error"), reticle_core::events::CAP)?;
    let total = items.len();
    if count_only {
        ctx.emit(
            json!({"ok": true, "space": ctx.space, "count": total, "cleared": clear}),
            format!("{total}"),
        );
        return Ok(0);
    }
    if items.len() > limit {
        items.drain(0..items.len() - limit);
    }
    let human = if items.is_empty() {
        format!("（{} 还没有页面异常）", ctx.space)
    } else {
        items
            .iter()
            .map(|e| {
                let seq = e.get("seq").and_then(Value::as_u64).unwrap_or(0);
                let text = e.get("text").and_then(Value::as_str).unwrap_or("");
                let line = e.get("line").and_then(Value::as_i64).unwrap_or(0);
                format!("#{seq}  {text}  (line {line})")
            })
            .collect::<Vec<_>>()
            .join("\n")
    };
    ctx.emit(
        json!({"ok": true, "space": ctx.space, "count": total, "events": items}),
        human,
    );
    Ok(0)
}

pub(crate) fn har_cmd(ctx: &Ctx, out: &std::path::Path, limit: usize) -> Result<u8> {
    let mut items =
        reticle_core::events::read(&ctx.space, Some("network"), reticle_core::events::CAP)?;
    if limit > 0 && items.len() > limit {
        items.drain(0..items.len() - limit);
    }
    let har = reticle_core::events::to_har(&items);
    if let Some(dir) = out.parent() {
        if !dir.as_os_str().is_empty() {
            std::fs::create_dir_all(dir)?;
        }
    }
    std::fs::write(out, serde_json::to_string_pretty(&har)?)?;
    let entries = har
        .pointer("/log/entries")
        .and_then(Value::as_array)
        .map_or(0, Vec::len);
    ctx.emit(
        json!({"ok": true, "space": ctx.space, "path": out.display().to_string(), "entries": entries}),
        format!("HAR 已写入 {}（{entries} 条）", out.display()),
    );
    Ok(0)
}
