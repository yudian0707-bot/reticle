<div align="center">
  <img src="assets/banner.svg" alt="reticle — the browser an agent can aim" width="100%">
</div>

<div align="center">
  <img src="assets/screenshots/gui-showcase-1600.png" alt="reticle GUI 3.0 — Dark · Optical Ink / Light · Studio Paper" width="100%">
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
- **Built for agents.** MCP `2026-07-28` over stdio or Streamable HTTP, 26 annotated tools by default, MRTR approval for dangerous actions, allowlist and approval gates, plus an agent skill.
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
powershell -NoProfile -ExecutionPolicy Bypass -c "irm https://github.com/yudian0707-bot/reticle/releases/latest/download/reticle-install.ps1 | iex"
```

**Or pick a file from [Releases](https://github.com/yudian0707-bot/reticle/releases/latest):**

| File | What it is |
|------|------------|
| `reticle-setup-0.10.0.exe` | **Full installer** (~329 MB) — bundles the Chromium 162 kernel **and `reticle-gui.exe`**; per-user install to `%LOCALAPPDATA%\Programs
eticle`, adds PATH, sets `RETICLE_KERNEL`, clean uninstall |
| `reticle-win-x64.zip` | **Portable zip** (~445 MB) — unzip and run either binary; includes the GUI and the bundled kernel |
| `reticle-install.ps1` | **One-command installer** (12.6 KB) — the script behind the one-liner above (TLS + SHA256SUMS verify + atomic replace) |
| `reticle.exe` · `reticle-gui.exe` | Standalone CLI / GUI binaries (same bytes as inside the packages) |
| `reticle-codesign.cer` | Self-signed code-signing public certificate (`CN=reticle (self-signed)`) |
| `SHA256SUMS.txt` | SHA-256 for the six files above (`sha256sum -c SHA256SUMS.txt` → 6/6 OK) |

Volumes are the measured 0.10.0 release bytes (`328,700,312` / `445,250,886` / `24,863,056` / `15,945,552`).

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

- **26 tools by default** — `open snapshot click type press scroll wait_for screenshot evaluate tabs spaces cdp_raw hover dblclick drag select upload dialog fetch script` plus `tab observe_query webmcp highlight read emulate` — each with `annotations` and `outputSchema`. `--tools core` restores the classic 20; `--allow-attach` adds `connect` (27).
- **MRTR approval** — a dangerous `click` / `dblclick` returns `resultType:"input_required"` with a signed `requestState` when the client declares `elicitation`; approved retries execute, tampered state is rejected (`-32602`), clients without the capability get the classic blocked result (exit code 5).
- **Streamable HTTP** — `reticle mcp --http --port 8788 --token <t>` serves a single `POST /mcp`.
- **Skills over MCP (SEP-2640)** — `skill://reticle/SKILL.md` via `skills/list` and `skills/get`.

Full contract: [`docs/protocol.md`](docs/protocol.md).

## CLI at a glance

| Group | Commands |
|---|---|
| Navigate & read | `open` `title` `url` `snapshot [--diff] [--scope viewport]` `screenshot` `evaluate` |
| Act | `click` `hover` `dblclick` `type` `press` `scroll` `drag` `select` `upload` `dialog` `fetch` `wait-for` |
| Batch & observe | `script` · `flow validate\|inspect\|run` (`--from-step`, `--report`, `assert-text/url/selector`) · `--record` · `--observe` / `network` `console` `errors` `har` · `webmcp list\|invoke` · `highlight` |
| Spaces & browser | `gui` · `space new\|list\|close\|reap` · `connect <port\|url\|ws>` / `--auto-connect` / `--cdp` · `tabs` `tab list\|new\|switch\|close` · `profile launch` · `cookies` `doctor` `serve` `mcp` |

- Locators: `ref` (`1000` / `@1000` / `ref=1000`), CSS, `role=`, `href=`, `text=`, `xpath=`.
- UTF-8 safe on MSYS / PowerShell: `--target-file sel.txt` (or `@sel.txt`) reads a locator or value from a file, BOM-stripped and one trailing newline trimmed.
- Exit codes: `0` ok · `1` error · `2` bad arguments · `3` kernel unavailable · `4` element not found · `5` safety gate.
- Kernels run headless by default; pass `--headful` for a visible window.

## What's new in 0.10.0 (Wave 2) — Stealth & Sharp

- **`--block-trackers`** — 200+ ad / analytics / telemetry / fingerprint URL rules applied via `Network.setBlockedURLs` (zero DOM injection; cleared on the next plain open; works on both engines).
- **`--block-private-network`** — SSRF guard: IPv4/IPv6/IPv4-mapped/CGNAT/metadata ranges, localhost/metadata/.internal hosts, http(s)-only, DNS all-address review, post-navigation re-check and per-hop `fetch` interception; Obscura launches without `--allow-private-network` for socket-level cover.
- **`reticle emulate`** — device presets (`desktop/mobile/tablet/iphone/android`) + viewport / DPR / color-scheme / reduced-motion / UA / touch / reset; persistent across CLI calls via the serve pool; also an MCP tool (default tier **26 tools**).
- **`reticle links`** and **`reticle batch`** — absolute deduped link extraction; ordered concurrent batch extraction (`read/links/text/eval`, NDJSON, zero leaked processes).
- **GUI 3.0** engine micro-badges (CHROME / EDGE / amber OBSCURA) and the Obscura headless standby viewfinder; **`scoop/reticle.json`** manifest.

## What's new in 0.10.0 (Wave 1) — Dual-Engine

- **Second engine: Obscura** (pure-Rust headless CDP, ~20 ms cold start) next to Chromium — `--engine chromium|obscura|auto`, `--obscura <path>`.
  Spaces remember their engine; explicit conflicts tell you to `space close` first.
- **Auto-Serve persistence bridge**: one-shot CLI commands against an Obscura Space transparently keep a `reticle serve --port 0` alive so
  `open → snapshot -i → click @ref → read → screenshot --annotate → pdf` share the same page across processes.
- **`--engine auto`**: new Spaces prefer Obscura when installed; if Obscura fails to start or hits an incompatible error, reticle releases the
  Space, retries once on Chromium and reports `"engine":"chrome","fallback_from":"obscura"`.
- **`reticle engine list | install obscura [--version v0.3.0] [--variant stealth] [--url <zip>] | remove obscura [--yes]`**;
  `doctor` shows an Obscura row; `space list` / MCP `spaces` carry `engine`; MCP `open` accepts `engine`.
- `tests/obscura.sh` (34 checks) covers engine list/doctor, cross-CLI persistence, auto fallback and engine install/remove — runs the real engine when installed, skips cleanly otherwise.

## What's new in 0.9.0 — Rock-Solid & Token-Sharp

- **Wave A — bulletproof core.** 8 P0 + 23 P1 from a line-by-line audit and the 2026 benchmark scan: `@ref` parsing, SessionPool poisoning, strict MCP HTTP Origin, allowlist-safe fetch redirects, injected-script fixes, Flow 2.0 asserts, attach reclamation.
- **Token-sharp snapshot.** `snapshot -i / --interactive` keeps only interactive nodes + headings (**2773 → 210 chars, −92.4%**); `--depth N` prunes by real DOM depth.
- **`reticle read`** (MCP `read`, read-only): isolated-world clean Markdown with `# title` + `> url`, tables, lists, links, code fences, `truncated` / `total_chars`; default MCP tier is now **25 tools** (core 20, attach 26).
- **Optical `screenshot --annotate`** — amber keyline + ink outer stroke + fine-stroke `@N` pills drawn in Rust pixels, **zero DOM injection**; `--target` clips an element in document coordinates.
- **`--delta`** on click / dblclick / type / press / select (bounded added/removed lines), `back` / `forward` / `reload`, `pdf`, interactive `assert-text` / `assert-url` / `assert-selector`, wider `@file` coverage.
- **Hardened GUI 3.0.** Per-session token (401 without, 403 cross-origin / wrong Host), watch-channel screencast generation (no starvation), `viewport` metadata, canvas focus isolation, last-tab guard, `server.rs` split into six modules ≤600 lines.
- **Installer & ops.** `kernel-permissions.cmd`, PE `VS_VERSION_INFO` on both binaries, SHA-256-verified `install.ps1`, exact-segment PATH in `reticle.iss`, retrying `publish-remotes.ps1`, fixed Canary parser with rolling-median baseline.

## What's new in 0.8.0 — Craft & Precision

- **GUI 3.0 — optical viewfinder.** The console is rebuilt as a precision instrument: hairline brackets, a dual-ring reticle, a docked **Aim** inspector that lifts the exact element the agent is touching, **Dark · Optical Ink** / **Light · Studio Paper** themes, and a compact 1100 px layout. Human takeover still parks agent actions until you hand back.
- **CLI — precision terminal.** One style engine with a strict zero-ANSI guarantee (`--json`, pipes, `NO_COLOR`); amber / jade / vermilion semantics across `doctor`, `space list`, `tabs`, `network` and `flow`; the CDP overlay now uses the same optical amber `#D7A052`.
- **Flow 2.0.** Record `hover` / `dblclick` / `upload` / `tab`, assert with `assert-text` / `assert-url` / `assert-selector`, inspect with `flow inspect`, resume with `--from-step N`, and export a self-contained `--report out.html` with inline failure screenshots and an `--observe` summary.
- **UTF-8 immune.** `--target-file <path>` and `@file` values (BOM-stripped, one trailing newline trimmed) keep Chinese locators and text stable on MSYS and PowerShell.
- **Installers ship the GUI.** Full and portable builds all include `reticle-gui.exe`; `reticle-install.ps1` upgrades both binaries and detects a stale, locked `reticle.exe` earlier on PATH by PID instead of silently keeping it.
- **Showcase site.** A zero-dependency [`docs/index.html`](docs/index.html) with dark / light themes, a real GUI comparison slider, capability tabs and the poster gallery.

0.7.0 (connection pool, snapshot noise control, tabs, MCP tiers, `profile launch`) now lives in [`CHANGELOG.md`](CHANGELOG.md).

## Documentation

| | |
|---|---|
| [`docs/index.html`](docs/index.html) | Showcase site: themes, GUI slider, capabilities, posters |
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
