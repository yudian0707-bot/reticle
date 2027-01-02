//! `reticle skills get|install`：版本锁定的内置 Skill 与多端 Harness 一键安装（0.11.0 Wave 3）。

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::json;
use sha2::{Digest, Sha256};

use super::*;

/// 编译期嵌入仓库 `skills/reticle/SKILL.md`，确保与二进制版本 100% 同步。
pub(crate) const SKILL_CORE: &str = include_str!("../../../../skills/reticle/SKILL.md");

const SKILL_MCP_REF: &str = r#"# reticle MCP Reference (Version-Locked)

## Tool Tiers (`reticle mcp --tools <tier>`)
- `slim` (default, 12 tools, ~6.9k chars, -66% token tax): `open`, `snapshot`, `read`, `click` (`action: click|dblclick|hover`), `type` (`submit: true`), `press`, `scroll`, `wait_for`, `screenshot`, `evaluate`, `tab`, `script`.
- `minimal` (3 tools, ~2.0k chars, -90% token tax): `run` (single `op` or batch `ops`), `snapshot`, `read`.
- `core` (20 tools): classic 0.5 set.
- `full` (26 tools): classic 20 + `tab`, `observe_query`, `webmcp`, `highlight`, `read`, `emulate`.
- `--allow-attach`: adds `connect` (attaches to existing user Chrome/Edge without killing it).

## Quick Config (stdio)
```json
{
  "mcpServers": {
    "reticle": {
      "command": "reticle",
      "args": ["mcp", "--tools", "slim"]
    }
  }
}
```

## Streamable HTTP (MCP 2026-07-28)
```bash
reticle mcp --http --port 8788 --token <secret> --tools slim
```
- `POST /mcp` requires `Authorization: Bearer <secret>` + `MCP-Protocol-Version: 2026-07-28` + `Mcp-Method`.
- Supports `server/discover`, `tools/list`, `tools/call`, `resources/read`, `skills/list`, `skills/get` (SEP-2640), and MRTR `elicitation` approvals (SEP-2322).
"#;

const SKILL_FLOW_REF: &str = r##"# reticle Flow & Verification Reference (Version-Locked)

## Record & Replay
```bash
reticle --space work --record login.flow.json open https://example.com
reticle --space work --record login.flow.json type "#q" "${query}" --submit
reticle flow validate login.flow.json
reticle flow inspect login.flow.json
reticle --space work flow run login.flow.json --var query=rust --report out.html
```

## Run Bare Op Arrays from Stdin
```bash
echo '[{"op":"open","url":"https://example.com"},{"op":"extract","kind":"meta"}]' \
  | reticle --space work --json flow run -
```

## Assertions & Diff Gate
```bash
reticle --space work assert text --text "Welcome"
reticle --space work assert url --contains "/dashboard"
reticle --space work assert selector "#ready" --state visible
reticle diff https://prod.example.com https://staging.example.com --mode visual --threshold 0.5 --fail-on-diff
```
"##;

pub(crate) fn skills_cmd(ctx: &Ctx, action: SkillsAction) -> Result<u8> {
    match action {
        SkillsAction::Get { topic } => skills_get(ctx, topic.as_deref().unwrap_or("core")),
        SkillsAction::Install {
            harness,
            global,
            dir,
        } => skills_install(ctx, &harness, global, dir.as_deref()),
    }
}

fn sha256_hex(text: &str) -> String {
    let digest = Sha256::digest(text.as_bytes());
    let mut out = String::with_capacity(64);
    for b in digest {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

fn skills_get(ctx: &Ctx, topic: &str) -> Result<u8> {
    let norm = topic.trim().to_ascii_lowercase();
    let owned: String;
    let content: &str = match norm.as_str() {
        "" | "core" => SKILL_CORE,
        "mcp" => SKILL_MCP_REF,
        "flow" => SKILL_FLOW_REF,
        "all" => {
            owned = format!("{SKILL_CORE}\n\n---\n\n{SKILL_MCP_REF}\n\n---\n\n{SKILL_FLOW_REF}");
            &owned
        }
        other => {
            return Err(AbError::BadArg(format!(
                "skills get 只支持 core | mcp | flow | all，收到: {other}"
            )))
        }
    };
    let hash = sha256_hex(content);
    if ctx.json {
        ctx.emit_json(&json!({
            "ok": true,
            "version": reticle_core::VERSION,
            "topic": norm,
            "sha256": hash,
            "bytes": content.len(),
            "content": content,
        }));
    } else {
        print!("{content}");
        if !content.ends_with('\n') {
            println!();
        }
    }
    Ok(0)
}

fn user_home_dir() -> Result<PathBuf> {
    #[cfg(windows)]
    let home = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME"));
    #[cfg(not(windows))]
    let home = std::env::var_os("HOME");
    home.map(PathBuf::from)
        .ok_or_else(|| AbError::Other("找不到用户主目录（HOME / USERPROFILE 未设置）".to_string()))
}

fn cursor_mdc_content() -> String {
    let body = SKILL_CORE
        .strip_prefix("---\r\n")
        .or_else(|| SKILL_CORE.strip_prefix("---\n"))
        .and_then(|rest| {
            rest.split_once("\r\n---\r\n")
                .or_else(|| rest.split_once("\n---\n"))
                .map(|(_, after)| after)
        })
        .unwrap_or(SKILL_CORE);
    format!(
        "---\ndescription: Use reticle (CLI/MCP) for real-browser automation, structured snapshots, extraction, and visual verification.\nalwaysApply: false\n---\n\n{body}"
    )
}

fn atomic_write_text(path: &Path, text: &str) -> Result<()> {
    static TMP_SEQ: AtomicU64 = AtomicU64::new(0);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| AbError::Other(format!("创建目录 {} 失败: {e}", parent.display())))?;
    }
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = path.with_extension(format!("tmp.{}.{seq}", std::process::id()));
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp)
        .map_err(|e| AbError::Other(format!("创建临时文件 {} 失败: {e}", tmp.display())))?;
    if let Err(e) = f.write_all(text.as_bytes()) {
        drop(f);
        let _ = std::fs::remove_file(&tmp);
        return Err(AbError::Other(format!(
            "写入临时文件 {} 失败: {e}",
            tmp.display()
        )));
    }
    drop(f);
    std::fs::rename(&tmp, path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        AbError::Other(format!("写入 {} 失败: {e}", path.display()))
    })
}

fn skills_install(
    ctx: &Ctx,
    harness: &str,
    global: bool,
    dir_override: Option<&Path>,
) -> Result<u8> {
    if global && dir_override.is_some() {
        return Err(AbError::BadArg(
            "skills install 的 --global 与 --dir 不能同时指定".to_string(),
        ));
    }
    let h = harness.trim().to_ascii_lowercase();
    let targets: Vec<&str> = match h.as_str() {
        "claude" | "codex" | "cursor" | "agents" => vec![h.as_str()],
        "all" => vec!["claude", "codex", "cursor", "agents"],
        other => {
            return Err(AbError::BadArg(format!(
                "--harness 只支持 claude | codex | cursor | agents | all，收到: {other}"
            )))
        }
    };
    let base = match dir_override {
        Some(d) => d.to_path_buf(),
        None if global => user_home_dir()?,
        None => {
            std::env::current_dir().map_err(|e| AbError::Other(format!("获取当前目录失败: {e}")))?
        }
    };

    let mut installed = Vec::new();
    for name in targets {
        let (path, content) = match name {
            "claude" => (
                base.join(".claude")
                    .join("skills")
                    .join("reticle")
                    .join("SKILL.md"),
                SKILL_CORE.to_string(),
            ),
            "codex" => (
                base.join(".codex")
                    .join("skills")
                    .join("reticle")
                    .join("SKILL.md"),
                SKILL_CORE.to_string(),
            ),
            "agents" => (
                base.join(".agents")
                    .join("skills")
                    .join("reticle")
                    .join("SKILL.md"),
                SKILL_CORE.to_string(),
            ),
            "cursor" => (
                base.join(".cursor").join("rules").join("reticle.mdc"),
                cursor_mdc_content(),
            ),
            _ => unreachable!(),
        };
        atomic_write_text(&path, &content)?;
        installed.push(json!({
            "harness": name,
            "path": path.display().to_string(),
            "bytes": content.len(),
            "sha256": sha256_hex(&content),
        }));
    }

    if ctx.json {
        ctx.emit_json(&json!({
            "ok": true,
            "version": reticle_core::VERSION,
            "global": global,
            "count": installed.len(),
            "installed": installed,
        }));
    } else {
        println!(
            "已安装 reticle {} Skill（{} 个 harness）：",
            reticle_core::VERSION,
            installed.len()
        );
        for item in &installed {
            println!(
                "  {:<8} {}",
                item["harness"].as_str().unwrap_or(""),
                item["path"].as_str().unwrap_or("")
            );
        }
    }
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cursor_mdc_replaces_frontmatter_cleanly() {
        let mdc = cursor_mdc_content();
        assert!(mdc.starts_with("---\ndescription:"));
        assert!(mdc.contains("# reticle"));
    }
}
