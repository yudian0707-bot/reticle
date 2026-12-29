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

/// Unix 毫秒 → `YYYY-MM-DD HH:MM:SS (UTC+8)`（不引 chrono）。
pub(crate) fn stamp(ms: u64) -> String {
    let secs = ms / 1000 + 8 * 3600;
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let (h, mi, s) = (rem / 3600, (rem % 3600) / 60, rem % 60);
    let (y, mo, d) = civil_from_days(days);
    format!("{y:04}-{mo:02}-{d:02} {h:02}:{mi:02}:{s:02} (UTC+8)")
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
    observes: &[(usize, String, Value)],
) -> String {
    let ok_count = records.iter().filter(|r| r.status == "PASS").count();
    let executed = total.saturating_sub(from_step.saturating_sub(1));
    let status = if passed { "PASSED" } else { "FAILED" };
    let badge = if passed { "pass" } else { "fail" };
    let stamp = stamp(reticle_core::paths::now_ms());
    let mut rows = String::new();
    for r in records {
        let target_html = match (&r.target, &r.summary) {
            (Some(t), _) => format!("<code>{}</code>", esc(t)),
            (None, Some(s)) => format!("<span class=\"nil\">{}</span>", esc(s)),
            (None, None) => "<span class=\"nil\">—</span>".to_string(),
        };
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
<td class=\"tg\">{tg}{extra}</td><td class=\"ms\">{ms}</td><td class=\"st\">{pill}</td></tr>",
            cls = if r.status == "PASS" { "" } else { "bad" },
            no = r.index,
            op = esc(&r.op),
            tg = target_html,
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
                    "<div class=\"shot\"><div class=\"shot-hd\">FAILURE SNAPSHOT · STEP {no:02}</div>\
<img class=\"shot-img\" src=\"{src}\" alt=\"失败步截图\" onclick=\"openShot(this)\"></div>",
                    no = r.index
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

    let mut obs_net = 0usize;
    let mut obs_con = 0usize;
    let mut obs_err = 0usize;
    let mut obs_lines = String::new();
    for (step_no, op, o) in observes {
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
        if failed.is_empty() && console.is_empty() && page_errors.is_empty() {
            continue;
        }
        obs_net += failed.len();
        obs_con += console.len();
        obs_err += page_errors.len();
        let step_tag = format!(
            "<span class=\"stepno\">STEP {step_no:02} · {}</span>",
            esc(op)
        );
        for f in failed.iter().take(4) {
            let status_html = match f.get("status").and_then(Value::as_u64) {
                Some(c) if c >= 400 => format!("<span class=\"pill err\">{c}</span>"),
                Some(c) => format!("<span class=\"pill ok\">{c}</span>"),
                None => String::new(),
            };
            obs_lines.push_str(&format!(
                "<li>{step_tag}<span class=\"tag\">NET</span> <code>{}</code> {status_html}</li>",
                esc(f.get("url").and_then(Value::as_str).unwrap_or(""))
            ));
        }
        for c in console.iter().take(4) {
            obs_lines.push_str(&format!(
                "<li>{step_tag}<span class=\"tag\">CON</span> {}</li>",
                esc(c.get("text").and_then(Value::as_str).unwrap_or(""))
            ));
        }
        for e in page_errors.iter().take(4) {
            obs_lines.push_str(&format!(
                "<li>{step_tag}<span class=\"tag\">ERR</span> {}</li>",
                esc(e.as_str().unwrap_or(&e.to_string()))
            ));
        }
    }
    let obs_total = obs_net + obs_con + obs_err;
    let obs_html = if observes.is_empty() {
        String::new()
    } else {
        format!(
            "<h2 class=\"sec\">OBSERVE</h2><div class=\"obs\">\
<span class=\"pill obs-pill {cls}\">{obs_total} 个观测异常</span>\
<span class=\"obs-n\">NET {obs_net} · CON {obs_con} · ERR {obs_err}</span>\
<ul>{obs_lines}</ul></div>",
            cls = if obs_total > 0 { "err" } else { "ok" },
        )
    };

    format!(
        r##"<!doctype html><html lang="zh-CN"><head><meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<title>reticle flow report · {name}</title>
<style>
:root{{--bg:#0C0E10;--surface:#111418;--slot:#171B21;--line:#22272E;--text:#ECEAE4;--muted:#9AA1A8;--faint:#7C838A;--accent:#D7A052;--ok:#3E8E6A;--danger:#E0694F;--line-2:#2E353E;--mono:ui-monospace,"Cascadia Mono","JetBrains Mono",Consolas,monospace}}
*{{box-sizing:border-box}}
body{{margin:0;background:var(--bg);color:var(--text);font:14px/1.55 "Segoe UI",system-ui,sans-serif;font-variant-numeric:tabular-nums}}
.bar{{display:flex;align-items:center;gap:12px;height:44px;padding:0 20px;border-bottom:1px solid var(--line);background:var(--surface)}}
.brand{{display:inline-flex;align-items:center;gap:8px}}.brand b{{font:600 13px/1 var(--mono);letter-spacing:.02em;color:var(--text)}}
.crumb{{font:600 10.5px/1 var(--mono);letter-spacing:.18em;color:var(--faint)}}
.stamp{{margin-left:auto;font:11px/1 var(--mono);color:var(--muted)}}
main{{max-width:1080px;margin:0 auto;padding:28px 24px 48px}}
.hero{{display:flex;align-items:flex-end;gap:18px;padding-bottom:18px;border-bottom:1px solid var(--line)}}
.file{{font:600 22px/1.2 var(--mono);word-break:break-all}}
.badge{{margin-left:auto;font:700 11px/1 var(--mono);letter-spacing:.16em;padding:7px 12px;border-radius:4px;border:1px solid}}
.badge.pass{{color:var(--ok);border-color:color-mix(in srgb,var(--ok) 55%,transparent);background:color-mix(in srgb,var(--ok) 12%,transparent)}}
.badge.fail{{color:var(--danger);border-color:color-mix(in srgb,var(--danger) 55%,transparent);background:color-mix(in srgb,var(--danger) 12%,transparent)}}
.kpis{{display:grid;grid-template-columns:repeat(4,1fr);margin:18px 0 26px;border:1px solid var(--line);border-radius:6px;overflow:hidden;background:var(--slot)}}
.kpis div{{padding:12px 16px}}
.kpis div+div{{border-left:1px solid var(--line)}}
.kpis b{{display:block;font:600 20px/1.2 var(--mono)}}
.kpis span{{font:10.5px/1 var(--mono);letter-spacing:.14em;color:var(--muted)}}
table{{width:100%;border-collapse:collapse;font:12.5px/1.5 var(--mono)}}
thead th{{text-align:left;font:600 10px/1 var(--mono);letter-spacing:.16em;color:var(--faint);padding:0 10px 8px;border-bottom:1px solid var(--line)}}thead th.num{{text-align:right}}
tbody td{{padding:9px 10px;border-bottom:1px solid color-mix(in srgb,var(--line) 55%,transparent);vertical-align:top}}
tr.bad td{{background:color-mix(in srgb,var(--danger) 7%,transparent);border-bottom:0}}
tr.bad td:first-child, tr.detail td:first-child{{box-shadow:inset 2px 0 0 var(--danger)}}
td.no{{color:var(--accent);width:44px}}
td.op{{color:var(--text);width:110px}}
td.tg code{{color:var(--text);word-break:break-all}}
.alt{{margin-left:8px;font-size:10.5px;color:var(--faint)}}
td.ms{{width:80px;color:var(--muted);text-align:right}}
td.st{{width:70px;text-align:right}}
.pill{{font:700 10px/1 var(--mono);letter-spacing:.1em;padding:4px 6px;border-radius:3px}}
.obs-pill{{font-size:10.5px;padding:4px 8px}}
.pill.ok{{color:var(--ok);border:1px solid color-mix(in srgb,var(--ok) 50%,transparent)}}
.pill.err{{color:var(--danger);border:1px solid color-mix(in srgb,var(--danger) 50%,transparent)}}
tr.detail td{{border-bottom:1px solid var(--line);padding:4px 10px 18px;background:color-mix(in srgb,var(--danger) 4%,transparent)}}
.err{{color:var(--danger);margin:4px 0 8px}}
.lbl{{font-size:10px;letter-spacing:.14em;color:var(--faint)}}
.tries ol{{margin:6px 0 10px;padding-left:22px;color:var(--muted)}}
.tries code{{color:var(--text)}}
.shot{{display:inline-block;margin-top:8px;border:1px solid var(--line-2);border-radius:6px;overflow:hidden;background:var(--surface)}}
.shot-hd{{height:24px;display:flex;align-items:center;padding:0 10px;border-bottom:1px solid var(--line);font:600 9.5px/1 var(--mono);letter-spacing:.14em;color:var(--muted);background:var(--slot)}}
.shot-img{{display:block;max-width:min(100%,640px);max-height:380px;width:auto;height:auto;cursor:zoom-in}}
.nil{{color:var(--faint)}}
dialog#lb{{background:var(--surface);border:1px solid var(--line-2);border-radius:8px;padding:10px;max-width:92vw;max-height:92vh}}
dialog#lb img{{display:block;max-width:88vw;max-height:82vh}}
dialog#lb::backdrop{{background:rgba(6,8,10,.72)}}
dialog#lb form{{margin:8px 0 0;text-align:right}}dialog#lb button{{font:600 11px/1 var(--mono);padding:6px 10px;border-radius:5px;border:1px solid var(--line-2);background:var(--slot);color:var(--text);cursor:pointer}}
.sec{{margin:26px 0 10px;font:600 10.5px/1 var(--mono);letter-spacing:.18em;color:var(--accent)}}
.obs{{border:1px solid var(--line);border-radius:6px;padding:12px 14px;background:var(--slot)}}
.obs-n{{margin-left:10px;font:10.5px/1 var(--mono);color:var(--muted)}}
.obs ul{{margin:10px 0 0;padding-left:0;list-style:none;color:var(--muted);font:11.5px/1.7 var(--mono)}}
.tag{{display:inline-block;min-width:34px;color:var(--muted)}}
.stepno{{display:inline-block;min-width:128px;margin-right:8px;color:var(--faint);font-size:10.5px}}
footer{{margin-top:26px;padding-top:14px;border-top:1px solid var(--line);font:10.5px/1.6 var(--mono);color:var(--faint)}}
</style></head><body>
<header class="bar"><span class="brand"><svg width="22" height="22" viewBox="0 0 96 96" aria-hidden="true"><rect x="1" y="1" width="94" height="94" rx="22" fill="#14171A" stroke="#2A2E33"/><path d="M30 22V18H34 M62 18H66V22 M66 74V78H62 M34 78H30V74" fill="none" stroke="#C9C7C0" stroke-width="4.5" stroke-linecap="round"/><circle cx="48" cy="48" r="11" fill="none" stroke="#C9C7C0" stroke-width="2.4" opacity=".55"/><circle cx="48" cy="48" r="3.6" fill="#D7A052"/></svg><b>reticle</b></span><span class="crumb">FLOW REPORT</span><span class="stamp">{stamp}</span></header>
<main>
<section class="hero"><div class="file">{name}</div><div class="badge {badge}">{status}</div></section>
<section class="kpis">
<div><b>{ok}/{executed}</b><span>步骤通过</span></div>
<div><b>{elapsed}</b><span>总耗时</span></div>
<div><b>{from_step}</b><span>起始步</span></div>
<div><b>v{version}</b><span>reticle</span></div>
</section>
<table><thead><tr><th>#</th><th>OP</th><th>TARGET</th><th class="num">耗时</th><th class="num">状态</th></tr></thead>
<tbody>{rows}</tbody></table>
{obs}
<footer>reticle v{version} · flow report · 本文件零外部依赖，可直接归档 / 发给同事复核。</footer>
</main><dialog id="lb"><img id="lb-img" alt="失败步截图"><form method="dialog"><button>关闭</button></form></dialog><script>function openShot(img){{var d=document.getElementById('lb');document.getElementById('lb-img').src=img.src;d.showModal();}}</script></body></html>"##,
        name = esc(&file.display().to_string()),
        stamp = stamp,
        badge = badge,
        status = status,
        ok = ok_count,
        executed = executed,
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
        assert_eq!(stamp(0), "1970-01-01 08:00:00 (UTC+8)");
    }

    #[test]
    fn escape_html() {
        assert_eq!(esc("<a&b>"), "&lt;a&amp;b&gt;");
    }
}
