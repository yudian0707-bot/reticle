//! `cmd` 的 script 部分（0.7.0 拆分）。

use super::*;

/// 多步批量入口：按顺序在同一个会话上执行一串 op。
///
/// * 每条的结果收集进 `--json` 的数组（每个元素就是那条 op 自己的 JSON，另加
///   `"op"` 字段标明是哪条命令）；
/// * 人类可读输出逐条打印（`#1 <op>` + 那条 op 自己的渲染）；
/// * **遇到失败立刻停**并把错误原样抛出 —— 退出码就是失败那条 op 的退出码
///   （2 参数错 / 4 元素未找到 / 5 被闸门拒），调用方据此知道自己停在第几步。
pub(crate) async fn exec_script(
    session: &mut Session,
    space: &str,
    policy: &Policy,
    approve: Approval,
    ops: Vec<Op>,
) -> Result<Reply> {
    let mut results: Vec<Value> = Vec::with_capacity(ops.len());
    let mut human_lines: Vec<String> = Vec::new();
    for (index, op) in ops.into_iter().enumerate() {
        let name = op.name();
        // 每条都先过 precheck：参数错在拉起别的东西之前就报，错误位置也精确到第几条。
        precheck(policy, &op).map_err(|e| step_error(e, index, name))?;
        // Box::pin：exec 与 exec_script 互相调用（script 里可以再套 script），
        // 递归的 async fn 必须用 Box 打断，否则 future 大小无限。
        let reply = Box::pin(exec(session, space, policy, approve, op))
            .await
            .map_err(|e| step_error(e, index, name))?;
        let mut entry = reply.json.clone();
        if let Some(obj) = entry.as_object_mut() {
            obj.insert("op".to_string(), json!(name));
        }
        results.push(entry);
        let rendered = reply.render(false);
        human_lines.push(format!("#{} {name}", index + 1));
        human_lines.push(rendered.trim_end().to_string());
    }
    Ok(Reply {
        json: Value::Array(results),
        human: String::new(),
        raw: Some(format!("{}\n", human_lines.join("\n"))),
    })
}

/// 给批量执行的错误加上「第几步、哪条命令」的前缀（错误类型保持不变，退出码语义不变）。
pub(crate) fn step_error(err: AbError, index: usize, name: &str) -> AbError {
    let prefix = format!("script 第 {} 步（{name}）: ", index + 1);
    match err {
        AbError::BadArg(msg) => AbError::BadArg(format!("{prefix}{msg}")),
        AbError::ElementNotFound(msg) => AbError::ElementNotFound(format!("{prefix}{msg}")),
        AbError::Policy(msg) => AbError::Policy(format!("{prefix}{msg}")),
        AbError::Kernel(msg) => AbError::Kernel(format!("{prefix}{msg}")),
        AbError::Cdp(msg) => AbError::Cdp(format!("{prefix}{msg}")),
        AbError::Other(msg) => AbError::Other(format!("{prefix}{msg}")),
        other => other,
    }
}
