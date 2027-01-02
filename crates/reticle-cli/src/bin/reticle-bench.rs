//! reticle-bench —— 独立性能打点辅助工具（0.11.0 从主 `reticle` 二进制迁出）。
//!
//! 生产 `reticle.exe` 不再携带 bench 隐藏子命令；本工具用与主程序相同的核心 API
//! 对页面做 click / type / press / scroll / evaluate / snapshot 往返打点（P50/P95/max）。
//!
//!   reticle-bench [--space bench] [--url http://127.0.0.1:18095/] [--iterations 30]
//!                 [--target input#username] [--json]

use reticle_core::action::{self, Approval, ScrollSpec, Target};
use reticle_core::error::{AbError, Result};
use reticle_core::kernel::LaunchOptions;
use reticle_core::snapshot::{self, Scope};
use reticle_core::space::Session;
use serde_json::{json, Value};
use std::time::Instant;

fn percentile(sorted: &[u128], p: f64) -> u128 {
    if sorted.is_empty() {
        return 0;
    }
    if sorted.len() == 1 {
        return sorted[0];
    }
    let rank = (p / 100.0) * (sorted.len() - 1) as f64;
    let lo = rank.floor() as usize;
    let hi = rank.ceil() as usize;
    if lo == hi {
        sorted[lo]
    } else {
        let w = rank - lo as f64;
        (sorted[lo] as f64 * (1.0 - w) + sorted[hi] as f64 * w).round() as u128
    }
}

fn summarise(mut samples: Vec<u128>) -> Value {
    samples.sort_unstable();
    json!({
        "n": samples.len(),
        "p50_ms": percentile(&samples, 50.0),
        "p95_ms": percentile(&samples, 95.0),
        "max_ms": samples.last().copied().unwrap_or(0),
    })
}

struct Args {
    space: String,
    url: String,
    iterations: usize,
    target: String,
    json: bool,
}

fn parse_args() -> Result<Args> {
    let mut a = Args {
        space: "bench".to_string(),
        url: "http://127.0.0.1:18095/".to_string(),
        iterations: 30,
        target: "input#username".to_string(),
        json: false,
    };
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--space" => a.space = next(&mut it, "--space")?,
            "--url" => a.url = next(&mut it, "--url")?,
            "--target" => a.target = next(&mut it, "--target")?,
            "--iterations" => {
                let v = next(&mut it, "--iterations")?;
                a.iterations = v
                    .parse()
                    .map_err(|_| AbError::BadArg(format!("--iterations 不是数字: {v}")))?;
            }
            "--json" => a.json = true,
            other => return Err(AbError::BadArg(format!("未知参数: {other}"))),
        }
    }
    Ok(a)
}

fn next(it: &mut impl Iterator<Item = String>, flag: &str) -> Result<String> {
    it.next()
        .ok_or_else(|| AbError::BadArg(format!("{flag} 缺少值")))
}

async fn run(a: &Args) -> Result<Value> {
    let iterations = a.iterations.max(1);
    let launch = LaunchOptions::default(); // headless chromium
    let mut session = Session::open(&a.space, &launch).await?;
    session.client.navigate(&a.url).await?;
    session.ensure_snapshot().await?;
    let mut click = Vec::new();
    let mut type_ms = Vec::new();
    let mut press = Vec::new();
    let mut scroll = Vec::new();
    let mut evaluate = Vec::new();
    let mut snap = Vec::new();
    let tgt = Target::Selector(a.target.clone());
    for _ in 0..iterations {
        let t = Instant::now();
        action::click(&session.client, &tgt, None, Approval::Auto, &a.space).await?;
        click.push(t.elapsed().as_millis());
        let t = Instant::now();
        action::type_text(&session.client, &tgt, "bench", None).await?;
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
    Ok(json!({
        "ok": true,
        "space": a.space,
        "url": a.url,
        "iterations": iterations,
        "ops": {
            "click": summarise(click),
            "type": summarise(type_ms),
            "press": summarise(press),
            "scroll": summarise(scroll),
            "evaluate": summarise(evaluate),
            "snapshot": summarise(snap),
        },
    }))
}

#[tokio::main]
async fn main() -> std::process::ExitCode {
    let a = match parse_args() {
        Ok(a) => a,
        Err(e) => {
            eprintln!("{e}");
            return std::process::ExitCode::from(2);
        }
    };
    match run(&a).await {
        Ok(value) => {
            if a.json {
                println!("{value}");
            } else {
                let mut human = format!("bench: {} 轮 @ {}", value["iterations"], value["url"]);
                if let Some(ops) = value["ops"].as_object() {
                    for (name, stats) in ops {
                        human.push_str(&format!(
                            "\n  {name:<9} p50={} ms  p95={} ms  max={} ms",
                            stats["p50_ms"], stats["p95_ms"], stats["max_ms"]
                        ));
                    }
                }
                println!("{human}");
            }
            std::process::ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("{e}");
            std::process::ExitCode::from(1)
        }
    }
}
