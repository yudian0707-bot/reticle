use super::*;
use reticle_core::action::{self, ScrollSpec, Target};
use reticle_core::error::Result;
use reticle_core::snapshot::{self, Scope};
use serde_json::json;
use std::time::Instant;

/// 性能打点：每类操作在同一页面内重复 N 次，报告 P50/P95（毫秒）。
pub(crate) async fn bench_cmd(
    ctx: &Ctx,
    iterations: usize,
    url: Option<&str>,
    target: &str,
) -> Result<u8> {
    let url = url.unwrap_or("http://127.0.0.1:18095/");
    let iterations = iterations.max(1);
    let mut session = ctx.session().await?;
    session.client.navigate(url).await?;
    session.ensure_snapshot().await?;

    let mut click = Vec::new();
    let mut type_ms = Vec::new();
    let mut press = Vec::new();
    let mut scroll = Vec::new();
    let mut evaluate = Vec::new();
    let mut snap = Vec::new();

    let click_target = Target::Selector(target.to_string());
    let type_target = Target::Selector(target.to_string());
    for _ in 0..iterations {
        let t = Instant::now();
        action::click(
            &session.client,
            &click_target,
            None,
            action::Approval::Auto,
            &ctx.space,
        )
        .await?;
        click.push(t.elapsed().as_millis());

        let t = Instant::now();
        action::type_text(&session.client, &type_target, "bench", None).await?;
        type_ms.push(t.elapsed().as_millis());

        let t = Instant::now();
        action::press(&session.client, "Tab").await?;
        press.push(t.elapsed().as_millis());

        let t = Instant::now();
        action::scroll(&session.client, ScrollSpec::parse("down")?).await?;
        scroll.push(t.elapsed().as_millis());

        let t = Instant::now();
        let _ = session.client.evaluate("1 + 1").await?;
        evaluate.push(t.elapsed().as_millis());

        let t = Instant::now();
        let _ = snapshot::capture(
            &session.client,
            snapshot::Options {
                scope: Scope::Page,
                diff: false,
                ..Default::default()
            },
        )
        .await?;
        snap.push(t.elapsed().as_millis());
    }
    session.touch()?;

    let value = json!({
        "ok": true,
        "space": ctx.space,
        "url": url,
        "iterations": iterations,
        "ops": {
            "click": summarise(click),
            "type": summarise(type_ms),
            "press": summarise(press),
            "scroll": summarise(scroll),
            "evaluate": summarise(evaluate),
            "snapshot": summarise(snap),
        },
    });
    let mut human = format!("bench: {iterations} 轮 @ {url}");
    if let Some(ops) = value["ops"].as_object() {
        for (name, stats) in ops {
            human.push_str(&format!(
                "\n  {name:<9} p50={} ms  p95={} ms  max={} ms",
                stats["p50_ms"], stats["p95_ms"], stats["max_ms"]
            ));
        }
    }
    ctx.emit(value, human);
    Ok(0)
}

// ---------------------------------------------------------------------------
// observe v2：network / console / errors / har
// ---------------------------------------------------------------------------
