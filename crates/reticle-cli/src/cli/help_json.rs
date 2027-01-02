//! `--help-json`：基于 clap `CommandFactory` 实时导出机器可读 CLI 结构（0.11.0）。

use clap::CommandFactory;
use serde_json::{json, Value};
use std::collections::HashSet;
use std::ffi::OsString;

use super::Cli;

/// 如果 argv（`--` 之前）包含 `--help-json`，打印 JSON 帮助（或子命令错误）并返回 `Some(exit_code)`。
pub(crate) fn maybe_emit_help_json(argv: &[OsString]) -> Option<u8> {
    let root = Cli::command();
    let mut found = false;
    for raw in argv.iter().skip(1) {
        let s = raw.to_string_lossy();
        if s == "--" {
            break;
        }
        if s == "--help-json" {
            found = true;
            break;
        }
    }
    if !found {
        return None;
    }

    match resolve_subcommand_path(&root, argv) {
        Ok(path) => {
            let mut cur = &root;
            for seg in &path {
                match cur.find_subcommand(seg) {
                    Some(sub) => cur = sub,
                    None => {
                        let body = json!({
                            "ok": false,
                            "error": format!("未知子命令: {seg}"),
                            "kind": "bad_arg",
                            "code": "bad_arg",
                            "exit_code": 2,
                        });
                        println!("{}", serde_json::to_string(&body).unwrap_or_default());
                        return Some(2);
                    }
                }
            }
            let body = json!({
                "ok": true,
                "command": serialize_cmd(cur, true),
            });
            println!("{}", serde_json::to_string(&body).unwrap_or_default());
            Some(0)
        }
        Err(msg) => {
            let body = json!({
                "ok": false,
                "error": msg,
                "kind": "bad_arg",
                "code": "bad_arg",
                "exit_code": 2,
            });
            println!("{}", serde_json::to_string(&body).unwrap_or_default());
            Some(2)
        }
    }
}

/// 剥离带值全局参数（如 `--space foo` / `--engine obscura`）后收集真实子命令路径。
fn resolve_subcommand_path(root: &clap::Command, argv: &[OsString]) -> Result<Vec<String>, String> {
    let mut takes_val_long: HashSet<String> = HashSet::new();
    let mut takes_val_short: HashSet<char> = HashSet::new();
    for arg in root.get_arguments() {
        if arg.get_action().takes_values() {
            if let Some(l) = arg.get_long() {
                takes_val_long.insert(format!("--{l}"));
            }
            if let Some(s) = arg.get_short() {
                takes_val_short.insert(s);
            }
        }
    }

    let mut path = Vec::new();
    let mut i = 1usize;
    while i < argv.len() {
        let s = argv[i].to_string_lossy();
        if s == "--" {
            break;
        }
        if s == "--help-json" {
            i += 1;
            continue;
        }
        if s.starts_with("--") {
            if !s.contains('=') && takes_val_long.contains(s.as_ref()) {
                // `--approve` 支持 0..=1 值：下一项若是 true/false/gui 才吞掉，否则留给子命令解析。
                if s == "--approve" {
                    if let Some(next) = argv.get(i + 1) {
                        let nv = next.to_string_lossy();
                        if nv.eq_ignore_ascii_case("true")
                            || nv.eq_ignore_ascii_case("false")
                            || nv.eq_ignore_ascii_case("gui")
                        {
                            i += 2;
                            continue;
                        }
                    }
                    i += 1;
                    continue;
                }
                i += 2;
                continue;
            }
            i += 1;
            continue;
        }
        if s.starts_with('-') && s.len() == 2 {
            let ch = s.chars().nth(1).unwrap_or(' ');
            if takes_val_short.contains(&ch) {
                i += 2;
                continue;
            }
            i += 1;
            continue;
        }
        if s.starts_with('-') {
            i += 1;
            continue;
        }
        path.push(s.into_owned());
        i += 1;
    }
    Ok(path)
}

fn serialize_cmd(cmd: &clap::Command, include_version: bool) -> Value {
    let args: Vec<Value> = cmd
        .get_arguments()
        .filter(|a| !a.is_hide_set() && a.get_id() != "help" && a.get_id() != "version")
        .map(|a| {
            let defaults: Vec<String> = a
                .get_default_values()
                .iter()
                .map(|v| v.to_string_lossy().into_owned())
                .collect();
            let values: Vec<String> = a
                .get_value_names()
                .map(|ns| ns.iter().map(|n| n.as_str().to_string()).collect())
                .unwrap_or_default();
            json!({
                "id": a.get_id().as_str(),
                "long": a.get_long(),
                "short": a.get_short().map(|c| c.to_string()),
                "positional": a.is_positional(),
                "required": a.is_required_set(),
                "global": a.is_global_set(),
                "heading": a.get_help_heading(),
                "value_names": values,
                "defaults": defaults,
                "help": a.get_help().map(|h| h.to_string()),
            })
        })
        .collect();

    let subcommands: Vec<Value> = cmd
        .get_subcommands()
        .filter(|s| !s.is_hide_set() && s.get_name() != "help")
        .map(|s| serialize_cmd(s, false))
        .collect();

    let mut obj = serde_json::Map::new();
    obj.insert("name".to_string(), json!(cmd.get_name()));
    if include_version {
        if let Some(v) = cmd.get_version() {
            obj.insert("version".to_string(), json!(v));
        }
    }
    if let Some(about) = cmd.get_about() {
        obj.insert("about".to_string(), json!(about.to_string()));
    }
    obj.insert("args".to_string(), Value::Array(args));
    if !subcommands.is_empty() {
        obj.insert("subcommands".to_string(), Value::Array(subcommands));
    }
    Value::Object(obj)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn os(items: &[&str]) -> Vec<OsString> {
        items.iter().copied().map(OsString::from).collect()
    }

    #[test]
    fn skips_value_taking_global_flags_before_subcommand() {
        let root = Cli::command();
        assert_eq!(
            resolve_subcommand_path(
                &root,
                &os(&["reticle", "--space", "foo", "snapshot", "--help-json"])
            )
            .unwrap(),
            vec!["snapshot"]
        );
        assert_eq!(
            resolve_subcommand_path(
                &root,
                &os(&["reticle", "--space", "open", "snapshot", "--help-json"])
            )
            .unwrap(),
            vec!["snapshot"]
        );
        assert_eq!(
            resolve_subcommand_path(
                &root,
                &os(&["reticle", "--approve", "click", "--help-json"])
            )
            .unwrap(),
            vec!["click"]
        );
        assert_eq!(
            resolve_subcommand_path(
                &root,
                &os(&["reticle", "--approve", "true", "click", "--help-json"])
            )
            .unwrap(),
            vec!["click"]
        );
    }
}
