# Examples

| File | What it shows |
|------|---------------|
| `01-open-snapshot.sh` | open a page, print title + compact snapshot (CLI, bash) |
| `02-form-fill.ops.json` | fill a form and read the result in one `script` call (6 ops, 1 round-trip) |
| `03-mcp-config.json` | wiring agent-browser as an MCP server (Claude Code / Cursor style config) |

## Run them

From the repository root, after `cargo build --release` (put `target/release` on PATH, or
set `AGENT_BROWSER_BIN`):

```bash
bash examples/01-open-snapshot.sh https://example.com

agent-browser --space demo script --file examples/02-form-fill.ops.json
```

For the MCP config, copy `03-mcp-config.json`'s `mcpServers` entry into your client's MCP
config file (Claude Code: `.mcp.json`; Cursor: `~/.cursor/mcp.json`) and adjust
`command` to the absolute path of `agent-browser.exe` if it is not on PATH.

> Windows note: when not using `--chrome`, agent-browser picks the system Chrome, then
> Edge. With the portable zip, pass `--chrome <zip>\kernel\chrome.exe` (or set
> `AGENT_BROWSER_KERNEL`).
