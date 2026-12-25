//! `cmd` 的 wait 部分（0.7.0 拆分）。

use super::*;

/// `wait-for` 的四种目标：**恰好**给一个（给两个就报参数错，别猜哪个是用户要的）。
///
/// 抽出来给 precheck 与 exec 共用 —— 两处判定必须一致，否则「提前报错」与
/// 「真的执行时报错」会给出不同的口径。
pub(crate) fn wait_target(
    selector: Option<&str>,
    text: Option<&str>,
    fn_expr: Option<&str>,
    url: Option<&str>,
) -> Result<crate::agent::WaitTarget> {
    let given = [
        selector.map(|_| "selector"),
        text.map(|_| "text"),
        fn_expr.map(|_| "fn"),
        url.map(|_| "url"),
    ];
    let chosen: Vec<&str> = given.iter().copied().flatten().collect();
    if chosen.len() != 1 {
        return Err(AbError::BadArg(format!(
            "wait-for 需要 --selector / --text / --fn / --url 四选一（收到 {} 个）",
            chosen.len()
        )));
    }
    // 空串一律拒：`--selector ""` 会让页面里的 querySelector 抛语法错，报成「页面坏了」。
    let non_empty = |value: &str, flag: &str| -> Result<String> {
        if value.trim().is_empty() {
            return Err(AbError::BadArg(format!("{flag} 不能为空")));
        }
        Ok(value.to_string())
    };
    match chosen[0] {
        "selector" => Ok(crate::agent::WaitTarget::Selector(non_empty(
            selector.unwrap_or_default(),
            "--selector",
        )?)),
        "text" => Ok(crate::agent::WaitTarget::Text(non_empty(
            text.unwrap_or_default(),
            "--text",
        )?)),
        "fn" => Ok(crate::agent::WaitTarget::Function(non_empty(
            fn_expr.unwrap_or_default(),
            "--fn",
        )?)),
        _ => Ok(crate::agent::WaitTarget::Url(non_empty(
            url.unwrap_or_default(),
            "--url",
        )?)),
    }
}

/// `wait-for` 缺省超时（与 CLI `--timeout-ms` 的默认值一致）。
pub(crate) fn default_wait_timeout_ms() -> u64 {
    10_000
}

pub(crate) async fn exec_wait_for(
    session: &mut Session,
    space: &str,
    target: crate::agent::WaitTarget,
    timeout_ms: u64,
) -> Result<Reply> {
    let started = Instant::now();
    let timeout = Duration::from_millis(timeout_ms);
    let deadline = started + timeout;
    let mut last_touch = Instant::now();
    // 保活间隔：最多 5s，且不超过 TTL 的一半（RETICLE_TTL_SECS=5 时每 2.5s 刷一次）。
    let keepalive = Duration::from_secs(5).min(crate::reaper::ttl_from_env() / 2);
    loop {
        // 长时间轮询时保活：RETICLE_TTL_SECS 很小时 reaper 会把正在 wait-for 的内核杀掉。
        if last_touch.elapsed() >= keepalive {
            session.touch()?;
            last_touch = Instant::now();
        }
        let expr = match &target {
            crate::agent::WaitTarget::Selector(sel) => format!(
                "!!document.querySelector({})",
                serde_json::to_string(sel).unwrap_or_else(|_| "\"\"".to_string())
            ),
            crate::agent::WaitTarget::Text(text) => format!(
                "!!document.body && document.body.innerText.includes({})",
                serde_json::to_string(text).unwrap_or_else(|_| "\"\"".to_string())
            ),
            // 用户给的表达式自己可能抛错（元素还没出现）：抛错一律当「还没到」，
            // 继续轮询到超时，而不是把一次未命中的求值变成命令失败。
            crate::agent::WaitTarget::Function(expr) => format!(
                "(() => {{ try {{ return !!({expr}); }} catch (e) {{ return false; }} }})()"
            ),
            crate::agent::WaitTarget::Url(substr) => format!(
                "String(location.href || '').includes({})",
                serde_json::to_string(substr).unwrap_or_else(|_| "\"\"".to_string())
            ),
        };
        // 用户 fn 跑主世界（例外，语义与 `reticle evaluate` 一致）；selector/text/url
        // 只用标准 DOM API，走引擎 isolated world，不受页面主世界投毒影响。
        // 单次求值最多占 min(剩余时间, 1s)：页面 JS 死循环时也能按时以超时（退出码 4）返回。
        let budget = deadline
            .saturating_duration_since(Instant::now())
            .min(Duration::from_secs(1));
        let evaluated: Option<crate::error::Result<Value>> = tokio::time::timeout(budget, async {
            if matches!(&target, crate::agent::WaitTarget::Function(_)) {
                session.client.evaluate(&expr).await
            } else {
                session.client.evaluate_isolated(&expr).await
            }
        })
        .await
        .ok();
        let found = match evaluated {
            Some(Ok(value)) => value.as_bool().unwrap_or(false),
            Some(Err(e)) => return Err(e),
            None => false,
        };
        if found {
            let waited_ms = started.elapsed().as_millis() as u64;
            session.touch()?;
            let value = match &target {
                crate::agent::WaitTarget::Selector(sel) => {
                    json!({"ok": true, "space": space, "selector": sel, "waited_ms": waited_ms})
                }
                crate::agent::WaitTarget::Text(text) => {
                    json!({"ok": true, "space": space, "text": text, "waited_ms": waited_ms})
                }
                crate::agent::WaitTarget::Function(expr) => {
                    json!({"ok": true, "space": space, "fn": expr, "waited_ms": waited_ms})
                }
                crate::agent::WaitTarget::Url(substr) => {
                    json!({"ok": true, "space": space, "url": substr, "waited_ms": waited_ms})
                }
            };
            let human = format!(
                "已就绪（{waited_ms} ms）：{}",
                value["selector"]
                    .as_str()
                    .map(|s| format!("selector={s}"))
                    .or_else(|| value["text"].as_str().map(|t| format!("text={t:?}")))
                    .or_else(|| value["fn"].as_str().map(|f| format!("fn={f}")))
                    .or_else(|| value["url"].as_str().map(|u| format!("url~{}", u)))
                    .unwrap_or_default()
            );
            return Ok(Reply {
                json: value,
                human,
                raw: None,
            });
        }
        if Instant::now() >= deadline {
            let what = match &target {
                crate::agent::WaitTarget::Selector(sel) => format!("选择器 {sel}"),
                crate::agent::WaitTarget::Text(text) => format!("文本 {text:?}"),
                crate::agent::WaitTarget::Function(expr) => format!("表达式 {expr}"),
                crate::agent::WaitTarget::Url(substr) => format!("URL 包含 {substr:?}"),
            };
            return Err(AbError::ElementNotFound(format!(
                "wait_for 超时（{} ms）：{} 没出现",
                timeout.as_millis(),
                what
            )));
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}
