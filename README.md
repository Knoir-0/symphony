# Symphony

**Symphony** is a local-network, multi-device agentic code harness that turns idle personal hardware across **macOS**, **Linux (`x86_64`, `arm64`)**, and **Android** into a cooperative, privacy-preserving LLM compute mesh.

All model weights, prompts, repositories, and inter-device traffic stay strictly on your local network over mutual-TLS (mTLS 1.3).

## Key Features

- **Local-First mTLS Mesh:** Zero-cloud peer discovery via mDNS (`_symphony._tcp.local`) with manual IP/Tailscale fallback, QR/PIN pairing, and Ed25519 mTLS 1.3 transport.
- **Instant Preemption (`<500ms` Yield):** Watches OS input, AC/battery state, thermals, and active games (`gamescope` / Steam) to abort inference and release RAM/VRAM as soon as a device is picked up.
- **Multi-Agent Orchestration:** Automatically elects the strongest node as **Conductor**, decomposes coding goals into Task DAGs, dispatches context-packed subtasks to idle workers, and re-queues interrupted work seamlessly.
- **Isolated Code Execution:** Runs file edits, builds, and tests inside isolated Git worktrees (`.symphony/worktrees/`) only on explicitly opted-in `code_exec` development hosts.
- **Unified GGUF Runtime & LAN Cache:** Supervises `llama-server` (`llama.cpp` over Metal, CUDA, Vulkan, or ARM NEON; NDK/JNI on Android) with SHA-256 verified downloads and peer-to-peer LAN model caching.

## Supported Platforms

| OS | Architecture | Inference Backend | Runtime & Packaging |
| :--- | :--- | :--- | :--- |
| **macOS** | `arm64` | `llama-server` (Metal) | Tauri v2 `.app` + `launchd` user agent |
| **Linux** | `x86_64` | `llama-server` (CUDA / Vulkan) | Flatpak (`x86_64`), AppImage, or native binary + `systemd --user` |
| **Linux** | `arm64` | `llama-server` (Vulkan / ARMv8.2 NEON) | Flatpak (`aarch64`) or native binary + `systemd --user` |
| **Android** | `arm64-v8a` | `llama.cpp` (Vulkan / NEON JNI) | Tauri v2 APK + Foreground Service |

## Repository Structure

```text
symphony/
├── apps/
│   └── symphony-app/            # Tauri v2 desktop & mobile UI (React 19 + TypeScript + Tailwind v4)
├── crates/
│   ├── symphony-core/           # Domain types, protocol schemas, Ed25519 CA/mTLS, SQLite WAL store
│   ├── symphony-mesh/           # mDNS discovery, QR/PIN pairing, HTTP/2 + WebSocket mTLS transport
│   ├── symphony-inference/      # Hardware profiler, GGUF manager, LAN peer cache, llama-server supervisor
│   ├── symphony-idle/           # Platform idle/power/thermal/game monitors & fast-yield state machine
│   ├── symphony-orchestrator/   # Conductor election, Task DAG planner, scheduler & preemption handoff
│   ├── symphony-exec/           # Git worktree isolation and sandboxed build/test execution
│   └── symphony-daemon/         # Headless background daemon & local control API
├── packaging/                   # Flatpak (x86_64 & aarch64), AppImage, and Linux systemd --user manifests
├── scripts/                     # Cross-platform build and packaging scripts
└── mise.toml                    # mise toolchain pins (Rust, Node.js, JDK 21) & common tasks
```

## Prerequisites

- **Toolchain Manager (recommended):** [`mise`](https://mise.jdx.dev/) — run `mise install` in the repository root to provision Rust, Node.js, and JDK 21 from [mise.toml](mise.toml)
- **Rust:** `1.80+` (`rustup` or `mise`)
- **Node.js:** `20+` and `npm` (for building `apps/symphony-app`)
- **Java (Android builds):** JDK `21` (for Android Gradle Plugin compatibility)
- **Inference Runtime:** `llama-server` (`llama.cpp`) on `PATH` for live local GGUF inference on macOS and Linux nodes
- **Platform Toolchains (optional):** Android SDK/NDK (`arm64-v8a`) for Android builds; Tauri v2 system dependencies on Linux (`libwebkit2gtk-4.1-dev`, `libayatana-appindicator3-dev`, etc.)

## Quick Start

If you use `mise`, you can install the pinned toolchains and run common tasks directly:

```bash
mise install
mise run build          # Build the Rust workspace
mise run test           # Run all Rust workspace tests
mise run daemon         # Run the local daemon with --enable-code-exec
mise run app:install    # Install frontend dependencies
mise run app:dev        # Launch the Tauri desktop app in dev mode
```

Run `mise tasks` to see all available build, lint, and platform packaging tasks, or run the underlying commands directly below.

### 1. Build & Test the Rust Workspace

```bash
cargo build --workspace
cargo test --workspace
```

### 2. Run the Background Daemon

Start the local daemon (enable `--enable-code-exec` only on trusted primary development machines):

```bash
cargo run -p symphony-daemon -- --enable-code-exec
```

To install, inspect, or remove the background user service (`launchd` on macOS, `systemd --user` on Linux):

```bash
cargo run -p symphony-daemon -- install-service
cargo run -p symphony-daemon -- service-status
cargo run -p symphony-daemon -- uninstall-service
```

### 3. Run the Desktop App (Development)

```bash
cd apps/symphony-app
npm install
npm run tauri dev
```

### 4. Platform Build Scripts

```bash
./scripts/build-macos-arm64.sh --release
./scripts/build-linux-x86_64.sh --release
./scripts/build-linux-arm64.sh --release
./scripts/build-android-arm64.sh --release
```

## License

Licensed under either of

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE) or <http://www.apache.org/licenses/LICENSE-2.0>)
- MIT license ([LICENSE-MIT](LICENSE-MIT) or <http://opensource.org/licenses/MIT>)

at your option.

### Contribution

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in the work by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.
