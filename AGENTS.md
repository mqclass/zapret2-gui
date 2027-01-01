# AGENTS.md

Instructions for coding agents (Codex, Claude Code, OpenCode, and similar tools) working on this repository. Human-oriented docs live in README.md; this file is the "README for agents".

## Project Overview

zapret2-gui is a Windows desktop app (Windows 10/11, x64) for DPI bypass: it lets users reach blocked or throttled sites (YouTube, Discord, etc.) locally, without VPN. The UI is a single-button, non-technical experience; the heavy lifting is done by the zapret2 engine (bol-van).

- Frontend: React 18 + TypeScript (strict) + Tailwind CSS 3, built with Vite 8.
- Backend: Rust, Tauri 2. Three binaries in one Cargo package (`zapret2-supervisor`):
  - `zapret2.exe` (GUI, `src-tauri/src/main.rs`) — window, tray, commands, autostart.
  - `zapret2-svc.exe` (headless service, `src-tauri/src/bin/svc.rs`) — owns the bypass engine and Telegram bridge; survives GUI shutdown.
  - `zapret2-logon.exe` (`src-tauri/src/logon.rs`) — non-elevated logon launcher.
- GUI talks to the service over IPC; the app works in LOCAL mode (GUI owns the engine) or REMOTE mode (service owns it).

## Repository Layout

- `src/` — React frontend: `components/` (UI, per-feature modals), `i18n/` (ru/en/uk strings + types), `utils/`, `types/`, `App.tsx`.
- `src-tauri/` — Rust workspace: `src/main.rs` (GUI entry), `src/bin/svc.rs` (service), `src/engine/` (bypass engine management), `src/platform/` (OS abstractions), `src/bin/` (bundled resource assets). `tauri.conf.json` pins CSP and bundle settings.
- `bin/` — authoritative runtime binaries and payloads: `winws2.exe`/`winws.exe` (bypass engines), `WinDivert.dll`/`WinDivert64.sys` (packet interception driver), `*.bin` (ClientHello/QUIC/STUN dumps), `tgproxy/`, `monkey/` (hidden-driver variant). Populated by `scripts/setup_binaries.ps1` — do not hand-edit binaries here.
- `strategies/` — Lua strategy presets (antidpi, auto, obfs, ...) loaded by the engine. `lists/` (root and `bin/lists/`) — domain/IP lists the strategies use.
- `scripts/` — build/packaging helpers (binary setup, portable package, WinDivert monkey patch, Linux smoke test).
- `packaging/linux/` — systemd unit for the Linux service build.
- `docs/` — architecture and design notes. `docs/ARCHITECTURE.md` is the authoritative architecture doc (in Russian). `docs/THIRD_PARTY_NOTICES.md` covers third-party licensing.
- `.github/workflows/build.yml` — CI: Windows release build + Linux check/smoke.
- `native/` — separate Rust + Slint Labs prototype; it does not replace the stable Tauri application in 1.8.0.

## Commands

Frontend:

```bash
npm ci            # install deps (CI uses this, not npm install)
npm run dev       # Vite dev server only (port 5173, strict) — no Rust, no bypass engine
npm run build     # tsc (type check, no emit) + vite build -> dist/
```

Full Windows build (mirror of CI):

```powershell
npm run build
powershell -ExecutionPolicy Bypass -File scripts/setup_binaries.ps1
cd src-tauri
cargo build --release --bin zapret2-svc   # build the service FIRST:
                                          # build.rs bundles it as a Tauri resource
cargo build --release --locked --bins     # GUI, service and logon launcher
```

Linux (CI parity, engine smoke test is manual workflow_dispatch):

```bash
./scripts/setup_binaries.sh
cargo test --manifest-path src-tauri/Cargo.toml
cargo build --manifest-path src-tauri/Cargo.toml
```

## Verification

- After any TypeScript/frontend change: `npm run build` must pass (it runs `tsc` — type errors fail the build).
- After Rust changes: `cargo build --release` in `src-tauri/` must pass, with `--bin zapret2-svc` built first.
- The release zip is assembled by the CI "Package Release" step — reuse it rather than inventing packaging.
- Run `node scripts/check-release-version.mjs` before packaging. For Windows release work, also use the existing isolated updater, ZIP migration, installer metadata and lifecycle checks. Keep fixture results separate from real upgrades and network tests.
- Do not replace a working Portable installation, change its profiles or stop VPN/driver processes for testing. Use an isolated test location and obtain explicit authorization for tests that affect the working network.
- Never print or commit credentials, local session logs or workstation configuration. Redact secrets as `[REDACTED]`.

## Version Consistency

CI fails the build if versions diverge. When bumping the version, update ALL of these to the same value:

1. `package.json` and the root package in `package-lock.json` (`version`)
2. `src-tauri/Cargo.toml` (`[package] version`) and its package entry in `src-tauri/Cargo.lock`
3. `src-tauri/tauri.conf.json` (`version`)
4. `src/i18n/ru.ts`, `src/i18n/en.ts`, `src/i18n/uk.ts` (`version: "..."`)

## Code Conventions

- TypeScript: strict mode, ES modules (`"type": "module"`), `jsx: react-jsx`, bundler module resolution, `noFallthroughCasesInSwitch`. Target ES2020.
- UI text goes through `src/i18n/` — add strings to `ru.ts`, `en.ts`, `uk.ts` and to `types.ts` together; never hardcode user-facing strings.
- Rust: edition 2021; keep Windows API usage behind `cfg(target_os = "windows")` — the crate also builds and tests on Linux.
- The bypass engine, Lua strategies, and domain lists come from upstream (bol-van zapret2 / Flowseal presets). Do not rewrite them locally; adjust config/lists, not engine binaries.
- `docs/ARCHITECTURE.md` describes the two-binary design and cleanup guarantees — read it before touching engine lifecycle, service ownership, or shutdown behavior.

## Platform Constraints

- The product targets Windows only. Admin rights are required at runtime (WinDivert driver). Linux builds exist for CI checks and smoke tests, not for release.
- Shell scripts and CI run on Windows PowerShell 5.1 / pwsh: non-ASCII output and Cyrillic filenames are encoding-sensitive. Project files with Cyrillic content must stay UTF-8; generate launchers/packaging with explicit `-Encoding` parameters (CI already does this for `Запустить zapret2.bat`).
- Never commit changes under `bin/` binaries or `Cargo.lock` churn unrelated to dependency changes.

## Commit Messages

- Conventional Commits: `<type>(<scope>): <imperative subject>` — types: `feat`, `fix`, `chore`, `docs`, `refactor`, `test`.
- Subject in English, imperative mood, lowercase, no trailing period. Examples: `fix: youtube probe always-Unreachable on UMP-only watch pages`, `fix(monkey): stop the v143 compiler from turning memmove into self-calls`.

## Pull Requests

- Keep PRs focused; the CI "Check version consistency" step runs on every push to `main`/`dev`.
- Do not bump the version in feature PRs unless the PR is the release itself.
