//! `reticle flow run --report` 的单文件 HTML 回放报告（零外部依赖）。
//!
//! 风格与 `docs/DESIGN.md` 同源：墨底、发丝线、琥珀标号；失败步内嵌 base64 截图。

use super::flow::StepRecord;
use serde_json::Value;
use std::path::Path;

fn esc(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// Unix 毫秒 → `YYYY-MM-DD HH:MM:SS（UTC+8）`（不引 chrono）。
pub(crate) fn stamp(ms: u64) -> String {
    let secs = ms / 1000 + 8 * 3600;
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let (h, mi, s) = (rem / 3600, (rem % 3600) / 60, rem % 60);
    let (y, mo, d) = civil_from_days(days);
    format!("{y:04}-{mo:02}-{d:02} {h:02}:{mi:02}:{s:02}（UTC+8）")
}

fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

fn human_ms(ms: u128) -> String {
    if ms < 1000 {
        format!("{ms} ms")
    } else {
        format!("{:.2} s", ms as f64 / 1000.0)
    }
}

/// 渲染完整报告（单文件、自包含）。
pub(crate) fn render(
    file: &Path,
    total: usize,
    from_step: usize,
    records: &[StepRecord],
    elapsed_ms: u128,
    passed: bool,
    observe: Option<&Value>,
) -> String {
    let ok_count = records.iter().filter(|r| r.status == "PASS").count();
    let status = if passed { "PASSED" } else { "FAILED" };
    let badge = if passed { "pass" } else { "fail" };
    let stamp = stamp(reticle_core::paths::now_ms());
    let mut rows = String::new();
    for r in records {
        let target = r.target.clone().unwrap_or_else(|| "-".to_string());
        let extra = if r.attempts.len() > 1 {
            format!(
                "<span class=\"alt\">+{} fallback</span>",
                r.attempts.len() - 1
            )
        } else {
            String::new()
        };
        let pill = if r.status == "PASS" {
            "<span class=\"pill ok\">PASS</span>"
        } else {
            "<span class=\"pill err\">FAIL</span>"
        };
        rows.push_str(&format!(
            "<tr class=\"{cls}\"><td class=\"no\">{no:02}</td><td class=\"op\">{op}</td>\
<td class=\"tg\"><code>{tg}</code>{extra}</td><td class=\"ms\">{ms}</td><td class=\"st\">{pill}</td></tr>",
            cls = if r.status == "PASS" { "" } else { "bad" },
            no = r.index,
            op = esc(&r.op),
            tg = esc(&target),
            extra = extra,
            ms = human_ms(r.ms),
            pill = pill
        ));
        if let Some(err) = &r.error {
            let has_tries = !r.attempts.is_empty();
            let tries = r
                .attempts
                .iter()
                .map(|t| format!("<li><code>{}</code></li>", esc(t)))
                .collect::<String>();
            let tries_html = if has_tries {
                format!(
                    "<div class=\"tries\"><span class=\"lbl\">尝试过的 targets</span><ol>{tries}</ol></div>"
                )
            } else {
                String::new()
            };
            let shot = r.shot.as_ref().map(|src| {
                format!(
                    "<a class=\"shot\" href=\"{src}\" target=\"_blank\" rel=\"noreferrer\">\
<img src=\"{src}\" alt=\"失败步截图\"></a>"
                )
            });
            rows.push_str(&format!(
                "<tr class=\"detail\"><td></td><td colspan=\"4\">\
<div class=\"err\">{err}</div>\
                {tries_html}{shot}</td></tr>",
                err = esc(err),
                tries_html = tries_html,
                shot = shot.unwrap_or_default()
            ));
        }
    }

    let obs_html = match observe {
        None => String::new(),
        Some(o) => {
            let failed = o
                .pointer("/net/failed")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let console: Vec<Value> = o
                .get("console")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .filter(|e| e.get("level").and_then(Value::as_str) == Some("error"))
                .collect();
            let page_errors = o
                .get("page_errors")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let total = failed.len() + console.len() + page_errors.len();
            let mut lines = String::new();
            for f in failed.iter().take(4) {
                lines.push_str(&format!(
                    "<li><span class=\"tag\">NET</span> <code>{}</code> {}</li>",
                    esc(f.get("url").and_then(Value::as_str).unwrap_or("")),
                    esc(&f
                        .get("status")
                        .and_then(Value::as_u64)
                        .map(|v| v.to_string())
                        .unwrap_or_default())
                ));
            }
            for c in console.iter().take(4) {
                lines.push_str(&format!(
                    "<li><span class=\"tag\">CON</span> {}</li>",
                    esc(c.get("text").and_then(Value::as_str).unwrap_or(""))
                ));
            }
            for e in page_errors.iter().take(4) {
                lines.push_str(&format!(
                    "<li><span class=\"tag\">ERR</span> {}</li>",
                    esc(e.as_str().unwrap_or(&e.to_string()))
                ));
            }
            format!(
                "<h2 class=\"sec\">OBSERVE</h2><div class=\"obs\">\
<span class=\"pill {cls}\">{total} 个观测异常</span>\
<span class=\"obs-n\">NET {net} · CON {con} · ERR {err}</span>\
<ul>{lines}</ul></div>",
                cls = if total > 0 { "err" } else { "ok" },
                total = total,
                net = failed.len(),
                con = console.len(),
                err = page_errors.len(),
                lines = lines
            )
        }
    };

    format!(
        r#"<!doctype html><html lang="zh-CN"><head><meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<title>reticle flow report · {name}</title>
<style>
:root{{--bg:#0C0E10;--surface:#111418;--slot:#171B21;--line:#22272E;--text:#ECEAE4;--muted:#9AA1A8;--faint:#7C838A;--accent:#D7A052;--ok:#3E8E6A;--danger:#E0694F}}
*{{box-sizing:border-box}}
body{{margin:0;background:var(--bg);color:var(--text);font:14px/1.55 "Segoe UI",system-ui,sans-serif}}
.bar{{display:flex;align-items:center;gap:12px;height:44px;padding:0 20px;border-bottom:1px solid var(--line);background:var(--surface)}}
.brand{{font:600 13px/1 ui-monospace,Consolas,monospace;letter-spacing:.06em;color:var(--accent)}}
.crumb{{font:600 10.5px/1 ui-monospace,Consolas,monospace;letter-spacing:.18em;color:var(--faint)}}
.stamp{{margin-left:auto;font:11px/1 ui-monospace,Consolas,monospace;color:var(--muted)}}
main{{max-width:1080px;margin:0 auto;padding:28px 24px 48px}}
.hero{{display:flex;align-items:flex-end;gap:18px;padding-bottom:18px;border-bottom:1px solid var(--line)}}
.file{{font:600 22px/1.2 ui-monospace,Consolas,monospace;word-break:break-all}}
.badge{{margin-left:auto;font:700 11px/1 ui-monospace,Consolas,monospace;letter-spacing:.16em;padding:7px 12px;border-radius:4px;border:1px solid}}
.badge.pass{{color:var(--ok);border-color:color-mix(in srgb,var(--ok) 55%,transparent);background:color-mix(in srgb,var(--ok) 12%,transparent)}}
.badge.fail{{color:var(--danger);border-color:color-mix(in srgb,var(--danger) 55%,transparent);background:color-mix(in srgb,var(--danger) 12%,transparent)}}
.kpis{{display:grid;grid-template-columns:repeat(4,1fr);margin:18px 0 26px;border:1px solid var(--line);border-radius:6px;overflow:hidden;background:var(--slot)}}
.kpis div{{padding:12px 16px}}
.kpis div+div{{border-left:1px solid var(--line)}}
.kpis b{{display:block;font:600 20px/1.2 ui-monospace,Consolas,monospace}}
.kpis span{{font:10.5px/1 ui-monospace,Consolas,monospace;letter-spacing:.14em;color:var(--muted)}}
table{{width:100%;border-collapse:collapse;font:12.5px/1.5 ui-monospace,Consolas,monospace}}
thead th{{text-align:left;font:600 10px/1 ui-monospace,Consolas,monospace;letter-spacing:.16em;color:var(--faint);padding:0 10px 8px;border-bottom:1px solid var(--line)}}
tbody td{{padding:9px 10px;border-bottom:1px solid color-mix(in srgb,var(--line) 55%,transparent);vertical-align:top}}
tr.bad td{{background:color-mix(in srgb,var(--danger) 7%,transparent)}}
td.no{{color:var(--accent);width:44px}}
td.op{{color:var(--text);width:110px}}
td.tg code{{color:var(--text);word-break:break-all}}
.alt{{margin-left:8px;font-size:10.5px;color:var(--faint)}}
td.ms{{width:80px;color:var(--muted);text-align:right}}
td.st{{width:70px;text-align:right}}
.pill{{font:700 9.5px/1 ui-monospace,Consolas,monospace;letter-spacing:.1em;padding:4px 6px;border-radius:3px}}
.pill.ok{{color:var(--ok);border:1px solid color-mix(in srgb,var(--ok) 50%,transparent)}}
.pill.err{{color:var(--danger);border:1px solid color-mix(in srgb,var(--danger) 50%,transparent)}}
tr.detail td{{border-bottom:1px solid var(--line);padding:0 10px 18px}}
.err{{color:var(--danger);margin:4px 0 8px}}
.lbl{{font-size:10px;letter-spacing:.14em;color:var(--faint)}}
.tries ol{{margin:6px 0 10px;padding-left:22px;color:var(--muted)}}
.tries code{{color:var(--text)}}
.shot img{{max-width:100%;max-height:220px;object-fit:contain;border:1px solid var(--line);border-radius:6px;background:#000}}
.sec{{margin:26px 0 10px;font:600 10.5px/1 ui-monospace,Consolas,monospace;letter-spacing:.18em;color:var(--accent)}}
.obs{{border:1px solid var(--line);border-radius:6px;padding:12px 14px;background:var(--slot)}}
.obs-n{{margin-left:10px;font:10.5px/1 ui-monospace,Consolas,monospace;color:var(--muted)}}
.obs ul{{margin:10px 0 0;padding-left:0;list-style:none;color:var(--muted);font:11.5px/1.7 ui-monospace,Consolas,monospace}}
.tag{{display:inline-block;min-width:34px;color:var(--faint)}}
footer{{margin-top:26px;padding-top:14px;border-top:1px solid var(--line);font:10.5px/1.6 ui-monospace,Consolas,monospace;color:var(--faint)}}
</style></head><body>
<header class="bar"><span class="brand">● reticle</span><span class="crumb">FLOW REPORT</span><span class="stamp">{stamp}</span></header>
<main>
<section class="hero"><div class="file">{name}</div><div class="badge {badge}">{status}</div></section>
<section class="kpis">
<div><b>{ok}/{total}</b><span>步骤通过</span></div>
<div><b>{elapsed}</b><span>总耗时</span></div>
<div><b>{from_step}</b><span>起始步</span></div>
<div><b>v{version}</b><span>reticle</span></div>
</section>
<table><thead><tr><th>#</th><th>OP</th><th>TARGET</th><th>耗时</th><th>状态</th></tr></thead>
<tbody>{rows}</tbody></table>
{obs}
<footer>reticle v{version} · flow report · 本文件零外部依赖，可直接归档 / 发给同事复核。</footer>
</main></body></html>"#,
        name = esc(&file.display().to_string()),
        stamp = stamp,
        badge = badge,
        status = status,
        ok = ok_count,
        total = total,
        elapsed = human_ms(elapsed_ms),
        from_step = from_step,
        version = reticle_core::VERSION,
        rows = rows,
        obs = obs_html
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stamp_is_stable() {
        assert_eq!(stamp(0), "1970-01-01 08:00:00（UTC+8）");
    }

    #[test]
    fn escape_html() {
        assert_eq!(esc("<a&b>"), "&lt;a&amp;b&gt;");
    }
}
