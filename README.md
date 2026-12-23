<div align="center">
  <img src="assets/reticle.svg" alt="reticle" width="88" height="88">
  <h1>reticle</h1>
  <p><strong>The browser an agent can aim.</strong></p>
  <p><sub>给 AI agent 的浏览器外壳 · CLI · MCP · GUI · MIT</sub></p>
</div>

---

`reticle` drives a Chrome / Edge kernel over CDP and turns the page into something an
agent can read: a compact snapshot with stable `ref` targets, isolated Spaces, and
safety gates. It does not implement its own renderer. Same core, three faces:
**CLI**, **MCP server**, and a **GUI shell** (live view, input forwarding, dangerous-action approval).

```text
L0 kernel    managed kernel: process, port, isolated user-data-dir, crash restart
L1 space     multiple Spaces: own profile / port / pid, no interference
L2 snapshot  injected script + ref table + compact text + diff
L3 action    click / hover / dblclick / drag / select / upload / type / press / scroll /
             dialog / fetch / wait_for / screenshot
L4 api       CLI · MCP (20 tools) · safety gates (allowlist / approval)
L5 gui       Tauri 2 window: live view, input forwarding, approval dialog
```

中文文档：[README.zh-CN.md](README.zh-CN.md) · 设计规范：[docs/DESIGN.md](docs/DESIGN.md)

## Install

### Windows installer (recommended)

Grab one of these from [Releases](https://github.com/yudian0707-bot/reticle/releases/latest):

| File | What it is |
|------|------------|
| `reticle-setup-0.4.0.exe` | **Full installer** (~282 MB) — bundles the Chromium 162 kernel; per-user install to `%LOCALAPPDATA%\Programs\reticle`, adds PATH, sets `RETICLE_KERNEL`, clean uninstall |
| `reticle-setup-0.4.0-lite.exe` | **Lite installer** (~5 MB) — `reticle.exe` only; uses the system Chrome/Edge |
| `reticle-win-x64.zip` | **Portable zip** (~399 MB) — no install; unzip and run `reticle.exe` |

> Zip users: if the bundled kernel fails with "Sandbox cannot access executable", run
> `kernel-permissions.cmd` once (grants the sandbox SID read access to `kernel\`).

The installers are built with Inno Setup 6 from [`installer/reticle.iss`](installer/reticle.iss)
(`powershell -File installer\build.ps1 [-Lite|-All]`).

**Code signing.** The release binaries are signed with a **self-signed** certificate
(`CN=reticle (self-signed)`, public half: `installer/reticle-codesign.cer`).
Because the root is not trusted by default, Windows still shows "unknown publisher"
click *More info → Run anyway*. To trust the signer once:

```powershell
certutil -user -addstore Root installer\reticle-codesign.cer
```

or right-click the `.cer` → Install Certificate → Current User → Trusted Root Certification Authorities.
Re-sign after rebuilding: `powershell -File installer\sign.ps1` (uses the cert from the store, or
`-Pfx your.pfx -PfxPass ...` for a CA-issued certificate).

### One command (PowerShell)

Downloads `reticle.exe` (~15 MB), adds it to PATH,
installs the agent skill, prints the MCP config:

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -c "irm https://github.com/yudian0707-bot/reticle/releases/latest/download/install.ps1 | iex"
```

Then wire it into an agent host — MCP (recommended) or plain CLI:

```bash
claude mcp add reticle -- reticle mcp --space work
codex mcp add  reticle -- reticle mcp --space work
```

or any MCP host JSON config:

```json
{"mcpServers":{"reticle":{"command":"reticle","args":["mcp","--space","work"]}}}
```

Want the bundled Chromium kernel too (no system Chrome needed)? Re-run the script with `-Full`
(downloads the ~399 MB portable zip and sets `RETICLE_KERNEL`).

Build from source (Rust 1.80+):

```bash
cargo build --release          # → target/release/reticle(.exe), reticle-gui(.exe)
```

Or grab the portable Windows x64 zip from the GitHub Releases page (comes with a bundled
Chromium kernel under `kernel\`; without it, reticle falls back to the system
Chrome, then Edge).

## Quick start

```bash
# open a page and print the structured snapshot
reticle --chrome "C:\Program Files\Google\Chrome\Application\chrome.exe" \
  --space work open https://example.com
reticle --space work snapshot --format text

# click a ref (refs come from snapshot; after navigation old refs are invalid)
reticle --space work click 1000

# locators: ref / CSS, plus text= (visible text) and xpath=
reticle --space work click "text=Sign in"
reticle --space work click "xpath=//button[@type='submit']"

# hover / dblclick / drag / select / upload / dialog / fetch
reticle --space work hover "text=Settings"
reticle --space work dblclick 1000
reticle --space work drag "#slider" "#target"
reticle --space work select 1002 "cn"            # by value or visible text
reticle --space work upload 1003 ./logo.png       # <input type=file>
reticle --space work dialog accept                # or dismiss
reticle --space work fetch /api/me --header "X-A: 1"   # --method/--body optional

# wait-for: selector / text / JS expression / URL substring (pick one)
reticle --space work wait-for --fn "!!document.querySelector('#list li')"
reticle --space work wait-for --url "/dashboard"

# batch: many ops in a single call (same Space, same CDP connection)
echo '[{"op":"open","url":"https://example.com"},
       {"op":"click","target":"text=Sign in"},
       {"op":"wait-for","selector":"h1","timeout_ms":5000},
       {"op":"title"}]' | reticle --space work --json script
reticle --space work script --file ops.json
```

`--space` is a global flag: every Space = one kernel process + one profile directory + one
debug port. The browser stays alive after the CLI exits and the next command reuses the
same tab. **Kernels run headless by default** (no window pops up — this tool is built for
agents); pass `--headful` (alias `--headed`) when you want a visible window for manual
takeover, e.g. `reticle --space work --headful open https://example.com`. The old
`--headless` flag is still accepted as a no-op for compatibility.

### TTL reaper (close idle kernels)

```bash
reticle space reap          # daemon; default TTL 600s (override: RETICLE_TTL_SECS)
reticle space reap --once   # one sweep and exit
reticle space list          # `idle` = seconds since last use
```

The reaper only reclaims **idle** Spaces — a Space in use holds its lock and is skipped.
Without it, idle kernels accumulate (~2.4 GB for 3 Spaces).

### MCP

```bash
reticle mcp --chrome "<chrome.exe>" --space work \
  --allow-domain example.com
```

stdio JSON-RPC, 20 tools: `open snapshot click type press scroll wait_for screenshot
evaluate tabs spaces cdp_raw hover dblclick drag select upload dialog fetch script`.
Failures set `isError=true` and carry `error / kind / exit_code` in the text payload.
`reticle mcp --list` prints the tool list; `--validate` jsonschema-checks every
schema. See [`docs/protocol.md`](docs/protocol.md) for the full contract.

Protocol **2026-07-28** (also speaks `2025-11-25` / `2024-11-05`): every tool carries
`annotations` + `outputSchema`, results carry `resultType` / `structuredContent`, and the
agent skill is exposed as `reticle://skill/SKILL.md`.

Streamable HTTP (single `POST /mcp`, no sessions):

```bash
reticle mcp --http --port 8788 --token <token>
curl -X POST http://127.0.0.1:8788/mcp -H 'Authorization: Bearer <token>' \
  -H 'MCP-Protocol-Version: 2026-07-28' -H 'Mcp-Method: tools/list' \
  -H 'content-type: application/json' -d '{"jsonrpc":"2.0","id":1,"method":"tools/list",...}'
```

### CLI at a glance

| Subcommand | What it does |
|------------|--------------|
| `serve [--port] [--token]` | persistent HTTP service (`/cmd/<op>` fast path) |
| `doctor` | environment self-check (kernel / data dir / GUI / reaper / Space) |
| `open <url>` `title` `url` | navigation and page info |
| `snapshot [--format] [--scope] [--diff]` | structured snapshot (with ref table) |
| `click` `hover` `dblclick` `type` `press` `scroll` | pointer / keyboard actions |
| `drag <from> <to>` `select <target> <value>` `upload <target> <file>...` | drag / select / upload |
| `dialog accept\|dismiss` | handle alert / confirm / prompt |
| `fetch <url> [--method] [--body] [--header]` | in-page `fetch()` (with cookies) |
| `wait-for [--selector\|--text\|--fn\|--url] [--timeout-ms]` | wait for a condition |
| `screenshot [-o path]` `evaluate <expr>` `tabs` `cdp-raw <method>` | screenshot / eval / tabs / raw CDP |
| `script [--file ops.json]` | run an array of ops in one call (stdin also works) |
| `connect <port\|url\|ws> [--pin-tab]` / `--auto-connect` | Attach to an already-running browser (`mode=attached`; global `--cdp <target>` auto-attaches before any command) |
| `space new\|list\|close\|reap` `spaces` `cookies probe\|import\|export\|list` | Spaces and login state |
| `mcp [--list] [--validate]` | MCP server (stdio) |

### Observe what happened (`--observe`)

Add the global `--observe` flag and every reply gains an `observe` object: network
failures, `console.*` output and uncaught page errors from that command.

```bash
reticle --space work --observe --json click "#submit"
# {…, "observe": {"net": {"count": 3, "failed": [{"url": "…/api/me", "status": 401}]},
#                 "console": [{"level": "error", "text": "…"}],
#                 "page_errors": ["Error: boom\n    at …"]}}
```

Off by default (no `observe` field, zero cost). See [`docs/protocol.md`](docs/protocol.md).

Observation is also kept per Space (last 1000 events) and can be queried later:

```bash
reticle --space work network --limit 20     # method / url / status / mime / ms
reticle --space work network --failed       # 4xx/5xx and connection failures
reticle --space work console --level error  # console output
reticle --space work errors                 # uncaught page errors
reticle --space work har -o out.har         # HAR 1.2 for Chrome DevTools
```

WebMCP (pages that register tools via `document.modelContext`):

```bash
reticle --space work --headless --chrome-arg=--enable-features=WebMCP open <url>
reticle --space work webmcp list                 # name / schema / origin
reticle --space work webmcp invoke add --args '{"a":1,"b":2}'
```

Cross-origin tools are refused unless `--allow-cross-origin`; `snapshot` appends a
`webmcp: N tool(s): …` line when the page exposes tools.

### GUI

```bash
reticle-gui --space=work --chrome="<chrome.exe>" --port=18100
```

Space list on the left, live page view (CDP screencast) in the middle, event log on the
right. Bottom input bar and the page view forward keyboard/mouse into the page. With
`--approve gui` (MCP: `"approve": "gui"`) dangerous actions pop an approval dialog:
the action runs only after a human clicks Approve; deny or a 60 s timeout returns exit
code 5. Closing the window does not kill the Space.

## Safety gates

- **Domain allowlist**: `--allow-domain` (repeatable) or `--allowlist <file>`. Unset means
  unrestricted. Subdomains are included automatically; `open` is checked first, and after
  every action the landing URL is verified (a click/JS redirect out of bounds is pulled
  back to `about:blank`).
- **Dangerous actions**: a control whose name contains
  `pay/purchase/buy/delete/remove/支付/付款/购买/下单/删除/移除`, or a form-submitting
  control whose name contains `submit/confirm/save/提交/确认/保存/发送`.
  Without `--approve` it is refused (exit 5); `--approve true` allows; `--approve gui`
  asks the GUI.

## Exit codes

| Code | Meaning |
|------|---------|
| 0 | success |
| 1 | generic error (IO / CDP / JSON) |
| 2 | bad arguments |
| 3 | kernel unavailable |
| 4 | element not found / wait_for timeout |
| 5 | refused by a safety gate (allowlist / unapproved dangerous action) |

## Persistent serve fast path

`reticle serve` is also a CLI fast path: each Space keeps a cached CDP connection in
the serve process, and a CLI call that finds the serve forwards to it (`/cmd/<name>`),
skipping the “spawn kernel → connect CDP → wait for settle” fixed cost.

- Discovery: `<data dir>\serve.json` (port / token / pid); a dead pid or a different data
  dir means “no serve”.
- Fallback: no serve / unreachable / bad response → direct path automatically;
  `--direct` (or `RETICLE_DIRECT=1`) forces direct.
- Consistency: both paths share `reticle_core::agent::cmd`, stdout is byte-identical.
- Lifetime: `space close` releases the Space connection; idle sessions expire after
  `RETICLE_SERVE_TTL_SECS` (default 300 s).

## Environment variables

| Variable | Purpose |
|----------|---------|
| `RETICLE_HOME` | data root (default `%LOCALAPPDATA%\reticle`) |
| `RETICLE_KERNEL` / `RETICLE_CHROME` | explicit kernel executable path |
| `RETICLE_TIMEOUT_SECS` | per-command timeout override |
| `RETICLE_DIRECT` | force the direct path (no serve) |
| `RETICLE_TTL_SECS` | TTL for `space reap` (default 600) |
| `RETICLE_SERVE_TTL_SECS` | idle session TTL inside serve (default 300) |

## Data directory

```
spaces\<name>.json      Space state (pid / port / ws_url / kernel version …)
spaces\<name>.lock      per-Space mutex (holder pid, stale-lock takeover)
reaper.heartbeat        reaper heartbeat (updated every 5 s; checked by doctor)
serve.json              serve discovery file (port / token / pid)
profiles\<name>\        kernel user-data-dir (login state lives here)
control\                GUI approval channel (req-*.json / ans-*.json)
logs\reticle.log  structured log (JSON Lines with --log-json)
```

## Repository layout

```
crates/reticle-core   kernel / cdp / space / snapshot / action / agent / cookie / control / stability / reaper
crates/reticle-api    axum HTTP service (/cmd/<op> fast path)
crates/reticle-cli    CLI `reticle` + MCP server
crates/reticle-gui    tauri 2 GUI shell (view / input / approval)
docs/            protocol contract & design notes
examples/        ready-to-run samples
reports/         real-machine acceptance notes (S1 … S8, TTL)
scripts/         acceptance & deployment helpers
skills/          agent Skill definition
```

## Docs

- [`docs/protocol.md`](docs/protocol.md) — tool contract: CLI + MCP + exit codes + approval semantics
- [`docs/compare-ego-lite.md`](docs/compare-ego-lite.md) — comparison with ego(lite)
- [`docs/ROADMAP.md`](docs/ROADMAP.md) — update / upgrade plan (0.4.0, 0.5.0, watchlist, release gate)
- [`docs/MAINTENANCE.md`](docs/MAINTENANCE.md) — maintenance & repair runbook (daily/monthly/quarterly)
- [`docs/build-chromium.md`](docs/build-chromium.md) — how the bundled Chromium kernel is built
- [`CHANGELOG.md`](CHANGELOG.md)

## License

MIT — see [LICENSE](LICENSE).
The bundled Chromium kernel is BSD-3-Clause (Chromium Authors) — see
[THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md) and `licenses/Chromium-LICENSE.txt`.
