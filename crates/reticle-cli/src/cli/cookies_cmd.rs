use super::*;
use reticle_core::cookie::{self, BrowserKind, Cookie, CookieFile};
use reticle_core::error::{AbError, Result};
use reticle_core::paths;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashSet};
use std::path::Path;

pub(crate) async fn cookies_probe(
    ctx: &Ctx,
    from: Option<&str>,
    profile: Option<&str>,
) -> Result<u8> {
    let kind = match from {
        Some(raw) => Some(BrowserKind::parse(raw)?),
        None => None,
    };
    let profiles = cookie::discover(kind, profile)?;
    let mut entries = Vec::new();
    for p in &profiles {
        match cookie::read_profile(p) {
            Ok((report, _)) => entries.push(serde_json::to_value(&report)?),
            Err(e) => entries.push(json!({
                "browser": p.browser.as_str(),
                "profile": p.profile_name,
                "error": e.to_string(),
            })),
        }
    }
    if ctx.json {
        ctx.emit_json(&json!({"ok": true, "profiles": entries}));
        return Ok(0);
    }
    for entry in &entries {
        if let Some(err) = entry.get("error").and_then(Value::as_str) {
            println!(
                "{} / {}: 读取失败: {err}",
                entry["browser"].as_str().unwrap_or("?"),
                entry["profile"].as_str().unwrap_or("?")
            );
            continue;
        }
        println!(
            "{} / {}",
            entry["browser"].as_str().unwrap_or("?"),
            entry["profile"].as_str().unwrap_or("?")
        );
        println!(
            "  库: {}（{} 字节）",
            entry["cookies_db"].as_str().unwrap_or("?"),
            entry["db_bytes"].as_u64().unwrap_or(0)
        );
        let schemes = entry["scheme_counts"]
            .as_object()
            .map(|m| {
                m.iter()
                    .map(|(k, v)| format!("{k}={v}"))
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .unwrap_or_default();
        println!(
            "  行数: {}  方案: {}",
            entry["total"].as_u64().unwrap_or(0),
            if schemes.is_empty() { "-" } else { &schemes }
        );
        println!(
            "  key: {}（app_bound_key_present={}）{}",
            entry["key_source"].as_str().unwrap_or("?"),
            entry["app_bound_key_present"].as_bool().unwrap_or(false),
            entry["key_error"]
                .as_str()
                .map(|e| format!(" · 错误: {e}"))
                .unwrap_or_default()
        );
        println!(
            "  解密成功: {}  失败: {}  过期: {}  encrypted_cookies: {}",
            entry["decrypted"].as_u64().unwrap_or(0),
            entry["failed"].as_u64().unwrap_or(0),
            entry["expired"].as_u64().unwrap_or(0),
            entry["vault_rows"]
                .as_u64()
                .map(|v| v.to_string())
                .unwrap_or_else(|| "-".to_string())
        );
        if let Some(failures) = entry["failures"].as_array() {
            for f in failures {
                println!("  失败样本: {}", f.as_str().unwrap_or("?"));
            }
        }
    }
    Ok(0)
}

pub(crate) async fn cookies_import(
    ctx: &Ctx,
    from: &str,
    profile: Option<&str>,
    domains: &[String],
    limit: usize,
    dry_run: bool,
    verbose: bool,
) -> Result<u8> {
    let (source_desc, mut cookies) = if let Some(path) = from.strip_prefix("file:") {
        (
            format!("file:{path}"),
            cookie::read_cookie_file(Path::new(path))?,
        )
    } else {
        let kind = BrowserKind::parse(from)?;
        let profiles = cookie::discover(Some(kind), profile)?;
        let p = &profiles[0];
        let (report, cookies) = cookie::read_profile(p)?;
        let desc = format!(
            "{}:{}（解密 {}/{}，失败 {}，过期 {}）",
            p.browser.as_str(),
            p.profile_name,
            report.decrypted,
            report.total,
            report.failed,
            report.expired
        );
        (desc, cookies)
    };

    let now = now_unix();
    let candidates_before_filter = cookies.len();
    cookies.retain(|c| !c.is_expired(now));
    if !domains.is_empty() {
        cookies.retain(|c| domains.iter().any(|d| c.matches_domain(d)));
    }
    cookies.sort_by(|a, b| {
        (a.domain.as_str(), a.name.as_str(), a.path.as_str()).cmp(&(
            b.domain.as_str(),
            b.name.as_str(),
            b.path.as_str(),
        ))
    });
    cookies.dedup_by(|a, b| a.domain == b.domain && a.name == b.name && a.path == b.path);
    if limit > 0 && cookies.len() > limit {
        cookies.truncate(limit);
    }

    let mut by_domain: BTreeMap<String, usize> = BTreeMap::new();
    for c in &cookies {
        *by_domain.entry(c.domain.clone()).or_default() += 1;
    }

    if dry_run {
        let domains_json: Value = serde_json::to_value(&by_domain)?;
        ctx.emit(
            json!({
                "ok": true,
                "dry_run": true,
                "space": ctx.space,
                "source": source_desc,
                "source_cookies": candidates_before_filter,
                "to_import": cookies.len(),
                "domains": domains_json,
            }),
            format!(
                "[dry-run] 源: {source_desc}\n待导入 {} 条，覆盖 {} 个域",
                cookies.len(),
                by_domain.len()
            ),
        );
        return Ok(0);
    }

    let mut session = ctx.session().await?;
    let before = session.client.get_all_cookies().await?.len();
    let params: Vec<Value> = cookies.iter().map(Cookie::to_cdp).collect();
    let mut injected = 0usize;
    let mut failures: Vec<String> = Vec::new();
    for chunk in params.chunks(100) {
        match session.client.set_cookies(chunk).await {
            Ok(()) => injected += chunk.len(),
            Err(batch_err) => {
                // 批量里只要有一条非法（比如 SameSite=None 却不 Secure），整批会被拒。
                // 退化成逐条写，能写多少写多少，并留下失败原因。
                for one in chunk {
                    if let Err(e) = session.client.set_cookies(std::slice::from_ref(one)).await {
                        if failures.len() < 5 {
                            failures.push(format!(
                                "{} {}: {e}",
                                one["domain"].as_str().unwrap_or("?"),
                                one["name"].as_str().unwrap_or("?")
                            ));
                        }
                    } else {
                        injected += 1;
                    }
                }
                if injected == 0 && failures.is_empty() {
                    failures.push(format!("整批写入失败: {batch_err}"));
                }
            }
        }
    }

    let after_cookies = session.client.get_all_cookies().await?;
    let written: HashSet<(String, String, String)> = after_cookies
        .iter()
        .filter_map(Cookie::from_cdp)
        .map(|c| cookie_key(&c))
        .collect();
    let verified = cookies
        .iter()
        .filter(|c| written.contains(&cookie_key(c)))
        .count();
    session.touch()?;

    let domains_json: Value = serde_json::to_value(&by_domain)?;
    let failed = cookies.len().saturating_sub(injected);
    ctx.emit(
        json!({
            "ok": failed == 0,
            "space": ctx.space,
            "source": source_desc,
            "source_cookies": candidates_before_filter,
            "candidates": cookies.len(),
            "injected": injected,
            "failed": failed,
            "verified": verified,
            "cookies_before": before,
            "cookies_after": after_cookies.len(),
            "domains": domains_json,
            "failures": failures,
        }),
        format!(
            "导入 Space `{}` ← {source_desc}\n候选 {} 条，写入 {} 条，失败 {} 条，回读校验 {} 条\n浏览器内 cookie: {} → {}，覆盖 {} 个域",
            ctx.space,
            cookies.len(),
            injected,
            failed,
            verified,
            before,
            after_cookies.len(),
            by_domain.len()
        ),
    );

    if verbose {
        for c in &cookies {
            println!("  {:<32} {:<28} {}", c.domain, c.name, c.path);
        }
    }
    Ok(if failed == 0 { 0 } else { 1 })
}

pub(crate) async fn cookies_export(ctx: &Ctx, out: &Path, domains: &[String]) -> Result<u8> {
    let mut session = ctx.session().await?;
    let raw = session.client.get_all_cookies().await?;
    session.touch()?;
    let now = now_unix();
    let total = raw.len();
    let mut cookies: Vec<Cookie> = raw
        .iter()
        .filter_map(Cookie::from_cdp)
        .filter(|c| !c.is_expired(now))
        .filter(|c| domains.is_empty() || domains.iter().any(|d| c.matches_domain(d)))
        .collect();
    cookies.sort_by(|a, b| {
        (a.domain.as_str(), a.name.as_str(), a.path.as_str()).cmp(&(
            b.domain.as_str(),
            b.name.as_str(),
            b.path.as_str(),
        ))
    });

    let file = CookieFile::new(Some(ctx.space.clone()), cookies);
    if let Some(parent) = out.parent() {
        if !parent.as_os_str().is_empty() {
            paths::ensure_dir(parent)?;
        }
    }
    let text = serde_json::to_string_pretty(&file)?;
    std::fs::write(out, text)
        .map_err(|e| AbError::other(format!("写 {} 失败: {e}", out.display())))?;

    let count = file.cookies.len();
    ctx.emit(
        json!({
            "ok": true,
            "space": ctx.space,
            "path": out.display().to_string(),
            "count": count,
            "browser_cookies": total,
        }),
        format!(
            "已导出 {count} 条 cookie（浏览器内共 {total} 条）→ {}\n注意：文件里是明文凭据，别提交进 git。",
            out.display()
        ),
    );
    Ok(0)
}

pub(crate) async fn cookies_list(ctx: &Ctx, domains: &[String], show_values: bool) -> Result<u8> {
    let mut session = ctx.session().await?;
    let raw = session.client.get_all_cookies().await?;
    session.touch()?;
    let now = now_unix();
    let mut cookies: Vec<Cookie> = raw
        .iter()
        .filter_map(Cookie::from_cdp)
        .filter(|c| domains.is_empty() || domains.iter().any(|d| c.matches_domain(d)))
        .collect();
    cookies.sort_by(|a, b| {
        (a.domain.as_str(), a.name.as_str()).cmp(&(b.domain.as_str(), b.name.as_str()))
    });

    if ctx.json {
        let rows: Vec<Value> = cookies
            .iter()
            .map(|c| {
                let mut v = c.to_cdp();
                if !show_values {
                    v["value"] = json!("***");
                }
                v["expired"] = json!(c.is_expired(now));
                v
            })
            .collect();
        ctx.emit_json(
            &json!({"ok": true, "space": ctx.space, "count": rows.len(), "cookies": rows}),
        );
        return Ok(0);
    }

    println!(
        "Space `{}` 共 {} 条 cookie（域名过滤后）",
        ctx.space,
        cookies.len()
    );
    for c in &cookies {
        let flags = format!(
            "{}{}{}",
            if c.secure { "S" } else { "-" },
            if c.http_only { "H" } else { "-" },
            c.same_site
                .as_deref()
                .map(|s| match s {
                    "lax" => "L",
                    "strict" => "R",
                    "none" => "N",
                    _ => "?",
                })
                .unwrap_or("-")
        );
        let expires = c
            .expires
            .map(|ts| {
                if ts <= now {
                    "expired".to_string()
                } else {
                    ts.to_string()
                }
            })
            .unwrap_or_else(|| "session".to_string());
        let value = if show_values { c.value.as_str() } else { "***" };
        println!(
            "  {:<32} {:<30} {:<8} {:<6} {} {}",
            c.domain, c.name, c.path, flags, expires, value
        );
    }
    Ok(0)
}

pub(crate) fn cookie_key(c: &Cookie) -> (String, String, String) {
    (
        c.domain.trim_start_matches('.').to_ascii_lowercase(),
        c.name.clone(),
        c.path.clone(),
    )
}

pub(crate) fn now_unix() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}
