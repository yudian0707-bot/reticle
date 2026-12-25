//! `reticle flow`（0.7.0 轻录放）。

use super::*;

pub(crate) async fn flow_cmd(ctx: &Ctx, action: FlowAction) -> Result<u8> {
    match action {
        FlowAction::Validate { file } => {
            let flow = reticle_core::flow::load(&file)?;
            let steps = flow
                .get("steps")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            for (i, step) in steps.iter().enumerate() {
                reticle_core::flow::op_from_step(step, None)
                    .map_err(|e| AbError::BadArg(format!("第 {} 步: {e}", i + 1)))?;
            }
            let vars = reticle_core::flow::collect_vars(&flow);
            ctx.emit(
                json!({
                    "ok": true,
                    "file": file.display().to_string(),
                    "steps": steps.len(),
                    "vars": vars,
                }),
                format!(
                    "流程合法：{} 步；变量 {}",
                    steps.len(),
                    if vars.is_empty() {
                        "无".to_string()
                    } else {
                        vars.join(", ")
                    }
                ),
            );
            Ok(0)
        }
        FlowAction::Run {
            file,
            vars,
            strict_observe,
        } => flow_run(ctx, &file, &vars, strict_observe).await,
    }
}

/// `--observe` 的返回有两种形态：CLI 直连（`{net:{failed:[…]}, console:[…], page_errors:[…]}`）
/// 与 MCP 摘要（`{network_failed, console_errors, page_errors}`）。两种都数。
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

pub(crate) async fn flow_run(
    ctx: &Ctx,
    file: &Path,
    var_args: &[String],
    strict_observe: bool,
) -> Result<u8> {
    let flow = reticle_core::flow::load(file)?;
    let mut vars: BTreeMap<String, String> = BTreeMap::new();
    for item in var_args {
        let Some((k, v)) = item.split_once('=') else {
            return Err(AbError::BadArg(format!("--var 需要 k=v，收到: {item}")));
        };
        vars.insert(k.trim().to_string(), v.to_string());
    }
    let missing: Vec<String> = reticle_core::flow::collect_vars(&flow)
        .into_iter()
        .filter(|name| !vars.contains_key(name))
        .collect();
    if !missing.is_empty() {
        return Err(AbError::BadArg(format!(
            "缺少变量: {}（用 --var k=v 传）",
            missing.join(", ")
        )));
    }

    let steps = flow
        .get("steps")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut policy = ctx.policy.clone();
    policy.record = None;
    if strict_observe {
        policy.observe = true;
    }
    let mut session = Session::open(&ctx.space, &ctx.launch).await?;
    let mut actions: Vec<Value> = Vec::with_capacity(steps.len());
    for (i, raw) in steps.iter().enumerate() {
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
        let attempts: Vec<Option<String>> = if targets.is_empty() {
            vec![None]
        } else {
            targets.iter().cloned().map(Some).collect()
        };
        let mut last_not_found: Option<String> = None;
        let mut ok = false;
        for target in &attempts {
            let op = reticle_core::flow::op_from_step(&step, target.as_deref())?;
            match agent::cmd::exec(&mut session, &ctx.space, &policy, ctx.approve, op).await {
                Ok(reply) => {
                    if strict_observe {
                        if let Some(obs) = reply.json.get("observe") {
                            let bad = observe_problems(obs);
                            if bad > 0 {
                                return Err(AbError::Other(format!(
                                    "第 {} 步（{op_name}）触发 {bad} 个观测异常（--strict-observe）: {obs}",
                                    i + 1
                                )));
                            }
                        }
                    }
                    ok = true;
                    actions.push(json!({
                        "step": i + 1,
                        "op": op_name,
                        "target": target.clone(),
                    }));
                    break;
                }
                Err(e) if e.exit_code() == 4 => {
                    last_not_found = Some(e.to_string());
                }
                Err(e) => {
                    let msg = format!("第 {} 步（{op_name}）失败: {e}", i + 1);
                    // 保留原退出码语义：安全闸门拒绝必须是 5，参数错误是 2，内核是 3。
                    return Err(match e.exit_code() {
                        2 => AbError::BadArg(msg),
                        3 => AbError::Kernel(msg),
                        5 => AbError::Policy(msg),
                        _ => AbError::Other(msg),
                    });
                }
            }
        }
        if !ok {
            return Err(AbError::ElementNotFound(format!(
                "第 {} 步（{op_name}）所有 target 都没命中: {}",
                i + 1,
                last_not_found.unwrap_or_else(|| "没有可用 target".to_string())
            )));
        }
    }
    ctx.emit(
        json!({
            "ok": true,
            "file": file.display().to_string(),
            "steps": steps.len(),
            "actions": actions,
        }),
        format!("回放完成：{} 步全部成功", steps.len()),
    );
    Ok(0)
}
