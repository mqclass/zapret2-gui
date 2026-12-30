# AGENTS.md

Instructions for coding agents (Codex, Claude Code, OpenCode, and similar tools) working on this repository. Human-oriented docs live in README.md; this file is the "README for agents".

## Project Overview

zapret2-gui is a Windows desktop app (Windows 10/11, x64) for DPI bypass: it lets users reach blocked or throttled sites (YouTube, Discord, etc.) locally, without VPN. The UI is a single-button, non-technical experience; the heavy lifting is done by the zapret2 engine (bol-van).

- Frontend: React 18 + TypeScript (strict) + Tailwind CSS 3, built with Vite 8.
- Backend: Rust, Tauri 2. The Windows package ships three executables from `zapret2-supervisor`:
  - `zapret2.exe` (GUI, `src-tauri/src/main.rs`) — window, tray, commands, autostart.
  - `zapret2-svc.exe` (headless service, `src-tauri/src/bin/svc.rs`) — owns the engine and Telegram bridge in remote mode. Closing the window hides it in the tray. An explicit Quit requests a coordinated shutdown of the engine and service.
  - `zapret2-logon.exe` (`src-tauri/src/logon.rs`) — sign-in launcher for interactive users.
- GUI talks to the service over IPC; the app works in LOCAL mode (GUI owns the engine) or REMOTE mode (service owns it).

## Repository Layout

- `src/` — React frontend: `components/` (UI, per-feature modals), `i18n/` (ru/en/uk strings + types), `utils/`, `types/`, `App.tsx`.
- `src-tauri/` — Rust package: `src/main.rs` (GUI entry), `src/bin/svc.rs` (service), `src/engine/` (engine management), `src/platform/` (OS abstractions). `tauri.conf.json` pins CSP and bundle settings.
- `bin/` — authoritative runtime binaries and payloads: `winws2.exe`/`winws.exe` (bypass engines), `WinDivert.dll`/`WinDivert64.sys` (packet interception driver), `*.bin` (ClientHello/QUIC/STUN dumps), `tgproxy/`, `monkey/` (hidden-driver variant). Populated by `scripts/setup_binaries.ps1` — do not hand-edit binaries here.
- `strategies/` — Lua strategy presets (antidpi, auto, obfs, ...) loaded by the engine. `lists/` (root and `bin/lists/`) — domain/IP lists the strategies use.
- `scripts/` — build/packaging helpers (binary setup, portable package, WinDivert monkey patch, Linux smoke test).
- `packaging/linux/` — systemd unit for the Linux service build.
- `docs/` — architecture and design notes. `docs/ARCHITECTURE.md` is the authoritative architecture doc (in Russian). `docs/THIRD_PARTY_NOTICES.md` covers third-party licensing.
- `.github/workflows/build.yml` — CI: Windows release build + Linux check/smoke.

## Commands

Frontend:

```bash
npm ci            # install deps (CI uses this, not npm install)
npm run dev       # Vite dev server only (port 5173, strict) — no Rust, no bypass engine
npm run build     # IPC contract check, tsc (no emit), then Vite -> dist/
npm run lint
npm run test:autotune
npm run test:network
```

Full Windows build (mirror of CI):

```powershell
npm run build
powershell -ExecutionPolicy Bypass -File scripts/setup_binaries.ps1
cd src-tauri
cargo test --locked
cargo build --release --locked --bin zapret2-svc
cargo build --release --locked --bins
```

CI copies the service next to the GUI and the sign-in launcher. `build.rs` sets the executable manifests. It does not embed the service in the GUI.

Linux (CI parity, engine smoke test is manual workflow_dispatch):

```bash
./scripts/setup_binaries.sh
cargo test --manifest-path src-tauri/Cargo.toml
cargo build --manifest-path src-tauri/Cargo.toml
```

## Verification

- After any TypeScript/frontend change: `npm run build` must pass. When Rust IPC fields change, update `src/types/index.ts` and check `node scripts/check-ipc.mjs` on both platform definitions.
- After Rust changes: `cargo build --release` in `src-tauri/` must pass, with `--bin zapret2-svc` built first.
- The release zip is assembled by the CI "Package Release" step — reuse it rather than inventing packaging.

## Version Consistency

The Windows workflow's `Check version consistency` step compares six values. When bumping the version, update all of these together:

1. `package.json` (`version`)
2. `src-tauri/Cargo.toml` (`[package] version`)
3. `src-tauri/tauri.conf.json` (`version`)
4. `src/i18n/ru.ts`, `src/i18n/en.ts`, `src/i18n/uk.ts` (`version: "..."`)

Keep the app entries in `package-lock.json` and `src-tauri/Cargo.lock` in sync. Leave unrelated dependency versions alone.

## Code Conventions

- TypeScript: strict mode, ES modules (`"type": "module"`), `jsx: react-jsx`, bundler module resolution, `noFallthroughCasesInSwitch`. Target ES2020.
- UI text goes through `src/i18n/` — add strings to `ru.ts`, `en.ts`, `uk.ts` and to `types.ts` together; never hardcode user-facing strings.
- Rust: edition 2021; keep Windows API usage behind `cfg(target_os = "windows")` — the crate also builds and tests on Linux.
- The bypass engine, Lua strategies, and domain lists come from upstream (bol-van zapret2 / Flowseal presets). Do not rewrite them locally; adjust config/lists, not engine binaries.
- Read `docs/ARCHITECTURE.md` and the current service and GUI exit paths before changing process ownership or shutdown behavior.

## Platform Constraints

- Windows x64 is the primary release target. The WinDivert driver requires administrator rights. See the README for Linux support and the experimental macOS build; macOS has a separate workflow.
- Use isolated fixtures for routine tests. Obtain explicit approval before starting drivers, interrupting an active connection, changing DNS or hosts, or publishing a release. Keep user profiles, logs, and signing material out of commits and public reports.
- Shell scripts and CI run on Windows PowerShell 5.1 / pwsh: non-ASCII output and Cyrillic filenames are encoding-sensitive. Project files with Cyrillic content must stay UTF-8; generate launchers/packaging with explicit `-Encoding` parameters (CI already does this for `Запустить zapret2.bat`).
- Never commit changes under `bin/` binaries or `Cargo.lock` churn unrelated to dependency changes.

## Commit Messages

- Suggested Conventional Commits format: `<type>(<scope>): <imperative subject>` — types: `feat`, `fix`, `chore`, `docs`, `refactor`, `test`.
- Subject in English, imperative mood, lowercase, no trailing period. Examples: `fix: youtube probe always-Unreachable on UMP-only watch pages`, `fix(monkey): stop the v143 compiler from turning memmove into self-calls`.

## Pull Requests

- Keep PRs focused; the CI "Check version consistency" step runs on every push to `main`/`dev`.
- Do not bump the version in feature PRs unless the PR is the release itself.
