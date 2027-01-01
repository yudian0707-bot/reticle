//! `reticle batch`：并发批量抽取多 URL（0.10.0 Wave 2）。
//!
//! * 并发执行、**严格按输入顺序**输出；
//! * 每个 URL 一个临时 Space（`batch-<pid>-<ms>-<idx>`），用完即回收（kill pid + 删 state + 删 profile）；
//! * stdout 默认纯净 NDJSON（`--json` 输出 JSON 数组），人类进度/汇总只写 stderr；
//! * `--output <path>` 同时写 NDJSON 文件。

use std::sync::Arc;
use std::time::{Duration, Instant};

use reticle_core::action::Approval;
use reticle_core::agent::cmd::{self, Op};
use reticle_core::agent::Policy;
use reticle_core::error::{AbError, Result};
use reticle_core::kernel::LaunchOptions;
use reticle_core::space::{Session, SpaceState};
use serde_json::{json, Value};
use tokio::sync::Semaphore;

use super::*;

/// 收集 URL 列表：位置参数 + `--file`（`-` 读 stdin；忽略空行与 `#` 注释）。
pub(crate) fn collect_urls(urls: Vec<String>, file: Option<&str>) -> Result<Vec<String>> {
    let mut out: Vec<String> = Vec::new();
    for u in urls {
        let t = u.trim();
        if !t.is_empty() {
            out.push(t.to_string());
        }
    }
    if let Some(path) = file {
        let text = if path == "-" {
            use std::io::Read as _;
            let mut s = String::new();
            std::io::stdin()
                .read_to_string(&mut s)
                .map_err(|e| AbError::Other(format!("读 stdin 失败: {e}")))?;
            s
        } else {
            std::fs::read_to_string(path)
                .map_err(|e| AbError::BadArg(format!("读 --file {path} 失败: {e}")))?
        };
        for line in text.lines() {
            let t = line.trim();
            if t.is_empty() || t.starts_with('#') {
                continue;
            }
            out.push(t.to_string());
        }
    }
    if out.is_empty() {
        return Err(AbError::BadArg(
            "batch 需要至少一个 URL（位置参数或 --file <urls.txt|->）".to_string(),
        ));
    }
    Ok(out)
}

/// 递归清理一个临时 Space：杀内核 + 删 state + 删 profile。
pub(crate) fn cleanup_space(space: &str) {
    if let Some(st) = SpaceState::load(space) {
        reticle_core::kernel::kill_pid(st.pid);
    }
    let _ = std::fs::remove_file(SpaceState::path_for(space));
    let _ = std::fs::remove_dir_all(reticle_core::paths::profile_dir_for(space));
}

fn engine_of(space: &str, launch: &LaunchOptions) -> String {
    if let Some(st) = SpaceState::load(space) {
        if !st.kernel_kind.is_empty() {
            return st.kernel_kind;
        }
    }
    match launch.engine {
        reticle_core::kernel::EngineChoice::Obscura => "obscura".to_string(),
        _ => "chrome".to_string(),
    }
}

async fn run_one(
    index: usize,
    url: &str,
    space: &str,
    launch: &LaunchOptions,
    policy: &Policy,
    mode: &str,
    expr: Option<&str>,
) -> Value {
    let started = Instant::now();
    let mut engine = "chrome".to_string();
    let res: Result<Value> = async {
        let mut session = Session::open(space, launch).await?;
        let opened = cmd::exec(
            &mut session,
            space,
            policy,
            Approval::Deny,
            Op::Open {
                url: url.to_string(),
                block_trackers: policy.block_trackers,
            },
        )
        .await?;
        engine = engine_of(space, launch);
        let title = opened
            .json
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let (content, links, value) = match mode {
            "read" => {
                let r = cmd::exec(
                    &mut session,
                    space,
                    policy,
                    Approval::Deny,
                    Op::Read {
                        root: None,
                        max_chars: None,
                    },
                )
                .await?;
                let md = r
                    .json
                    .get("markdown")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                (Some(md), None, None)
            }
            "links" => {
                let r = cmd::exec(
                    &mut session,
                    space,
                    policy,
                    Approval::Deny,
                    Op::Links {
                        root: None,
                        same_origin: false,
                        limit: None,
                    },
                )
                .await?;
                (
                    None,
                    Some(r.json.get("links").cloned().unwrap_or(json!([]))),
                    None,
                )
            }
            "text" => {
                let r = cmd::exec(
                    &mut session,
                    space,
                    policy,
                    Approval::Deny,
                    Op::Evaluate {
                        expression: "document.body ? document.body.innerText : ''".to_string(),
                    },
                )
                .await?;
                (
                    None,
                    None,
                    Some(r.json.get("value").cloned().unwrap_or(Value::Null)),
                )
            }
            "eval" => {
                let r = cmd::exec(
                    &mut session,
                    space,
                    policy,
                    Approval::Deny,
                    Op::Evaluate {
                        expression: expr.unwrap_or("").to_string(),
                    },
                )
                .await?;
                (
                    None,
                    None,
                    Some(r.json.get("value").cloned().unwrap_or(Value::Null)),
                )
            }
            other => return Err(AbError::BadArg(format!("未知 mode: {other}"))),
        };
        let mut obj = serde_json::Map::new();
        obj.insert("title".to_string(), json!(title));
        if let Some(c) = content {
            obj.insert("content".to_string(), json!(c));
        }
        if let Some(l) = links {
            obj.insert("links".to_string(), l);
        }
        if let Some(v) = value {
            obj.insert("value".to_string(), v);
        }
        Ok(Value::Object(obj))
    }
    .await;
    let elapsed_ms = started.elapsed().as_millis() as u64;
    match res {
        Ok(extra) => {
            let mut obj = serde_json::Map::new();
            obj.insert("index".into(), json!(index));
            obj.insert("url".into(), json!(url));
            obj.insert("ok".into(), json!(true));
            obj.insert("engine".into(), json!(engine));
            obj.insert("elapsed_ms".into(), json!(elapsed_ms));
            if let Some(m) = extra.as_object() {
                for (k, v) in m {
                    obj.insert(k.clone(), v.clone());
                }
            }
            Value::Object(obj)
        }
        Err(e) => json!({
            "index": index, "url": url, "ok": false, "engine": engine,
            "elapsed_ms": elapsed_ms, "error": e.to_string(),
        }),
    }
}

/// 按 batch 运行 stamp 扫孤儿内核（命令行里带 `batch-<pid>-<stamp>-` 的 chrome/obscura）。
fn sweep_orphans(stamp: u64) {
    #[cfg(windows)]
    {
        let needle = format!("batch-{}-{}", std::process::id(), stamp);
        let ps = format!(
            "Get-CimInstance Win32_Process -Filter \"Name='chrome.exe' or Name='obscura.exe' or Name='msedge.exe'\" | Where-Object {{ $_.CommandLine -like '*{needle}*' }} | ForEach-Object {{ Stop-Process -Id $_.ProcessId -Force -ErrorAction SilentlyContinue }}"
        );
        let _ = std::process::Command::new("powershell")
            .args(["-NoProfile", "-Command", &ps])
            .output();
    }
    #[cfg(not(windows))]
    {
        let _ = stamp;
    }
}

/// `reticle batch` 入口。
#[allow(clippy::too_many_arguments)]
pub(crate) async fn batch_cmd(
    ctx: &Ctx,
    urls: Vec<String>,
    file: Option<String>,
    concurrency: u32,
    mode: String,
    expr: Option<String>,
    timeout_ms: u64,
    output: Option<String>,
) -> Result<u8> {
    let mode = mode.trim().to_ascii_lowercase();
    if !matches!(mode.as_str(), "read" | "links" | "text" | "eval") {
        return Err(AbError::BadArg(format!(
            "--mode 只支持 read|links|text|eval，收到: {mode}"
        )));
    }
    if mode == "eval" && expr.as_deref().map(str::trim).unwrap_or("").is_empty() {
        return Err(AbError::BadArg("eval 模式必须给 --expr <JS>".to_string()));
    }
    if mode != "eval" && expr.is_some() {
        return Err(AbError::BadArg(format!(
            "--expr 只用于 eval 模式（当前 mode={mode}）"
        )));
    }
    if !(1..=16).contains(&concurrency) {
        return Err(AbError::BadArg(format!(
            "--concurrency 需在 1..=16，收到: {concurrency}"
        )));
    }
    if timeout_ms == 0 || timeout_ms > 600_000 {
        return Err(AbError::BadArg(format!(
            "--timeout-ms 需在 1..=600000，收到: {timeout_ms}"
        )));
    }
    let list = collect_urls(urls, file.as_deref())?;
    let sem = Arc::new(Semaphore::new(concurrency as usize));
    let launch = ctx.launch.clone();
    let policy = ctx.policy.clone();
    let stamp = reticle_core::paths::now_ms();
    let mut handles = Vec::with_capacity(list.len());
    for (index, url) in list.iter().enumerate() {
        let permit = sem.clone();
        let space = format!("batch-{}-{}-{}", std::process::id(), stamp, index);
        let url = url.clone();
        let launch = launch.clone();
        let policy = policy.clone();
        let mode = mode.clone();
        let expr = expr.clone();
        handles.push(tokio::spawn(async move {
            let _p = permit.acquire_owned().await;
            let fut = run_one(
                index,
                &url,
                &space,
                &launch,
                &policy,
                &mode,
                expr.as_deref(),
            );
            let out = match tokio::time::timeout(Duration::from_millis(timeout_ms), fut).await {
                Ok(v) => v,
                Err(_) => json!({
                    "index": index, "url": url, "ok": false,
                    "engine": engine_of(&space, &launch), "elapsed_ms": timeout_ms,
                    "error": format!("超时（>{timeout_ms}ms）"),
                }),
            };
            cleanup_space(&space);
            out
        }));
    }
    let mut results: Vec<Value> = Vec::with_capacity(handles.len());
    // （占位：结果收集后做孤儿清扫）
    for h in handles {
        results.push(
            h.await
                .unwrap_or_else(|e| json!({"ok": false, "error": format!("任务失败: {e}")})),
        );
    }
    // 超时可能打断 Session::open（state 尚未落盘 → cleanup_space 找不到 pid）：按本次 stamp 的
    // 命令行特征再扫一遍，把孤儿内核一并收掉（仅 Windows，best-effort）。
    sweep_orphans(stamp);
    let total = results.len();
    let ok_count = results
        .iter()
        .filter(|r| r.get("ok").and_then(Value::as_bool) == Some(true))
        .count();
    let avg = if total == 0 {
        0
    } else {
        results
            .iter()
            .filter_map(|r| r.get("elapsed_ms").and_then(Value::as_u64))
            .sum::<u64>()
            / total as u64
    };
    let mut ndjson = String::new();
    for r in &results {
        ndjson.push_str(&serde_json::to_string(r).unwrap_or_default());
        ndjson.push('\n');
    }
    if let Some(path) = &output {
        std::fs::write(path, &ndjson)
            .map_err(|e| AbError::Other(format!("写 --output {path} 失败: {e}")))?;
    }
    let eng = results
        .iter()
        .filter_map(|r| r.get("engine").and_then(Value::as_str))
        .next()
        .unwrap_or("n/a");
    eprintln!("{ok_count}/{total} ok · avg {avg}ms · engine={eng}");
    if ctx.json {
        ctx.emit_json(&json!({"ok": true, "count": total, "passed": ok_count, "results": results}));
    } else {
        print!("{ndjson}");
    }
    Ok(0)
}
