# Repository Agent Guidelines

## Workflow & Approval Gates

Follow these rules in order before commencing work:

1. **Read core docs first.** Always read `README.md` and `DESIGN.md` before commencing work.
2. **No unsolicited redesigns.** Default to minimal, surgical changes within the existing architecture and UI. Never redesign, rewrite, or replace existing UI views, core architecture, state machines, protocols, or data models unless the user explicitly asks for a redesign.
3. **Always lead with interactive HTML UI mock-ups for visual changes.** Whenever the user asks for any visual or UI change (`apps/symphony-app/src/App.tsx`, `components/`, `index.css`, `theme.ts`) — whether a new view, layout tweak, style adjustment, or comparing options:
   - **Lead with the mock-up(s) in your first response** — do not edit any source files first, and do not hold back mock-ups behind text-only planning or abstract visual questions.
   - **Use interactive HTML/CSS previews (generative UI), never static raster images** (do not use image-generation tools for UI mock-ups).
   - Present the interactive preview(s) for approval, pair them with any concise clarifying questions if needed, and wait for explicit user approval before writing code.
   - Never implement visual changes first and ask for approval afterwards.
   - Only skip mock-ups for purely non-visual plumbing (`src/api/`, `src/types.ts`, `src/orchestrateTimeline.ts`, `src/hooks/`) or when the user explicitly asks to skip mock-ups.
4. **Clarify before coding.** If a request is ambiguous, under-specified, or has multiple reasonable approaches, ask concise clarifying questions before editing any files (for visual requests, still lead with mock-ups per Rule 3 alongside any clarifying questions). Never guess unclear requirements and start implementing.
5. **Plan and wait before editing.** For any non-trivial change (touching more than 1–2 files, changing behavior across crates/layers, modifying IPC/mesh/database schemas, or altering architecture), present a brief plan (scope, files, tradeoffs) and **wait for explicit user approval before editing any code**.
6. **Keep changes strictly scoped.** Only modify code required for the approved task. Do not refactor unrelated code in large files (`App.tsx`, `OrchestrateView.tsx`, `AutomateView.tsx`, `symphony-orchestrator/src/lib.rs`, `supervisor.rs`), and never add silent fallbacks, stubbed implementations, or swallowed errors to work around failures.

## Workspace Overview

- **Rust workspace (`Cargo.toml`):** `symphony-core`, `symphony-mesh`, `symphony-inference`, `symphony-idle`, `symphony-orchestrator`, `symphony-exec`, `symphony-skills`, `symphony-daemon`, and `apps/symphony-app/src-tauri` (modular `src/commands/`, `src/events.rs`, `src/android_bridge.rs`).
- **Frontend (`apps/symphony-app/src/`):** Tauri v2 + React 19 + TypeScript + Tailwind v4 targeting desktop (macOS, Linux) and mobile (Android). Views live in `components/`, shared primitives in `components/ui/`, state hooks in `hooks/`, modular IPC in `api/` (re-exported by `api.ts`), and shared types in `types.ts`.
- **Native Inference (`third_party/llama.cpp/`):** Desktop nodes supervise `llama-server`; Android (`arm64-v8a`) compiles `third_party/llama.cpp` via NDK/JNI (`symphony-inference/src/jni_backend.rs`).
- **Packaging & Scripts:** `packaging/` (Flatpak, `systemd --user`), `scripts/` (platform build scripts), and `mise.toml` (pinned toolchains and tasks).

## Architecture & Invariants

- **Cross-platform portability:** Symphony targets macOS (`arm64`), Linux (`x86_64`, `arm64`), and Android (`arm64-v8a`).
  - Keep dependencies pure-Rust or bundled where possible (`rustls` + `ring`, bundled `rusqlite`, pure-Rust `mdns-sd`). Do not add OpenSSL or new host-specific native C dependencies without approval.
  - Gate OS-specific code properly with `#[cfg(...)]` (especially in `symphony-idle`, `symphony-inference/src/jni_backend.rs`, and `src-tauri/src/android_bridge.rs`).
- **IPC/API contracts:** Prefer reusing existing types, commands, and events. When a contract change is approved, update all affected layers in sync (`symphony-core`, `symphony-daemon`, `apps/symphony-app/src-tauri/src/commands/` + `events.rs`, `apps/symphony-app/src/types.ts`, `apps/symphony-app/src/api/`).
- **UI & Theming (`DESIGN.md`):**
  - Keep desktop and mobile (Android) layouts in mind when proposing or making UI changes.
  - Reuse existing primitives in `src/components/ui/` and hooks in `src/hooks/`.
  - Author styles using dark-mode Tailwind v4 tokens only — **never** use `dark:` prefixes or hardcoded hex colors (light mode remaps CSS custom properties under `html:not(.dark)` in `index.css`).
- **Local-first & security boundaries:**
  - Never add telemetry, cloud dependencies, or unauthenticated mesh endpoints.
  - Preserve mTLS 1.3 (Ed25519) for peer communication, SHA-256 verification for model artifacts, and worktree/opt-in (`--enable-code-exec`) isolation for code execution.
- **Fast preemption:** Changes to `symphony-idle`, `symphony-inference`, or `symphony-orchestrator` must preserve `<500ms` yield behavior when a device becomes active.
- **Minimal context & zero token pollution:** All changes to context construction or the core agent loop (`symphony-orchestrator`) must **never** inject unnecessary tokens, unsolicited content snippets, or redundant prose into prompts. Inject only the minimum strictly required information (e.g., compact key/file listings — never full workspace memory bodies or previews); the agent must fetch details on demand via tools.
- **Transparent internal worktrees:** Internal git worktrees are an implementation detail and must **never** be exposed to the agent (no worktree terminology or dual root/worktree paths in prompts or tool outputs). All tools (`file`, `files`, `run_shell`, `git`, `workspace_info`) must behave identically to operating on a normal workspace, including when the workspace is a subdirectory of a git repository.

## Verification

Run the relevant checks before finishing an approved implementation (via `mise run ...` or directly):

- **Rust:** `cargo test --workspace`, `cargo clippy --workspace --all-targets`, and `cargo fmt --all -- --check` *(note: running on macOS does not compile `#[cfg(target_os = "android")]` or `#[cfg(target_os = "linux")]` blocks — audit cross-platform `#[cfg]` edits carefully)*
- **Frontend:** `npm run build` in `apps/symphony-app` (`tsc --noEmit && vite build`)
- **Linux packaging (if touched):** `./scripts/package-linux.sh --validate`
