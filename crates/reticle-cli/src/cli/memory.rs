//! `reticle memory`：本地零云端站点记忆（`<RETICLE_HOME>/sites/<domain>.md`；0.11.0 Wave 3）。
//!
//! 让 Agent 沉淀某个域名的稳定选择器、路由规律与避坑经验，复访直省探索 token；
//! 严格校验域名字符集，彻底杜绝路径穿越。

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::json;

use super::*;

pub(crate) fn memory_cmd(ctx: &Ctx, action: MemoryAction) -> Result<u8> {
    match action {
        MemoryAction::Show { domain } => memory_show(ctx, &domain),
        MemoryAction::Save {
            domain,
            content,
            file,
            append,
        } => memory_save(ctx, &domain, content.as_deref(), file.as_deref(), append),
        MemoryAction::List => memory_list(ctx),
        MemoryAction::Clear { domain, all } => memory_clear(ctx, domain.as_deref(), all),
    }
}

fn sites_dir() -> PathBuf {
    paths::root_dir().join("sites")
}

/// 把域名或 URL 规范化为安全文件名片段（`example.com`），拒绝路径穿越与非法字符。
pub(crate) fn normalize_domain(raw: &str) -> Result<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(AbError::BadArg("域名不能为空".to_string()));
    }
    // 若用户直接传了完整 URL（https://sub.example.com/a/b），自动抽主机名。
    let host_owned = if trimmed.contains("://") {
        let parsed = url::Url::parse(trimmed)
            .map_err(|e| AbError::BadArg(format!("非法 URL/域名 `{raw}`: {e}")))?;
        parsed
            .host_str()
            .ok_or_else(|| AbError::BadArg(format!("URL 缺少主机名: {raw}")))?
            .to_string()
    } else {
        trimmed.to_string()
    };
    let d = host_owned.trim().to_ascii_lowercase();
    let d = d.strip_prefix('.').unwrap_or(&d);
    let d = d.strip_suffix('.').unwrap_or(d);
    if d.is_empty()
        || d.len() > 253
        || d.contains("..")
        || d.contains('/')
        || d.contains('\\')
        || d.contains(':')
        || !d
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'.' || b == b'-')
        || d.split('.')
            .any(|label| label.is_empty() || label.starts_with('-') || label.ends_with('-'))
    {
        return Err(AbError::BadArg(format!(
            "非法域名 `{raw}`（只允许小写字母、数字、连字符与点分标签）"
        )));
    }
    // 拦截 Windows 保留设备名（con/prn/aux/nul/com1..9/lpt1..9，含 con.com 等首段命中），防设备路径陷阱。
    if let Some(first) = d.split('.').next() {
        if is_windows_reserved_name(first) {
            return Err(AbError::BadArg(format!(
                "非法域名 `{raw}`（包含 Windows 保留设备名 `{first}`）"
            )));
        }
    }
    Ok(d.to_string())
}

fn is_windows_reserved_name(label: &str) -> bool {
    matches!(
        label,
        "con"
            | "prn"
            | "aux"
            | "nul"
            | "com1"
            | "com2"
            | "com3"
            | "com4"
            | "com5"
            | "com6"
            | "com7"
            | "com8"
            | "com9"
            | "lpt1"
            | "lpt2"
            | "lpt3"
            | "lpt4"
            | "lpt5"
            | "lpt6"
            | "lpt7"
            | "lpt8"
            | "lpt9"
    )
}

struct SiteFileLock(PathBuf);

impl Drop for SiteFileLock {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn acquire_site_lock(norm: &str) -> Result<SiteFileLock> {
    let dir = sites_dir();
    paths::ensure_dir(&dir).map_err(|e| AbError::Other(format!("创建 sites 目录失败: {e}")))?;
    let lock_path = dir.join(format!(".{norm}.lock"));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    loop {
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&lock_path)
        {
            Ok(mut f) => {
                let _ = writeln!(f, "{}", std::process::id());
                return Ok(SiteFileLock(lock_path));
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                // 超过 30s 的孤儿锁允许回收
                if let Ok(meta) = std::fs::metadata(&lock_path) {
                    if meta
                        .modified()
                        .ok()
                        .and_then(|t| t.elapsed().ok())
                        .is_some_and(|age| age > std::time::Duration::from_secs(30))
                    {
                        let _ = std::fs::remove_file(&lock_path);
                        continue;
                    }
                }
                if std::time::Instant::now() >= deadline {
                    return Err(AbError::Other(format!(
                        "站点记忆 `{norm}` 正被并发写入，请稍后重试"
                    )));
                }
                std::thread::sleep(std::time::Duration::from_millis(25));
            }
            Err(e) => {
                return Err(AbError::Other(format!(
                    "创建站点记忆锁文件失败 {}: {e}",
                    lock_path.display()
                )))
            }
        }
    }
}

fn site_path(domain: &str) -> Result<(String, PathBuf)> {
    let norm = normalize_domain(domain)?;
    let path = sites_dir().join(format!("{norm}.md"));
    Ok((norm, path))
}

fn memory_show(ctx: &Ctx, domain: &str) -> Result<u8> {
    let (norm, path) = site_path(domain)?;
    if !path.is_file() {
        if ctx.json {
            ctx.emit_json(&json!({
                "ok": true,
                "domain": norm,
                "found": false,
                "path": path.display().to_string(),
                "content": null,
            }));
        } else {
            println!(
                "站点 `{norm}` 暂无本地记忆（可用 `reticle memory save {norm} \"...\"` 写入）"
            );
        }
        return Ok(0);
    }
    let content = std::fs::read_to_string(&path)
        .map_err(|e| AbError::Other(format!("读取站点记忆失败 {}: {e}", path.display())))?;
    if ctx.json {
        ctx.emit_json(&json!({
            "ok": true,
            "domain": norm,
            "found": true,
            "path": path.display().to_string(),
            "bytes": content.len(),
            "content": content,
        }));
    } else {
        print!("{content}");
        if !content.ends_with('\n') {
            println!();
        }
    }
    Ok(0)
}

fn memory_save(
    ctx: &Ctx,
    domain: &str,
    content: Option<&str>,
    file: Option<&Path>,
    append: bool,
) -> Result<u8> {
    let (norm, path) = site_path(domain)?;
    let body = match (content, file) {
        (Some(_), Some(_)) => {
            return Err(AbError::BadArg(
                "memory save 的位置文本与 --file 不能同时传".to_string(),
            ))
        }
        (None, Some(f)) if f == Path::new("-") => std::io::read_to_string(std::io::stdin())
            .map_err(|e| AbError::BadArg(format!("从 stdin 读记忆失败: {e}")))?,
        (None, Some(f)) => Ctx::read_utf8_arg(f)?,
        (Some(raw), None) => ctx.read_arg(raw)?,
        (None, None) => {
            return Err(AbError::BadArg(
                "memory save 需要提供 <CONTENT> 或 --file <PATH|->".to_string(),
            ))
        }
    };
    if body.trim().is_empty() {
        return Err(AbError::BadArg("记忆内容不能为空".to_string()));
    }

    let _lock = acquire_site_lock(&norm)?;
    let final_text = if append && path.exists() {
        let mut prev = std::fs::read_to_string(&path).map_err(|e| {
            AbError::Other(format!(
                "读取现有站点记忆失败（已中止追加以防覆盖原数据） {}: {e}",
                path.display()
            ))
        })?;
        if !prev.is_empty() && !prev.ends_with('\n') {
            prev.push('\n');
        }
        prev.push_str(&body);
        if !prev.ends_with('\n') {
            prev.push('\n');
        }
        prev
    } else {
        let mut t = body;
        if !t.ends_with('\n') {
            t.push('\n');
        }
        t
    };

    static TMP_SEQ: AtomicU64 = AtomicU64::new(0);
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = path.with_extension(format!("md.tmp.{}.{seq}", std::process::id()));
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp)
        .map_err(|e| AbError::Other(format!("创建站点记忆临时文件失败: {e}")))?;
    if let Err(e) = f.write_all(final_text.as_bytes()) {
        drop(f);
        let _ = std::fs::remove_file(&tmp);
        return Err(AbError::Other(format!("写站点记忆临时文件失败: {e}")));
    }
    drop(f);
    std::fs::rename(&tmp, &path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        AbError::Other(format!("落盘站点记忆失败 {}: {e}", path.display()))
    })?;

    if ctx.json {
        ctx.emit_json(&json!({
            "ok": true,
            "domain": norm,
            "path": path.display().to_string(),
            "bytes": final_text.len(),
            "appended": append,
        }));
    } else {
        println!(
            "已{}站点记忆 `{norm}` → {}（{} B）",
            if append { "追加" } else { "保存" },
            path.display(),
            final_text.len()
        );
    }
    Ok(0)
}

fn memory_list(ctx: &Ctx) -> Result<u8> {
    let dir = sites_dir();
    let mut items = Vec::new();
    if let Ok(entries) = std::fs::read_dir(&dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("md") {
                continue;
            }
            let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
                continue;
            };
            let bytes = entry.metadata().map(|m| m.len()).unwrap_or(0);
            items.push(json!({
                "domain": stem,
                "bytes": bytes,
                "path": path.display().to_string(),
            }));
        }
    }
    items.sort_by(|a, b| a["domain"].as_str().cmp(&b["domain"].as_str()));
    if ctx.json {
        ctx.emit_json(&json!({
            "ok": true,
            "dir": dir.display().to_string(),
            "count": items.len(),
            "sites": items,
        }));
    } else if items.is_empty() {
        println!("暂无本地站点记忆（目录: {}）", dir.display());
    } else {
        println!("SITE MEMORY（{} 条 · {}）", items.len(), dir.display());
        for item in &items {
            println!(
                "  {:<32} {:>6} B",
                item["domain"].as_str().unwrap_or(""),
                item["bytes"].as_u64().unwrap_or(0)
            );
        }
    }
    Ok(0)
}

fn memory_clear(ctx: &Ctx, domain: Option<&str>, all: bool) -> Result<u8> {
    if all && domain.is_some() {
        return Err(AbError::BadArg(
            "memory clear 不能同时传 <DOMAIN> 与 --all".to_string(),
        ));
    }
    if all {
        let dir = sites_dir();
        let mut removed = 0usize;
        if let Ok(entries) = std::fs::read_dir(&dir) {
            for entry in entries.flatten() {
                let p = entry.path();
                if p.extension().and_then(|e| e.to_str()) == Some("md")
                    && std::fs::remove_file(&p).is_ok()
                {
                    removed += 1;
                }
            }
        }
        if ctx.json {
            ctx.emit_json(&json!({"ok": true, "all": true, "removed": removed}));
        } else {
            println!("已清空全部本地站点记忆（{removed} 条）");
        }
        return Ok(0);
    }
    let Some(raw) = domain else {
        return Err(AbError::BadArg(
            "memory clear 需要 <DOMAIN> 或 --all".to_string(),
        ));
    };
    let (norm, path) = site_path(raw)?;
    let removed = if path.is_file() {
        std::fs::remove_file(&path)
            .map_err(|e| AbError::Other(format!("删除站点记忆失败: {e}")))?;
        true
    } else {
        false
    };
    if ctx.json {
        ctx.emit_json(&json!({"ok": true, "domain": norm, "removed": removed}));
    } else if removed {
        println!("已删除站点记忆 `{norm}`");
    } else {
        println!("站点 `{norm}` 没有已存记忆");
    }
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::normalize_domain;

    #[test]
    fn domain_normalization_and_traversal_rejection() {
        assert_eq!(normalize_domain("Example.COM").unwrap(), "example.com");
        assert_eq!(
            normalize_domain("https://docs.github.com/en/actions").unwrap(),
            "docs.github.com"
        );
        assert!(normalize_domain("../etc/passwd").is_err());
        assert!(normalize_domain("a/b").is_err());
        assert!(normalize_domain("a\\b").is_err());
        assert!(normalize_domain("..").is_err());
        assert!(normalize_domain("").is_err());
        assert!(normalize_domain("con").is_err());
        assert!(normalize_domain("nul.example.com").is_err());
        assert!(normalize_domain("com1").is_err());
        assert!(normalize_domain("lpt9.local").is_err());
    }
}
