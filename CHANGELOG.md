# Changelog

All notable changes to this project are documented here.

## 0.4.0 — 2026-12-23

### Added

- **MCP 2026-07-28** — version negotiation (`2026-07-28` / `2025-11-25` / `2024-11-05`),
  `server/discover`, `resultType`, per-tool `annotations` + `outputSchema`,
  `structuredContent` in tool results, and the agent skill exposed as
  `resources` (`reticle://skill/SKILL.md`).
- **MCP Streamable HTTP** — `reticle mcp --http --port <p> --token <t>` serves a single
  `POST /mcp` endpoint (no sessions/batch/GET stream, `GET`/`DELETE` → 405). Enforces
  `Authorization: Bearer`, `MCP-Protocol-Version` / `Mcp-Method` / `Mcp-Name` header–body
  agreement (`-32020`), unsupported versions (`-32022`), and 401/202 semantics.
- `tests/mcp-http.sh` — 11-check Streamable HTTP smoke test.
- **observe v2** — every observed request (not just failures) is written to
  `spaces/<space>.events.jsonl` (ring buffer, 1000 events). New commands:
  `reticle network [--failed|--count|--clear|--id N]`, `reticle console [--level]`,
  `reticle errors`, and `reticle har -o out.har` (HAR 1.2).
- `tests/observe.sh` — 7-check observe smoke test.
- **WebMCP read end** — `reticle webmcp list` / `webmcp invoke <name> --args <json>`
  (Chrome 159+ with `--chrome-arg=--enable-features=WebMCP`), cross-origin tools refused
  unless `--allow-cross-origin`, and `snapshot` announces registered tools.
- `--chrome-arg <ARG>` — repeatable extra kernel flags.
- `tests/webmcp.sh` — 5-check WebMCP smoke test.

## 0.3.0 — 2026-12-22

### Added

- **`--observe`** — action-time page observation folded into the reply under `observe`:
  `net.failed` (4xx/5xx responses and non-canceled `Network.loadingFailed`), `console`
  messages, and `page_errors` (uncaught exceptions). Opt-in; zero cost when off;
  forwarded through serve (`"observe": true`).
- `tests/stress.sh` grew 85 → 93 checks (adds observe tests).

### Performance

- **action settle: 150 ms fixed sleep → in-page two-frame probe** — `click` / `dblclick` /
  `drag` now wait for one `requestAnimationFrame` + a macrotask inside the page and return
  `location.href` / `readyState` in the same round-trip, instead of sleeping 150 ms.
  Measured: `reticle click` CLI median 217 ms → 63 ms. Navigation still falls through to
  `wait_ready`; a 120 ms timer covers throttled/background tabs.
- **snapshot skips frame enumeration when the page has no iframe rows** —
  `Target.getTargets` + `Page.getFrameTree` are only called when the snapshot actually
  contains an `iframe` node.

### Fixed

- `spaces` is now a real top-level command (it was a clap alias of `space`, printing the
  help and exiting 2) — matches `docs/protocol.md` and the skill.
- docs: `--approve true` (not bare `--approve`) in README / README.zh-CN / SKILL.md;
  removed the deprecated `--headless` from install.ps1 and SKILL.md examples.

## 0.2.0 — 2026-12-21

**Rename: agent-browser → reticle（准星）**

- CLI / binary `agent-browser` → `reticle`; GUI `agent-browser-gui` → `reticle-gui`
- crates `ab-core` / `ab-api` / `ab-cli` / `ab-gui` → `reticle-core` / `reticle-api` / `reticle-cli` / `reticle-gui`
- env vars: `AGENT_BROWSER_*` → `RETICLE_*`; `AB_TTL_SECS` → `RETICLE_TTL_SECS`; `AB_SERVE_TTL_SECS` → `RETICLE_SERVE_TTL_SECS`
- data dir `%LOCALAPPDATA%\agent-browser` -> `%LOCALAPPDATA%\reticle`
eticle`
- installer: `reticle-setup-0.2.0.exe` / `reticle-setup-0.2.0-lite.exe` / `reticle-win-x64.zip`, new AppId, new icon
- **new visual identity**: ink/paper/amber palette, reticle logo (corner brackets + ring + amber dot),
  `assets/` icons (SVG + multi-size ICO), `docs/DESIGN.md`, README hero, GUI welcome state
- uninstall of 0.1.x (`agent-browser`) is separate — both can coexist

### Changed

- **Default browser mode is now headless** — `reticle` no longer pops up a window unless
  asked: the kernel launches with `--headless=new` by default (for agent use). Pass the new
  `--headful` (alias `--headed`) global flag — CLI or `reticle-gui` — to show a window for
  manual takeover. `LaunchOptions::default().headless` is now `true` (`reticle-gui` keeps a
  headful default for its human-facing shell).
- `--headless` is kept as a backward-compatible no-op so existing scripts keep working.

### Fixed

- **allowlist landing guard** — restored in the unified command path (`reticle-core::agent::cmd`):
  after an action, and before every command, the current URL is checked against the
  allowlist; an out-of-scope landing (link click, `location=…`, timer redirect) is pulled
  back to `about:blank` and returns exit code 5.
- **`--space` name validation** — the global flag now enforces the same `[A-Za-z0-9_-]`
  rule as `space new` / `space close` (previously `--space "a b"` was accepted and
  silently sanitized to `a_b`).

### Added

- `tests/stress.sh` — 85-check stress & edge-case suite (CLI, serve, concurrency,
  allowlist guard, 3000-row page, 40-command loop, error paths).
- `THIRD_PARTY_NOTICES.md` + `licenses/Chromium-LICENSE.txt` (BSD-3-Clause notice for
  the bundled Chromium kernel).

## 0.1.0 — 2026-12-20

First public release.

### Added

- **Kernel layer** — Chrome/Edge kernel detection, per-Space kernel process with its own
  profile directory and debug port, crash restart, launch lock, watchdog.
- **Spaces** — parallel isolated Spaces (`--space`), Space lifecycle (`space new|list|close`),
  TTL reaper for idle kernels (`space reap`, default 600 s).
- **Snapshot** — injected script + ref table + compact text + diff, page/viewport scope,
  cross-origin iframe / OOPIF support, stealth injection (`stealth.js`).
- **Actions** — `click`, `hover`, `dblclick`, `drag`, `select`, `upload`, `type`, `press`,
  `scroll`, `dialog accept|dismiss`, `fetch`, `wait-for` (`--selector` / `--text` / `--fn` /
  `--url`), `screenshot`, `evaluate`, `tabs`, `cdp-raw`.
- **Locators** — `ref`, `@ref`, `ref=N`, CSS, `role=`, `href=`, `text=`, `xpath=`.
- **`script` batch** — run an array of ops in one call (CLI `script [--file]` + MCP `script`).
- **MCP server** — stdio JSON-RPC with 20 tools; `mcp --list`, `mcp --validate`.
- **GUI shell** (Tauri 2) — Space list, live view (CDP screencast), event log, input
  forwarding, dangerous-action approval dialog (`--approve gui`).
- **Safety gates** — domain allowlist with post-action landing check; dangerous-action
  approval (deny by default / `--approve` / `--approve gui`).
- **Persistent serve fast path** — `/cmd/<op>` with cached CDP sessions, `serve.json`
  discovery, automatic fallback to direct mode, `--direct` override.
- **Observability** — exit codes 0–5 with `kind`, `--json` single-line output, `--log-json`
  structured logs, `doctor` self-check, per-command timing events.
- **Cookie import/export** — read Chrome/Edge cookie DB (Windows DPAPI) and export/import
  across Spaces.
- **Code signing** — release binaries signed with a self-signed certificate
  (`installer/reticle-codesign.cer`, `installer/sign.ps1`; also accepts `-Pfx` for a CA cert).
- **Windows installers** (Inno Setup 6, `installer/`) — `reticle-setup-0.1.0.exe`
  (bundles the Chromium kernel; per-user install, PATH, `RETICLE_KERNEL`, clean uninstall)
  and `reticle-setup-0.1.0-lite.exe` (exe only); portable zip kept as an alternative.
- **One-command install** — `install.ps1` (PowerShell): downloads the exe, adds PATH, installs the
  agent skill and prints the MCP config.
- **Docs & examples** — `docs/protocol.md` (tool contract), `examples/`, English README,
  Chinese README (`README.zh-CN.md`), GitHub Actions CI.
