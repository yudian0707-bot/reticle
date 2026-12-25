<div align="center">
  <img src="assets/banner.svg" alt="reticle — the browser an agent can aim" width="100%">
</div>

<p align="center">
  <a href="https://github.com/yudian0707-bot/reticle/actions/workflows/ci.yml"><img alt="CI" src="https://github.com/yudian0707-bot/reticle/actions/workflows/ci.yml/badge.svg"></a>
  <a href="https://github.com/yudian0707-bot/reticle/releases/latest"><img alt="latest release" src="https://img.shields.io/github/v/release/yudian0707-bot/reticle?color=D7A052&label=release"></a>
  <a href="LICENSE"><img alt="license" src="https://img.shields.io/github/license/yudian0707-bot/reticle?color=3B4148"></a>
  <img alt="platform" src="https://img.shields.io/badge/platform-Windows%20x64-3B4148">
  <img alt="rust" src="https://img.shields.io/badge/rust-1.80%2B-3B4148">
</p>

<p align="center">
  <a href="README.zh-CN.md">中文</a> ·
  <a href="docs/protocol.md">Contract</a> ·
  <a href="docs/DESIGN.md">Design</a> ·
  <a href="CHANGELOG.md">Changelog</a> ·
  <a href="docs/ROADMAP.md">Roadmap</a>
</p>

**reticle** drives a real Chrome / Edge kernel over CDP and hands the page to an agent as a compact, stable snapshot with `ref` targets — the page stays unaware, the dangerous clicks stay gated, and every Space stays isolated.

## Why reticle

- **Real browser, real fingerprints.** Drives the Chrome / Edge you already have, or the bundled Chromium 162 kernel. No synthetic renderer.
- **A snapshot an LLM can read.** The page becomes a compact text tree with stable `ref` targets — diff-able with `--diff`, scoped to the viewport when tokens are tight.
- **Invisible to the page.** The snapshot engine and action probes live in a named isolated world: `Object.keys(window).filter(k => k.startsWith('__ab'))` is `[]`. Page scripts can neither see nor poison them.
- **Your browser, your logins.** `reticle connect 9222` attaches to a browser you are already signed into — and never kills it.
- **Built for agents.** MCP `2026-07-28` over stdio or Streamable HTTP, 20 annotated tools, MRTR approval for dangerous actions, allowlist and approval gates, plus an agent skill.
- **Many Spaces, one machine.** Each Space is its own kernel process, profile and debug port. Idle Spaces are reaped automatically.

## A session

```console
$ reticle --space work open https://shop.example.com/checkout
$ reticle --space work snapshot

# Checkout
https://shop.example.com/checkout · 5 nodes · refs=3
heading "Checkout"
textbox "Email" [ref=1000, value="ada@example.com"]
checkbox "Save this card" [ref=1001]
text "Save this card"
button "Pay now" [ref=1002]

$ reticle --space work click 1002
{"ok":false,"kind":"blocked","exit_code":5,"error":"安全闸门拒绝: ref=1002（付款/删除类操作）…"}

$ reticle --space work click 1002 --approve true
{"ok":true,"space":"work","target":"1002","mode":"mouse","tag":"BUTTON","name":"Pay now"}
```

Refs are minted by `snapshot` and bound to the document: after a navigation old refs are rejected (`ref-unknown`), never guessed.

## Install

**One command (PowerShell)** — downloads `reticle.exe`, adds it to PATH, installs the agent skill, prints the MCP config:

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -c "irm https://github.com/yudian0707-bot/reticle/releases/latest/download/install.ps1 | iex"
```

**Or pick a file from [Releases](https://github.com/yudian0707-bot/reticle/releases/latest):**

| File | What it is |
|------|------------|
| `reticle-setup-0.7.0.exe` | **Full installer** (~283 MB) — bundles the Chromium 162 kernel; per-user install to `%LOCALAPPDATA%\Programs\reticle`, adds PATH, sets `RETICLE_KERNEL`, clean uninstall |
| `reticle-setup-0.7.0-lite.exe` | **Lite installer** (~5.6 MB) — `reticle.exe` only; uses the system Chrome / Edge |
| `reticle-win-x64.zip` | **Portable zip** (~400 MB) — unzip and run `reticle.exe` |

<details>
<summary>Sandbox permissions · code signing · building from source</summary>

- Portable zip users: if the bundled kernel fails with *Sandbox cannot access executable*, run `kernel-permissions.cmd` once.
- Release binaries are signed with a self-signed certificate (`CN=reticle (self-signed)`). Windows shows "unknown publisher" until you trust it once:
  `certutil -user -addstore Root installer\reticle-codesign.cer`.
- Installers are built from [`installer/reticle.iss`](installer/reticle.iss) (Inno Setup) via `installer\build.ps1 [-All]`; re-sign with `installer\sign.ps1`.
- Build from source (Rust 1.80+): `cargo build --release`.

</details>

## Wire it into your agent

```bash
claude mcp add reticle -- reticle mcp --space work
codex mcp add  reticle -- reticle mcp --space work
```

```json
{"mcpServers":{"reticle":{"command":"reticle","args":["mcp","--space","work"]}}}
```

- **20 tools** — `open snapshot click type press scroll wait_for screenshot evaluate tabs spaces cdp_raw hover dblclick drag select upload dialog fetch script` — each with `annotations` and `outputSchema`.
- **MRTR approval** — a dangerous `click` / `dblclick` returns `resultType:"input_required"` with a signed `requestState` when the client declares `elicitation`; approved retries execute, tampered state is rejected (`-32602`), clients without the capability get the classic blocked result (exit code 5).
- **Streamable HTTP** — `reticle mcp --http --port 8788 --token <t>` serves a single `POST /mcp`.
- **Skills over MCP (SEP-2640)** — `skill://reticle/SKILL.md` via `skills/list` and `skills/get`.

Full contract: [`docs/protocol.md`](docs/protocol.md).

## CLI at a glance

| Group | Commands |
|---|---|
| Navigate & read | `open` `title` `url` `snapshot [--diff] [--scope viewport]` `screenshot` `evaluate` |
| Act | `click` `hover` `dblclick` `type` `press` `scroll` `drag` `select` `upload` `dialog` `fetch` `wait-for` |
| Batch & observe | `script` · `flow validate\|run` · `--record` · `--observe` / `network` `console` `errors` `har` · `webmcp list\|invoke` · `highlight` |
| Spaces & browser | `space new\|list\|close\|reap` · `connect <port\|url\|ws>` / `--auto-connect` / `--cdp` · `tabs` `tab list\|new\|switch\|close` · `profile launch` · `cookies` `doctor` `serve` `mcp` |

- Locators: `ref` (`1000` / `@1000` / `ref=1000`), CSS, `role=`, `href=`, `text=`, `xpath=`.
- Exit codes: `0` ok · `1` error · `2` bad arguments · `3` kernel unavailable · `4` element not found · `5` safety gate.
- Kernels run headless by default; pass `--headful` for a visible window.

## What's new in 0.7.0

- **Connection pool + concurrent MCP** — one CDP connection per Space, shared by `serve`, `mcp` (stdio) and `mcp --http`; requests run concurrently and `notifications/cancelled` aborts in-flight work. `title` / `evaluate` p50 ≈ **0.1–1 ms**, `dialog accept` ≈ **20 ms**.
- **Snapshot noise control** — nameless `clickable` wrappers folded by default (`--raw-clickable` restores the byte-exact v0.4.0 golden), `snapshot --root <ref|selector>` for subtrees, `[modal active]` annotation with budget priority, and a closed-shadow light gate.
- **Tabs** — `tab list|new|switch|close`; `open` / `click` report `new_tabs` when a popup opens.
- **MCP tool tiers** — 24 tools by default (`tab`, `observe_query`, `webmcp`, `highlight`), `--tools core` keeps the classic 20, `--allow-attach` adds `connect` (25). Every tool accepts `observe: true`.
- **`profile launch`** — persistent headful profile at `<RETICLE_HOME>/user-profiles/<name>` with a fixed debugging port and automatic attach (no Chrome 144+ consent prompt).
- **GUI 2.0** — latest-frame `watch` channel, Space switching, wheel / right-click / shortcuts, Light·Dark themes, live event stream, crosshair ripple, and **human takeover (Pause Agent)** that parks agent actions until you hand back.
- **`reticle flow`** — record a run with `--record`, replay it with `flow run` (stable `targets` fallback chain, `${var}` templates, `--strict-observe`).

See [`CHANGELOG.md`](CHANGELOG.md) for the full 0.5.1 → 0.7.0 changelog and [`docs/ROADMAP.md`](docs/ROADMAP.md) for what's next.

## Documentation

| | |
|---|---|
| [`docs/protocol.md`](docs/protocol.md) | Tool contract: CLI, MCP, exit codes, approval semantics, attach |
| [`docs/DESIGN.md`](docs/DESIGN.md) | Design notes |
| [`docs/ROADMAP.md`](docs/ROADMAP.md) | Update / upgrade plan and release gate |
| [`docs/MAINTENANCE.md`](docs/MAINTENANCE.md) | Daily / monthly maintenance runbook |
| [`docs/build-chromium.md`](docs/build-chromium.md) | How the bundled kernel is built |
| [`CHANGELOG.md`](CHANGELOG.md) | Release notes |

<details>
<summary><b>Troubleshooting quick table</b></summary>

| Symptom | First thing to try |
|---|---|
| `内核不可用` / kernel won't start | `reticle doctor`; then `reticle space close <name> --purge` and retry |
| `元素未找到` / ref-stale | the page changed: `reticle snapshot` again (refs are per-document) |
| `安全闸门拒绝` (exit 5) | confirm the action, then `--approve true`; or `--approve gui` and approve in the GUI |
| Chrome 144+ asks "allow remote debugging?" | click allow once; for a persistent no-prompt setup use `reticle profile launch <name>` |
| MCP client shows `Not connected` | check `reticle mcp --list` works in a shell; the host must launch `reticle mcp` (stdio) |
| GUI shows no frames | Space is on `about:blank`; run `reticle --space <name> open <url>` |
| Human typing conflicts with the agent | GUI top bar: **Take over (Pause Agent)** → agent actions wait → **Hand back** |
| Stale kernels / ports piling up | `reticle space reap --once` (readable table) or `reticle space reap` (daemon) |

</details>

## Repository layout

```text
crates/reticle-core   kernel · cdp · space · snapshot · action · agent · cookie · stability · reaper
crates/reticle-api    HTTP service (/cmd/<op> fast path)
crates/reticle-cli    CLI `reticle` + MCP server
crates/reticle-gui    Tauri 2 GUI shell (live view · input · approval)
docs/  examples/  reports/  scripts/  skills/  installer/
```

## License

MIT — see [LICENSE](LICENSE). The bundled Chromium kernel is BSD-3-Clause (Chromium Authors) — see [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).
