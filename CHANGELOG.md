# Changelog

All notable changes to this project are documented here.

## Unreleased

### Fixed

- **allowlist landing guard** — restored in the unified command path (`ab-core::agent::cmd`):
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
  (`installer/agent-browser-codesign.cer`, `installer/sign.ps1`; also accepts `-Pfx` for a CA cert).
- **Windows installers** (Inno Setup 6, `installer/`) — `agent-browser-setup-0.1.0.exe`
  (bundles the Chromium kernel; per-user install, PATH, `AGENT_BROWSER_KERNEL`, clean uninstall)
  and `agent-browser-setup-0.1.0-lite.exe` (exe only); portable zip kept as an alternative.
- **One-command install** — `install.ps1` (PowerShell): downloads the exe, adds PATH, installs the
  agent skill and prints the MCP config.
- **Docs & examples** — `docs/protocol.md` (tool contract), `examples/`, English README,
  Chinese README (`README.zh-CN.md`), GitHub Actions CI.
