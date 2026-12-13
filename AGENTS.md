# Repository Agent Guidelines

## Workspace Overview

- **Rust workspace (`Cargo.toml`):** `symphony-core`, `symphony-mesh`, `symphony-inference`, `symphony-idle`, `symphony-orchestrator`, `symphony-exec`, `symphony-skills`, `symphony-daemon`, and `apps/symphony-app/src-tauri`.
- **Frontend (`apps/symphony-app/src/`):** Tauri v2 + React 19 + TypeScript + Tailwind v4 targeting desktop (macOS, Linux) and mobile (Android).
- **Packaging & Scripts:** `packaging/` (Flatpak, `systemd --user`), `scripts/` (platform build scripts), and `mise.toml` (pinned toolchains and tasks).

## UI & Views

- **Before making large alterations to UI views, generate mock-ups for user approval** Before modifying layouts, styles, or view components (`apps/symphony-app/src/App.tsx`, `components/`, `index.css`, `theme.ts`), generate mock-ups for user approval.
- Small, targeted updates to non-visual plumbing (`api.ts`, `types.ts`, `orchestrateTimeline.ts`) to match backend IPC changes are fine without prior UI approval.
- Keep desktop and mobile (Android) layouts in mind when proposing or making UI changes.

## Architecture & Invariants

- **Cross-platform portability:** Symphony targets macOS (`arm64`), Linux (`x86_64`, `arm64`), and Android (`arm64-v8a`).
  - Keep dependencies pure-Rust or bundled where possible (`rustls` + `ring`, bundled `rusqlite`, pure-Rust `mdns-sd`). Do not add OpenSSL or host-specific native C dependencies without approval.
  - Gate OS-specific code properly with `#[cfg(...)]` (especially in `symphony-idle` and `src-tauri/src/android_bridge.rs`).
- **Keep IPC/API contracts in sync:** When changing types, commands, or events, update all affected layers (`symphony-core`, `symphony-daemon`, `apps/symphony-app/src-tauri/src/lib.rs`, `apps/symphony-app/src/types.ts`, `apps/symphony-app/src/api.ts`).
- **Local-first & security boundaries:**
  - Never add telemetry, cloud dependencies, or unauthenticated mesh endpoints.
  - Preserve mTLS 1.3 (Ed25519) for peer communication, SHA-256 verification for model artifacts, and worktree/opt-in (`--enable-code-exec`) isolation for code execution.
- **Fast preemption:** Changes to `symphony-idle`, `symphony-inference`, or `symphony-orchestrator` should preserve `<500ms` yield behavior when a device becomes active.

## Verification

Run the relevant checks before finishing a task (via `mise run ...` or directly):

- **Rust:** `cargo test --workspace`, `cargo clippy --workspace --all-targets`, and `cargo fmt --all -- --check`
- **Frontend:** `npm run build` in `apps/symphony-app` (`tsc --noEmit && vite build`)
- **Linux packaging (if touched):** `./scripts/package-linux.sh --validate`
