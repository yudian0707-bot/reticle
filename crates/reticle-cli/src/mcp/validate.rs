//! MCP 工具表校验（从 mcp/schema.rs 拆出，保持 schema.rs ≤ 600 行）。
//!
//! 生产二进制走零依赖结构校验（不含 `jsonschema` crate）；
//! 完整 Draft 2020-12 校验保留在 `#[cfg(test)] mod jsonschema_tests`（dev-dependency）。

use super::*;

fn structural_errors(tool: &Value) -> Vec<String> {
    let mut errs: Vec<String> = Vec::new();
    let name = tool["name"].as_str().unwrap_or("");
    if name.is_empty() {
        errs.push("name 缺失".to_string());
    }
    match tool["description"].as_str() {
        Some(d) if !d.trim().is_empty() => {}
        _ => errs.push(format!("{name}: description 为空")),
    }
    let schema = &tool["inputSchema"];
    if schema["type"].as_str() != Some("object") {
        errs.push(format!("{name}: inputSchema.type 必须是 \"object\""));
    }
    let props = schema.get("properties").and_then(Value::as_object);
    if schema.get("properties").is_some() && props.is_none() {
        errs.push(format!("{name}: properties 不是对象"));
    }
    if let Some(req) = schema.get("required") {
        match req.as_array() {
            Some(arr) => {
                for r in arr {
                    let key = r.as_str().unwrap_or("");
                    if key.is_empty() || !props.map(|p| p.contains_key(key)).unwrap_or(false) {
                        errs.push(format!("{name}: required 里的 {key:?} 不在 properties 中"));
                    }
                }
            }
            None => errs.push(format!("{name}: required 不是数组")),
        }
    }
    if let Some(ap) = schema.get("additionalProperties") {
        if !ap.is_boolean() {
            errs.push(format!("{name}: additionalProperties 应为布尔"));
        }
    }
    if !tool["outputSchema"].is_object() {
        errs.push(format!("{name}: outputSchema 缺失或不是对象"));
    }
    match tool["annotations"].as_object() {
        Some(a) => {
            for k in [
                "readOnlyHint",
                "destructiveHint",
                "idempotentHint",
                "openWorldHint",
            ] {
                match a.get(k) {
                    Some(v) if v.is_boolean() => {}
                    Some(_) => errs.push(format!("{name}: annotations.{k} 必须为布尔")),
                    None => errs.push(format!("{name}: annotations 缺 {k}")),
                }
            }
        }
        None => errs.push(format!("{name}: annotations 缺失")),
    }
    errs
}

/// `mcp --validate`：结构校验每个工具的 inputSchema（无 jsonschema 依赖），并核对 4 档位清单。
pub fn validate_tools() -> Result<u8> {
    let mut failures = 0usize;
    let extra_fixtures = if crate::mcp_mrtr::fixtures_enabled() {
        crate::mcp_mrtr::fixture_tools().len()
    } else {
        0
    };
    let tiers = [
        (
            ToolsTier::Minimal,
            false,
            MINIMAL_TOOL_NAMES.len() + extra_fixtures,
        ),
        (
            ToolsTier::Slim,
            false,
            SLIM_TOOL_NAMES.len() + extra_fixtures,
        ),
        (ToolsTier::Core, false, TOOL_NAMES.len() + extra_fixtures),
        (
            ToolsTier::Full,
            false,
            TOOL_NAMES.len() + FULL_TOOL_NAMES.len() + extra_fixtures,
        ),
        (
            ToolsTier::Full,
            true,
            TOOL_NAMES.len() + FULL_TOOL_NAMES.len() + 1 + extra_fixtures,
        ),
    ];
    for (tier, attach, want) in tiers {
        let opts = McpOptions {
            tools: tier,
            allow_attach: attach,
        };
        let names = tool_names(&opts);
        if names.len() != want {
            eprintln!(
                "[FAIL] tools={} allow_attach={attach}: 工具数量 {} != {want}",
                tier.as_str(),
                names.len()
            );
            failures += 1;
        } else {
            println!(
                "[PASS] tools={} allow_attach={attach}: {want} 个工具",
                tier.as_str()
            );
        }
    }
    let mut all_tools = tools(&McpOptions {
        tools: ToolsTier::Full,
        allow_attach: true,
    });
    // 追加 minimal 档独有的 `run` 工具，确保全部 28 个工具都经过结构校验。
    for t in tools(&McpOptions {
        tools: ToolsTier::Minimal,
        allow_attach: false,
    }) {
        if let Some(n) = t["name"].as_str() {
            if !all_tools.iter().any(|x| x["name"] == n) {
                all_tools.push(t);
            }
        }
    }
    let mut seen: std::collections::HashSet<&str> = std::collections::HashSet::new();
    for expected in TOOL_NAMES {
        if !all_tools.iter().any(|t| t["name"] == expected) {
            eprintln!("缺少工具: {expected}");
            failures += 1;
        }
    }
    for tool in &all_tools {
        let name = tool["name"].as_str().unwrap_or("?");
        if !seen.insert(name) {
            failures += 1;
            println!("[FAIL] {name}: 工具名重复");
            continue;
        }
        let errs = structural_errors(tool);
        if errs.is_empty() {
            println!("[PASS] {name}: schema 合法（结构校验）");
        } else {
            failures += 1;
            println!("[FAIL] {name}: {}", errs.join("；"));
        }
    }
    if failures == 0 {
        println!(
            "结果: {}/{} 工具 schema 通过结构校验",
            all_tools.len(),
            all_tools.len()
        );
        Ok(0)
    } else {
        println!("结果: {failures} 处失败");
        Ok(1)
    }
}

#[cfg(test)]
mod jsonschema_tests {
    use super::*;

    /// 完整 Draft 2020-12 校验（仅测试构建；生产二进制不含 jsonschema）。
    #[test]
    fn all_tools_compile_as_draft_2020_12_in_every_tier() {
        let cases = [
            (ToolsTier::Minimal, false),
            (ToolsTier::Slim, false),
            (ToolsTier::Core, false),
            (ToolsTier::Full, false),
            (ToolsTier::Full, true),
        ];
        for (tier, attach) in cases {
            let list = tools(&McpOptions {
                tools: tier,
                allow_attach: attach,
            });
            for t in &list {
                let name = t["name"].as_str().unwrap_or("?");
                jsonschema::validator_for(&t["inputSchema"]).unwrap_or_else(|e| {
                    panic!("{name} 的 inputSchema 不是合法 Draft 2020-12: {e}")
                });
            }
        }
    }
}
