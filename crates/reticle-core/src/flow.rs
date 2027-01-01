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

/// 读流程文件。
pub fn load(path: &Path) -> Result<Value> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| AbError::BadArg(format!("读不了流程文件 {}: {e}", path.display())))?;
    let value: Value = serde_json::from_str(&text)
        .map_err(|e| AbError::BadArg(format!("流程文件不是合法 JSON: {e}")))?;
    validate(&value)?;
    Ok(value)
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

/// 追加一步（load-modify-save；文件不存在就新建）。
pub fn append_step(path: &Path, step: Value) -> Result<()> {
    let mut flow = if path.is_file() {
        load(path)?
    } else {
        new_flow()
    };
    if let Some(steps) = flow.get_mut("steps").and_then(Value::as_array_mut) {
        steps.push(step);
    }
    let text = serde_json::to_string_pretty(&flow)?
        + "
";
    atomic_write(path, &text)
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

/// 从 step 构造 `Op`：`target` 为空时用 `targets[0]`；给 `override_target` 时用它（降级重试）。
pub fn op_from_step(step: &Value, override_target: Option<&str>) -> Result<crate::agent::cmd::Op> {
    use crate::agent::cmd::{AssertMode, EmulateArgs, Op, SelectorState};
    let op = step.get("op").and_then(Value::as_str).unwrap_or("");
    let target = override_target
        .map(str::to_string)
        .or_else(|| {
            step.get("target")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .or_else(|| {
            step.get("targets")
                .and_then(Value::as_array)
                .and_then(|a| a.first())
                .and_then(Value::as_str)
                .map(str::to_string)
        });
    let need_target =
        |t: Option<String>| t.ok_or_else(|| AbError::BadArg(format!("步骤 `{op}` 缺少 target(s)")));
    let diff = step.get("diff").and_then(Value::as_bool).unwrap_or(false);
    let value = match op {
        "open" => Op::Open {
            url: step
                .get("url")
                .and_then(Value::as_str)
                .ok_or_else(|| AbError::BadArg("步骤 `open` 缺少 url".to_string()))?
                .to_string(),
            block_trackers: step
                .get("block_trackers")
                .and_then(Value::as_bool)
                .unwrap_or(false),
        },
        "back" => Op::Back,
        "forward" => Op::Forward,
        "reload" => Op::Reload,
        "pdf" => Op::Pdf {
            out: step
                .get("out")
                .and_then(Value::as_str)
                .ok_or_else(|| AbError::BadArg("步骤 `pdf` 缺少 out".to_string()))?
                .to_string(),
            landscape: step
                .get("landscape")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            no_background: step
                .get("no_background")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            scale: step.get("scale").and_then(Value::as_f64),
        },
        "read" => Op::Read {
            root: step.get("root").and_then(Value::as_str).map(str::to_string),
            max_chars: step
                .get("max_chars")
                .and_then(Value::as_u64)
                .map(|v| v as u32),
        },
        "click" => Op::Click {
            target: need_target(target)?,
            diff,
            delta: false,
        },
        "dblclick" => Op::DblClick {
            target: need_target(target)?,
            diff,
            delta: false,
        },
        "hover" => Op::Hover {
            target: need_target(target)?,
            diff,
        },
        "type" => Op::Type {
            target: need_target(target)?,
            text: step
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            diff,
            delta: false,
        },
        "press" => Op::Press {
            key: step
                .get("key")
                .and_then(Value::as_str)
                .ok_or_else(|| AbError::BadArg("步骤 `press` 缺少 key".to_string()))?
                .to_string(),
            diff,
            delta: false,
        },
        "scroll" => Op::Scroll {
            direction: step
                .get("direction")
                .and_then(Value::as_str)
                .unwrap_or("down")
                .to_string(),
            diff,
        },
        "select" => Op::Select {
            target: need_target(target)?,
            value: step
                .get("value")
                .and_then(Value::as_str)
                .ok_or_else(|| AbError::BadArg("步骤 `select` 缺少 value".to_string()))?
                .to_string(),
            diff,
            delta: false,
        },
        "wait_for" => Op::WaitFor {
            selector: step
                .get("selector")
                .and_then(Value::as_str)
                .map(str::to_string),
            text: step.get("text").and_then(Value::as_str).map(str::to_string),
            fn_expr: step.get("fn").and_then(Value::as_str).map(str::to_string),
            url: step.get("url").and_then(Value::as_str).map(str::to_string),
            timeout_ms: step
                .get("timeout_ms")
                .and_then(Value::as_u64)
                .unwrap_or(10_000),
        },
        "upload" => Op::Upload {
            target: need_target(target)?,
            files: step
                .get("files")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default(),
            diff,
        },
        "emulate" => Op::Emulate(EmulateArgs {
            device: step
                .get("device")
                .and_then(Value::as_str)
                .map(str::to_string),
            viewport: step
                .get("viewport")
                .and_then(Value::as_str)
                .map(str::to_string),
            dpr: step.get("dpr").and_then(Value::as_f64),
            color_scheme: step
                .get("color_scheme")
                .and_then(Value::as_str)
                .map(str::to_string),
            reduced_motion: step
                .get("reduced_motion")
                .and_then(Value::as_str)
                .map(str::to_string),
            ua: step.get("ua").and_then(Value::as_str).map(str::to_string),
            touch: step.get("touch").and_then(Value::as_bool).unwrap_or(false),
            reset: step.get("reset").and_then(Value::as_bool).unwrap_or(false),
        }),
        "links" => Op::Links {
            root: step.get("root").and_then(Value::as_str).map(str::to_string),
            same_origin: step
                .get("same_origin")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            limit: step.get("limit").and_then(Value::as_u64).map(|v| v as u32),
        },
        "evaluate" => Op::Evaluate {
            expression: step
                .get("expression")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
        },
        "screenshot" => Op::Screenshot {
            out: step.get("out").and_then(Value::as_str).map(str::to_string),
            annotate: step
                .get("annotate")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            target: step
                .get("target")
                .and_then(Value::as_str)
                .map(str::to_string),
        },
        "tab" => Op::Tab {
            action: step
                .get("action")
                .and_then(Value::as_str)
                .unwrap_or("list")
                .to_string(),
            target: step
                .get("target")
                .and_then(Value::as_str)
                .map(str::to_string),
            url: step.get("url").and_then(Value::as_str).map(str::to_string),
        },
        "assert-text" => {
            let text = step
                .get("text")
                .and_then(Value::as_str)
                .filter(|t| !t.is_empty())
                .ok_or_else(|| AbError::BadArg("步骤 `assert-text` 缺少非空 text".to_string()))?
                .to_string();
            let mode_raw = step
                .get("mode")
                .and_then(Value::as_str)
                .unwrap_or("contains");
            let mode = match mode_raw {
                "contains" => AssertMode::Contains,
                "exact" => AssertMode::Exact,
                other => {
                    return Err(AbError::BadArg(format!(
                        "步骤 `assert-text` mode 只支持 contains|exact，收到: {other}"
                    )))
                }
            };
            Op::AssertText {
                target: target.clone(),
                text,
                mode,
                negate: step.get("negate").and_then(Value::as_bool).unwrap_or(false),
            }
        }
        "assert-url" => {
            let contains = step
                .get("contains")
                .and_then(Value::as_str)
                .filter(|v| !v.is_empty())
                .map(str::to_string);
            let regex = step
                .get("regex")
                .and_then(Value::as_str)
                .filter(|v| !v.is_empty())
                .map(str::to_string);
            if contains.is_none() && regex.is_none() {
                return Err(AbError::BadArg(
                    "步骤 `assert-url` 需要非空的 contains 或 regex".to_string(),
                ));
            }
            Op::AssertUrl {
                contains,
                regex,
                negate: step.get("negate").and_then(Value::as_bool).unwrap_or(false),
            }
        }
        "assert-selector" => {
            let state_raw = step
                .get("state")
                .and_then(Value::as_str)
                .unwrap_or("exists");
            let state = match state_raw {
                "exists" => SelectorState::Exists,
                "visible" => SelectorState::Visible,
                "count" => SelectorState::Count,
                other => {
                    return Err(AbError::BadArg(format!(
                        "步骤 `assert-selector` state 只支持 exists|visible|count，收到: {other}"
                    )))
                }
            };
            Op::AssertSelector {
                target: need_target(target)?,
                state,
                count: step.get("count").and_then(Value::as_u64),
                negate: step.get("negate").and_then(Value::as_bool).unwrap_or(false),
            }
        }
        other => return Err(AbError::BadArg(format!("流程里不支持的步骤 op: {other}"))),
    };
    Ok(value)
}
