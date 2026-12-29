//! `reticle flow`（0.8.0 flow 2.0）。
//!
//! 录制（hover/dblclick/upload/tab 由录制层支持）/ 校验 / 总览 / 断点续跑 / HTML 回放报告。
//! 断言 op（`assert-text` / `assert-url` / `assert-selector`）在回放时原样执行，
//! 失败步会截屏并内嵌进 `--report` 生成的单文件 HTML。

use super::*;
use base64::Engine as _;
use std::time::Instant;

pub(crate) async fn flow_cmd(ctx: &Ctx, action: FlowAction) -> Result<u8> {
    match action {
        FlowAction::Validate { file } => flow_validate(ctx, &file),
        FlowAction::Inspect { file } => flow_inspect(ctx, &file),
        FlowAction::Run {
            file,
            vars,
            strict_observe,
            from_step,
            report,
        } => {
            flow_run(
                ctx,
                &file,
                &vars,
                strict_observe,
                from_step,
                report.as_deref(),
            )
            .await
        }
    }
}

fn steps_of(flow: &Value) -> Vec<Value> {
    flow.get("steps")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
}

/// `flow validate`：结构 + 每步可构造 + 变量清单。
fn flow_validate(ctx: &Ctx, file: &Path) -> Result<u8> {
    let flow = reticle_core::flow::load(file)?;
    let steps = steps_of(&flow);
    for (i, step) in steps.iter().enumerate() {
        reticle_core::flow::op_from_step(step, None)
            .map_err(|e| AbError::BadArg(format!("第 {} 步: {e}", i + 1)))?;
    }
    let vars = reticle_core::flow::collect_vars(&flow);
    let st = Style::detect();
    if ctx.json {
        ctx.emit_json(&json!({
            "ok": true,
            "file": file.display().to_string(),
            "steps": steps.len(),
            "vars": vars,
        }));
        return Ok(0);
    }
    println!(
        "{}  {}",
        st.bold(&st.accent("FLOW")),
        st.muted(&file.display().to_string())
    );
    println!("{}", st.hr(78));
    println!(
        "{}  {}",
        st.ok("PASS"),
        st.muted(&format!(
            "{} 步 · 变量 {}",
            steps.len(),
            if vars.is_empty() {
                "无".to_string()
            } else {
                vars.join(", ")
            }
        ))
    );
    Ok(0)
}

/// `flow inspect`：只读总览（步数 / 变量 / 每步 op 与目标），不碰页面。
fn flow_inspect(ctx: &Ctx, file: &Path) -> Result<u8> {
    let flow = reticle_core::flow::load(file)?;
    let steps = steps_of(&flow);
    let vars = reticle_core::flow::collect_vars(&flow);
    let mut items = Vec::with_capacity(steps.len());
    for (i, step) in steps.iter().enumerate() {
        let op = step
            .get("op")
            .and_then(Value::as_str)
            .unwrap_or("?")
            .to_string();
        let target = step
            .get("target")
            .and_then(Value::as_str)
            .map(str::to_string)
            .or_else(|| {
                step.get("targets")
                    .and_then(Value::as_array)
                    .and_then(|a| a.first())
                    .and_then(Value::as_str)
                    .map(str::to_string)
            });
        let targets = step
            .get("targets")
            .and_then(Value::as_array)
            .map(|a| a.len())
            .unwrap_or(0);
        items.push(json!({
            "step": i + 1,
            "op": op,
            "target": target,
            "target_count": targets,
        }));
    }
    if ctx.json {
        ctx.emit_json(&json!({
            "ok": true,
            "file": file.display().to_string(),
            "steps": steps.len(),
            "vars": vars,
            "items": items,
        }));
        return Ok(0);
    }
    let st = Style::detect();
    println!(
        "{}  {}",
        st.bold(&st.accent("FLOW INSPECT")),
        st.muted(&file.display().to_string())
    );
    println!("{}", st.hr(78));
    println!(
        "{}  {}",
        st.muted("STEPS"),
        st.bold(&steps.len().to_string())
    );
    println!(
        "{}  {}",
        st.muted("VARS "),
        if vars.is_empty() {
            st.muted("无")
        } else {
            st.accent(&vars.join(", "))
        }
    );
    println!("{}", st.hr(78));
    for item in &items {
        let idx = item["step"].as_u64().unwrap_or(0);
        let op = item["op"].as_str().unwrap_or("?");
        let target = item["target"].as_str().unwrap_or("");
        let count = item["target_count"].as_u64().unwrap_or(0);
        println!(
            "{} {} {} {}",
            st.muted(&format!("{idx:02}")),
            st.pad(&st.accent(op), 16),
            st.trunc(target, 38),
            if count > 1 {
                st.muted(&format!("+{} targets", count - 1))
            } else {
                String::new()
            }
        );
    }
    Ok(0)
}

/// `--observe` 的返回有两种形态：CLI 直连与 MCP 摘要。两种都数。
fn observe_problems(obs: &Value) -> u64 {
    let mut n: u64 = 0;
    if let Some(arr) = obs.pointer("/net/failed").and_then(Value::as_array) {
        n += arr.len() as u64;
    }
    if let Some(arr) = obs.get("console").and_then(Value::as_array) {
        n += arr
            .iter()
            .filter(|e| e.get("level").and_then(Value::as_str) == Some("error"))
            .count() as u64;
    }
    if let Some(arr) = obs.get("page_errors").and_then(Value::as_array) {
        n += arr.len() as u64;
    }
    for key in ["network_failed", "console_errors", "page_errors"] {
        n += obs.get(key).and_then(Value::as_u64).unwrap_or(0);
    }
    n
}

/// 一条步骤的回放记录（报告与终端共用）。
pub(crate) struct StepRecord {
    pub(crate) index: usize,
    pub(crate) op: String,
    pub(crate) target: Option<String>,
    pub(crate) attempts: Vec<String>,
    pub(crate) status: &'static str,
    pub(crate) ms: u128,
    pub(crate) error: Option<String>,
    pub(crate) shot: Option<String>,
    pub(crate) summary: Option<String>,
}

pub(crate) async fn flow_run(
    ctx: &Ctx,
    file: &Path,
    var_args: &[String],
    strict_observe: bool,
    from_step: Option<usize>,
    report: Option<&Path>,
) -> Result<u8> {
    let flow = reticle_core::flow::load(file)?;
    let steps = steps_of(&flow);
    let total = steps.len();
    if total == 0 {
        return Err(AbError::BadArg(format!(
            "流程 {} 里没有步骤（steps 为空，先用 --record 录几步）",
            file.display()
        )));
    }
    let start = from_step.unwrap_or(1);
    if start == 0 || start > total {
        return Err(AbError::BadArg(format!(
            "--from-step 必须在 1..={total} 之间，收到 {start}"
        )));
    }
    let mut vars: BTreeMap<String, String> = BTreeMap::new();
    for item in var_args {
        let Some((k, v)) = item.split_once('=') else {
            return Err(AbError::BadArg(format!("--var 需要 k=v，收到: {item}")));
        };
        vars.insert(k.trim().to_string(), ctx.read_arg(v)?);
    }
    let missing: Vec<String> = reticle_core::flow::collect_vars_from(&flow, start)
        .into_iter()
        .filter(|name| !vars.contains_key(name))
        .collect();
    if !missing.is_empty() {
        return Err(AbError::BadArg(format!(
            "缺少变量: {}（用 --var k=v 传）",
            missing.join(", ")
        )));
    }

    let mut policy = ctx.policy.clone();
    policy.record = None;
    if strict_observe {
        policy.observe = true;
    }
    let mut session = Session::open(&ctx.space, &ctx.launch).await?;
    let st = Style::detect();
    if !ctx.json {
        println!(
            "{}  {}  {}",
            st.bold(&st.accent("FLOW RUN")),
            st.muted(&file.display().to_string()),
            st.muted(&format!(
                "{} 步{}{}",
                total,
                if start > 1 {
                    format!(" · 从第 {start} 步")
                } else {
                    String::new()
                },
                if strict_observe {
                    " · strict-observe"
                } else {
                    ""
                }
            ))
        );
        println!("{}", st.hr(78));
    }

    let run_started = Instant::now();
    let mut records: Vec<StepRecord> = Vec::new();
    let mut actions: Vec<Value> = Vec::new();
    let mut failure: Option<AbError> = None;
    let mut observes: Vec<(usize, String, Value)> = Vec::new();

    for (i, raw) in steps.iter().enumerate() {
        let step_no = i + 1;
        if step_no < start {
            continue;
        }
        let step = reticle_core::flow::render(raw, &vars);
        let op_name = step
            .get("op")
            .and_then(Value::as_str)
            .unwrap_or("?")
            .to_string();
        let targets: Vec<String> = step
            .get("targets")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        let attempts: Vec<Option<String>> = if let Some(single) = step
            .get("target")
            .and_then(Value::as_str)
            .filter(|_| targets.is_empty())
        {
            vec![Some(single.to_string())]
        } else if targets.is_empty() {
            vec![None]
        } else {
            targets.iter().cloned().map(Some).collect()
        };
        let step_started = Instant::now();
        let summary = match op_name.as_str() {
            "open" => step
                .get("url")
                .and_then(Value::as_str)
                .map(|u| u.to_string()),
            "assert-text" => step
                .get("text")
                .and_then(Value::as_str)
                .map(|t| format!("期望文本 {t:?}")),
            "assert-url" => step
                .get("contains")
                .or_else(|| step.get("regex"))
                .and_then(Value::as_str)
                .map(|u| format!("URL 匹配 {u}")),
            _ => None,
        };
        let mut record = StepRecord {
            index: step_no,
            op: op_name.clone(),
            target: None,
            attempts: targets.clone(),
            status: "PASS",
            ms: 0,
            error: None,
            shot: None,
            summary,
        };
        let mut ok = false;
        let mut last_err: Option<AbError> = None;
        let mut last_target: Option<String> = None;
        for target in &attempts {
            last_target = target.clone();
            let op = reticle_core::flow::op_from_step(&step, target.as_deref())?;
            match agent::cmd::exec(&mut session, &ctx.space, &policy, ctx.approve, op).await {
                Ok(reply) => {
                    if let Some(obs) = reply.json.get("observe") {
                        observes.push((step_no, op_name.clone(), obs.clone()));
                    }
                    if strict_observe {
                        if let Some(obs) = reply.json.get("observe") {
                            let bad = observe_problems(obs);
                            if bad > 0 {
                                last_err = Some(AbError::Other(format!(
                                    "第 {step_no} 步（{op_name}）触发 {bad} 个观测异常（--strict-observe）: {obs}"
                                )));
                                break;
                            }
                        }
                    }
                    ok = true;
                    record.target = target.clone();
                    actions.push(json!({
                        "step": step_no,
                        "op": op_name,
                        "target": target.clone(),
                    }));
                    break;
                }
                Err(e) => {
                    last_err = Some(e);
                    if last_err.as_ref().map(|e| e.exit_code()) != Some(4) {
                        break;
                    }
                }
            }
        }
        record.ms = step_started.elapsed().as_millis();
        let mut shown_target = record.target.clone().unwrap_or_else(|| "-".to_string());
        if !ok {
            record.status = "FAIL";
            record.target = last_target.clone();
            shown_target = record.target.clone().unwrap_or_else(|| "-".to_string());
            let err = match last_err {
                Some(e) if e.exit_code() == 4 => AbError::ElementNotFound(format!(
                    "第 {step_no} 步（{op_name}）所有 target 都没命中: {e}"
                )),
                Some(e) => e,
                None => AbError::ElementNotFound(format!(
                    "第 {step_no} 步（{op_name}）所有 target 都没命中"
                )),
            };
            record.error = Some(err.to_string());
            record.shot = shot_data_url(&session).await;
            records.push(record);
            if !ctx.json {
                println!(
                    "{} {}  {} {}  {}",
                    st.danger("✗"),
                    st.muted(&format!("{step_no:02}/{total:02}")),
                    st.pad(&op_name, 16),
                    st.trunc(&shown_target, 34),
                    st.danger(&format!("{} ms", step_started.elapsed().as_millis()))
                );
                println!("      {}", st.danger(&err.to_string()));
                for target in &targets {
                    println!("      {} {}", st.muted("尝试"), st.muted(target));
                }
                println!(
                    "      {} {}",
                    st.muted("提示"),
                    st.muted("先 reticle snapshot 拿新 ref；或检查 targets 链是否仍然成立")
                );
                println!(
                    "      {} {}",
                    st.muted("复跑"),
                    st.accent(&format!(
                        "reticle flow run {} --from-step {step_no}",
                        file.display()
                    ))
                );
            }
            failure = Some(map_flow_error(err));
            break;
        }
        let step_ms = record.ms;
        records.push(record);
        if !ctx.json {
            println!(
                "{} {}  {} {}  {}",
                st.ok("✓"),
                st.muted(&format!("{step_no:02}/{total:02}")),
                st.pad(&op_name, 16),
                st.trunc(&shown_target, 34),
                st.muted(&format!("{step_ms} ms"))
            );
        }
    }

    let elapsed_ms = run_started.elapsed().as_millis();
    let passed = failure.is_none();
    let mut report_path: Option<String> = None;
    if let Some(out) = report {
        let html =
            super::flow_report::render(file, total, start, &records, elapsed_ms, passed, &observes);
        if let Some(dir) = out.parent() {
            if !dir.as_os_str().is_empty() {
                std::fs::create_dir_all(dir).map_err(|e| {
                    AbError::BadArg(format!("创建报告目录 {} 失败: {e}", dir.display()))
                })?;
            }
        }
        std::fs::write(out, html)
            .map_err(|e| AbError::BadArg(format!("写报告 {} 失败: {e}", out.display())))?;
        report_path = Some(out.display().to_string());
    }

    if let Some(err) = failure {
        let suffix = report_path
            .as_ref()
            .map(|p| format!("（报告: {p}）"))
            .unwrap_or_default();
        return Err(match err {
            AbError::BadArg(m) => AbError::BadArg(format!("{m}{suffix}")),
            AbError::Kernel(m) => AbError::Kernel(format!("{m}{suffix}")),
            AbError::Policy(m) => AbError::Policy(format!("{m}{suffix}")),
            AbError::ElementNotFound(m) => AbError::ElementNotFound(format!("{m}{suffix}")),
            other => AbError::Other(format!("{other}{suffix}")),
        });
    }

    if ctx.json {
        ctx.emit_json(&json!({
            "ok": true,
            "file": file.display().to_string(),
            "steps": total,
            "from_step": start,
            "executed": total - start + 1,
            "passed": records.len(),
            "elapsed_ms": elapsed_ms,
            "report": report_path,
            "actions": actions,
        }));
        return Ok(0);
    }
    println!("{}", st.hr(78));
    let mut line = format!(
        "{}  {}/{} 步 · {}",
        st.ok("PASSED"),
        records.len(),
        total.saturating_sub(start.saturating_sub(1)),
        human_ms(elapsed_ms)
    );
    if let Some(path) = &report_path {
        line.push_str(&format!(" · 报告 {path}"));
    }
    println!("{line}");
    Ok(0)
}

fn human_ms(ms: u128) -> String {
    if ms < 1000 {
        format!("{ms} ms")
    } else {
        format!("{:.2} s", ms as f64 / 1000.0)
    }
}

fn map_flow_error(e: AbError) -> AbError {
    let msg = e.to_string();
    match e.exit_code() {
        2 => AbError::BadArg(msg),
        3 => AbError::Kernel(msg),
        5 => AbError::Policy(msg),
        4 => AbError::ElementNotFound(msg),
        _ => AbError::Other(msg),
    }
}

async fn shot_data_url(session: &Session) -> Option<String> {
    let dir = std::env::temp_dir().join("reticle-flow-shots");
    std::fs::create_dir_all(&dir).ok()?;
    let path = dir.join(format!("fail-{}.png", reticle_core::paths::now_ms()));
    let out = reticle_core::action::screenshot(&session.client, Some(&path), "flow-fail")
        .await
        .ok()?;
    let bytes = std::fs::read(&out).ok()?;
    let _ = std::fs::remove_file(&out);
    Some(format!(
        "data:image/png;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(bytes)
    ))
}
