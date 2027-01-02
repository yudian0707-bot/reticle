//! `reticle flow` 轻录放（0.7.0）：录制 / 校验 / 回放。
//!
//! 流程文件（JSON）：
//! ```json
//! {"version":1,"created_ms":1798…,"steps":[
//!   {"op":"open","url":"https://example.com"},
//!   {"op":"click","targets":["[data-testid=save]","#save","role=button[name=\"Save\"]","text=Save"]},
//!   {"op":"type","targets":["#q"],"text":"hello ${query}"}
//! ]}
//! ```
//!
//! 录制时把瞬时 `ref` 翻译成**稳定候选链**（`targets` 降级数组）；回放按顺序逐个尝试，
//! 全不命中就停在当前步并报原因（绝不猜替身）。

use std::collections::BTreeSet;
use std::path::Path;

use serde_json::{json, Value};

use crate::error::{AbError, Result};

/// 流程文件格式版本。
pub const FORMAT_VERSION: u64 = 1;

/// 读流程文件（`"-"` 从 stdin 读；同时兼容标准 flow 对象与裸 op JSON 数组）。
pub fn load(path: &Path) -> Result<Value> {
    let text = if path == Path::new("-") {
        std::io::read_to_string(std::io::stdin())
            .map_err(|e| AbError::BadArg(format!("读 stdin 流程失败: {e}")))?
    } else {
        std::fs::read_to_string(path)
            .map_err(|e| AbError::BadArg(format!("读不了流程文件 {}: {e}", path.display())))?
    };
    load_from_str(&text)
}

/// 从 JSON 字符串解析流程：支持标准 `{"version":1,"steps":[...]}` 或裸 op 数组 `[...]`。
pub fn load_from_str(text: &str) -> Result<Value> {
    let trimmed = text.trim_start_matches('\u{feff}').trim();
    let value: Value = serde_json::from_str(trimmed)
        .map_err(|e| AbError::BadArg(format!("流程文件不是合法 JSON: {e}")))?;
    let flow = match value {
        Value::Array(steps) => json!({
            "version": FORMAT_VERSION,
            "created_ms": crate::paths::now_ms(),
            "steps": steps,
        }),
        other => other,
    };
    validate(&flow)?;
    Ok(flow)
}

/// 校验结构（version/steps）。
pub fn validate(flow: &Value) -> Result<()> {
    let version = flow.get("version").and_then(Value::as_u64).unwrap_or(0);
    if version != FORMAT_VERSION {
        return Err(AbError::BadArg(format!(
            "流程文件 version 不支持：{version}（本版只认 {FORMAT_VERSION}）"
        )));
    }
    let steps = flow
        .get("steps")
        .and_then(Value::as_array)
        .ok_or_else(|| AbError::BadArg("流程文件缺少 steps 数组".to_string()))?;
    for (i, step) in steps.iter().enumerate() {
        if step.get("op").and_then(Value::as_str).is_none() {
            return Err(AbError::BadArg(format!("第 {} 步缺少 op", i + 1)));
        }
    }
    Ok(())
}

/// 新建一个空流程（文件不存在时由 `--record` 创建）。
pub fn new_flow() -> Value {
    json!({
        "version": FORMAT_VERSION,
        "created_ms": crate::paths::now_ms(),
        "steps": [],
    })
}

fn lock_path_for(path: &Path) -> Result<std::path::PathBuf> {
    if path == Path::new("-") {
        return Err(AbError::BadArg(
            "--record 目标不能是 '-'（不支持向 stdin 录制）".to_string(),
        ));
    }
    let fname = path
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "flow.json".to_string());
    Ok(path.with_file_name(format!("{fname}.lock")))
}

fn append_step_locked(path: &Path, step: Value) -> Result<()> {
    let mut flow = if path.is_file() {
        let text = std::fs::read_to_string(path)
            .map_err(|e| AbError::BadArg(format!("读不了流程文件 {}: {e}", path.display())))?;
        load_from_str(&text)?
    } else {
        new_flow()
    };
    if let Some(steps) = flow.get_mut("steps").and_then(Value::as_array_mut) {
        steps.push(step);
    }
    let text = serde_json::to_string_pretty(&flow)? + "\n";
    atomic_write(path, &text)
}

/// 追加一步（跨进程加锁后 load-modify-save；同步路径用）。
pub fn append_step(path: &Path, step: Value) -> Result<()> {
    let lock_path = lock_path_for(path)?;
    let _guard = crate::lock::SpaceLock::acquire_at(lock_path, "flow-record")?;
    append_step_locked(path, step)
}

/// 追加一步（异步拿锁版，避免在 tokio worker 上阻塞 sleep）。
pub async fn append_step_async(path: &Path, step: Value) -> Result<()> {
    let lock_path = lock_path_for(path)?;
    let _guard = crate::lock::SpaceLock::acquire_at_async(lock_path, "flow-record").await?;
    append_step_locked(path, step)
}

/// 原子替换：先写同目录 `*.tmp.<pid>`，再 rename 覆盖（Windows 目标存在时先删旧再换）。
fn atomic_write(path: &Path, text: &str) -> Result<()> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    if let Some(dir) = path.parent() {
        if !dir.as_os_str().is_empty() {
            let _ = crate::paths::ensure_dir(dir);
        }
    }
    let fname = path
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "flow.json".to_string());
    // pid + 毫秒 + 进程内自增：同进程同毫秒并发也不会共用临时文件。
    let tmp = path.with_file_name(format!(
        "{fname}.tmp.{}.{}.{}",
        std::process::id(),
        crate::paths::now_ms(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::write(&tmp, text)
        .map_err(|e| AbError::BadArg(format!("写临时流程文件 {} 失败: {e}", tmp.display())))?;
    // std::fs::rename 在 Unix 原子替换、Windows 走 MoveFileEx(REPLACE_EXISTING)；
    // 失败时原文件保持不动，只清理临时文件。
    std::fs::rename(&tmp, path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        AbError::BadArg(format!("替换流程文件 {} 失败: {e}", path.display()))
    })
}

/// 写流程文件（缩进 2 空格，便于 review）。
pub fn write(path: &Path, flow: &Value) -> Result<()> {
    if let Some(dir) = path.parent() {
        if !dir.as_os_str().is_empty() {
            let _ = crate::paths::ensure_dir(dir);
        }
    }
    let text = serde_json::to_string_pretty(flow)?;
    std::fs::write(path, text + "\n")
        .map_err(|e| AbError::BadArg(format!("写流程文件 {} 失败: {e}", path.display())))
}

/// 所有字符串里的 `${name}` 变量名（去重、排序）。
pub fn collect_vars(flow: &Value) -> Vec<String> {
    let mut out = BTreeSet::new();
    walk_strings(flow, &mut |s| {
        for name in placeholders(s) {
            out.insert(name);
        }
    });
    out.into_iter().collect()
}

/// `--from-step N` 用：只收集第 N 步起（含 N）后续步骤里的 `${var}`。
/// 前面步骤的变量不该再要求用户传（恢复时那些步骤不会执行）。
pub fn collect_vars_from(flow: &Value, start: usize) -> Vec<String> {
    let steps = match flow.get("steps").and_then(Value::as_array) {
        Some(s) => s,
        None => return Vec::new(),
    };
    let mut out = BTreeSet::new();
    for step in steps.iter().skip(start.saturating_sub(1)) {
        walk_strings(step, &mut |s| {
            for name in placeholders(s) {
                out.insert(name);
            }
        });
    }
    out.into_iter().collect()
}

fn placeholders(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let bytes = text.as_bytes();
    let mut i = 0;
    while i + 2 < bytes.len() {
        if bytes[i] == b'$' && bytes[i + 1] == b'{' {
            if let Some(end) = text[i + 2..].find('}') {
                let name = &text[i + 2..i + 2 + end];
                if !name.is_empty()
                    && name
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
                {
                    out.push(name.to_string());
                }
                i = i + 2 + end + 1;
                continue;
            }
        }
        i += 1;
    }
    out
}

fn walk_strings(value: &Value, f: &mut impl FnMut(&str)) {
    match value {
        Value::String(s) => f(s),
        Value::Array(items) => items.iter().for_each(|v| walk_strings(v, f)),
        Value::Object(map) => map.values().for_each(|v| walk_strings(v, f)),
        _ => {}
    }
}

/// 把 `${name}` 替换成变量值；未知变量原样保留（调用方先做缺变量检查）。
pub fn render(value: &Value, vars: &std::collections::BTreeMap<String, String>) -> Value {
    match value {
        Value::String(s) => {
            let mut out = String::with_capacity(s.len());
            let mut rest = s.as_str();
            while let Some(pos) = rest.find("${") {
                out.push_str(&rest[..pos]);
                let after = &rest[pos + 2..];
                match after.find('}') {
                    Some(end) => {
                        let name = &after[..end];
                        if let Some(v) = vars.get(name) {
                            out.push_str(v);
                        } else {
                            out.push_str("${");
                            out.push_str(name);
                            out.push('}');
                        }
                        rest = &after[end + 1..];
                    }
                    None => {
                        out.push_str(&rest[pos..]);
                        rest = "";
                        break;
                    }
                }
            }
            out.push_str(rest);
            Value::String(out)
        }
        Value::Array(items) => Value::Array(items.iter().map(|v| render(v, vars)).collect()),
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(k, v)| (k.clone(), render(v, vars)))
                .collect(),
        ),
        other => other.clone(),
    }
}

/// 从 step 构造 `Op`（统一走 `Op` serde，消除手写字段映射漂移）：
/// `override_target` 优先，其次 `step.target`，再次 `step.targets[0]`。
pub fn op_from_step(step: &Value, override_target: Option<&str>) -> Result<crate::agent::cmd::Op> {
    use crate::agent::cmd::Op;
    let mut obj = step
        .as_object()
        .cloned()
        .ok_or_else(|| AbError::BadArg("流程步骤必须是 JSON 对象".to_string()))?;
    let raw_op = obj
        .get("op")
        .and_then(Value::as_str)
        .ok_or_else(|| AbError::BadArg("流程步骤缺少 op".to_string()))?
        .to_string();
    let op_name = match raw_op.as_str() {
        "wait_for" => "wait-for",
        "cdp_raw" => "cdp-raw",
        other => other,
    };
    obj.insert("op".to_string(), Value::String(op_name.to_string()));

    let fallback_target = obj
        .get("targets")
        .and_then(Value::as_array)
        .and_then(|a| a.first())
        .and_then(Value::as_str)
        .map(str::to_string);
    obj.remove("targets");

    if let Some(t) = override_target {
        obj.insert("target".to_string(), Value::String(t.to_string()));
    } else if obj.get("target").and_then(Value::as_str).is_none() {
        if let Some(t) = fallback_target {
            obj.insert("target".to_string(), Value::String(t));
        }
    }

    // 去掉 null 键让 `#[serde(default)]` 生效（保留 cdp-raw 的 params 原样）。
    obj.retain(|k, v| !v.is_null() || (op_name == "cdp-raw" && k == "params"));

    // 兼容老 flow 里 type 省略 text 的清空写法。
    if op_name == "type" && !obj.contains_key("text") {
        obj.insert("text".to_string(), Value::String(String::new()));
    }

    // 断言步骤的必填语义校验（保留 validate 阶段明确退出码 2）。
    if op_name == "assert-text" {
        let ok = obj
            .get("text")
            .and_then(Value::as_str)
            .is_some_and(|t| !t.is_empty());
        if !ok {
            return Err(AbError::BadArg(
                "步骤 `assert-text` 缺少非空 text".to_string(),
            ));
        }
    } else if op_name == "assert-url" {
        // 剥掉空串，避免 `{"contains":"example.com","regex":""}` 触发 `new RegExp("")` 永真。
        if obj.get("contains").and_then(Value::as_str) == Some("") {
            obj.remove("contains");
        }
        if obj.get("regex").and_then(Value::as_str) == Some("") {
            obj.remove("regex");
        }
        let has_c = obj
            .get("contains")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.is_empty());
        let has_r = obj
            .get("regex")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.is_empty());
        if !has_c && !has_r {
            return Err(AbError::BadArg(
                "步骤 `assert-url` 需要非空的 contains 或 regex".to_string(),
            ));
        }
    }

    serde_json::from_value::<Op>(Value::Object(obj))
        .map_err(|e| AbError::BadArg(format!("流程步骤 `{raw_op}` 解析失败: {e}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::cmd::{AssertMode, Op, SelectorState};

    #[test]
    fn load_from_str_accepts_flow_and_raw_op_array() {
        let flow = load_from_str(r#"[{"op":"open","url":"https://example.com"},{"op":"back"}]"#)
            .expect("raw array should wrap into flow");
        assert_eq!(flow["version"], json!(FORMAT_VERSION));
        assert_eq!(flow["steps"].as_array().unwrap().len(), 2);

        let wrapped = load_from_str(r#"{"version":1,"steps":[{"op":"reload"}]}"#)
            .expect("standard flow should validate");
        assert_eq!(wrapped["steps"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn op_from_step_normalizes_aliases_targets_and_validates_asserts() {
        let op = op_from_step(
            &json!({"op":"click","targets":["#save","text=Save"],"diff":null}),
            None,
        )
        .unwrap();
        assert!(matches!(op, Op::Click { ref target, diff: false, .. } if target == "#save"));

        let ov = op_from_step(&json!({"op":"click","targets":["#a","#b"]}), Some("#b")).unwrap();
        assert!(matches!(ov, Op::Click { ref target, .. } if target == "#b"));

        let wf = op_from_step(&json!({"op":"wait_for","fn":"1===1"}), None).unwrap();
        assert!(matches!(
            wf,
            Op::WaitFor {
                ref fn_expr,
                timeout_ms: 10_000,
                ..
            } if fn_expr.as_deref() == Some("1===1")
        ));

        let at = op_from_step(
            &json!({"op":"assert-text","text":"Hi","mode":"exact"}),
            None,
        )
        .unwrap();
        assert!(matches!(
            at,
            Op::AssertText {
                mode: AssertMode::Exact,
                ..
            }
        ));
        let asel = op_from_step(
            &json!({"op":"assert-selector","targets":["#x"],"state":"visible"}),
            None,
        )
        .unwrap();
        assert!(matches!(
            asel,
            Op::AssertSelector {
                ref target,
                state: SelectorState::Visible,
                ..
            } if target == "#x"
        ));

        assert!(op_from_step(&json!({"op":"assert-text","text":""}), None).is_err());
        assert!(
            op_from_step(&json!({"op":"assert-text","text":"x","mode":"fuzzy"}), None).is_err()
        );
        assert!(op_from_step(&json!({"op":"assert-url"}), None).is_err());
        let au = op_from_step(
            &json!({"op":"assert-url","contains":"example.com","regex":""}),
            None,
        )
        .unwrap();
        assert!(matches!(
            au,
            Op::AssertUrl {
                contains: Some(ref c),
                regex: None,
                ..
            } if c == "example.com"
        ));
        assert!(op_from_step(
            &json!({"op":"assert-selector","target":"#a","state":"bogus"}),
            None
        )
        .is_err());
        assert!(op_from_step(&json!({"op":"bogus-op"}), None).is_err());
    }
}
