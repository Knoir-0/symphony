#!/usr/bin/env bash
set -euo pipefail

# Cross-platform build script for Linux x86_64 (x86_64-unknown-linux-gnu).
# Usage:
#   ./scripts/build-linux-x86_64.sh [--release] [--docker] [--headless-only]
#
# Notes:
# - On native Linux x86_64: builds both `symphony-daemon` and the Tauri v2 `symphony-app`
#   (unless `--headless-only` is passed for headless server/container builds).
# - On macOS hosts: cross-compiles real `x86_64-unknown-linux-gnu` ELF binaries via
#   `cargo-zigbuild` (recommended) or inside a `linux/amd64` Docker container (`--docker`).

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
export PATH="$HOME/.cargo/bin:/opt/homebrew/bin:$PATH"

TARGET="x86_64-unknown-linux-gnu"
PROFILE_FLAG=""
USE_DOCKER=0
HEADLESS_ONLY=0

for arg in "$@"; do
  case "$arg" in
    --release)
      PROFILE_FLAG="--release"
      ;;
    --docker)
      USE_DOCKER=1
      ;;
    --headless-only)
      HEADLESS_ONLY=1
      ;;
    *)
      echo "Unknown argument: $arg" >&2
      echo "Usage: $0 [--release] [--docker] [--headless-only]" >&2
      exit 1
      ;;
  esac
done

HOST_OS="$(uname -s)"

if [[ "${USE_DOCKER}" -eq 1 ]]; then
  echo "==> Building Linux (${TARGET}) workspace inside Docker (linux/amd64)..."
  docker run --rm --platform linux/amd64 \
    -v "${ROOT_DIR}:/workspace" \
    -w /workspace \
    rust:1.85-bookworm \
    bash -c "cargo build --target ${TARGET} ${PROFILE_FLAG} -p symphony-core -p symphony-mesh -p symphony-inference -p symphony-idle -p symphony-orchestrator -p symphony-exec -p symphony-daemon"
  echo "==> Docker Linux (${TARGET}) headless build complete."
  exit 0
fi

rustup target add "${TARGET}"

if [[ "${HOST_OS}" != "Linux" ]]; then
  echo "==> Host OS is ${HOST_OS}; cross-compiling headless crates for ${TARGET}..."
  if command -v cargo-zigbuild >/dev/null 2>&1 && command -v zig >/dev/null 2>&1; then
    (
      cd "${ROOT_DIR}"
      cargo zigbuild --target "${TARGET}" ${PROFILE_FLAG} \
        -p symphony-core -p symphony-mesh -p symphony-inference \
        -p symphony-idle -p symphony-orchestrator -p symphony-exec -p symphony-daemon
    )
    echo "==> Cross-compiled Linux (${TARGET}) ELF binaries via cargo-zigbuild."
  elif command -v x86_64-linux-gnu-gcc >/dev/null 2>&1; then
    (
      cd "${ROOT_DIR}"
      cargo build --target "${TARGET}" ${PROFILE_FLAG} \
        -p symphony-core -p symphony-mesh -p symphony-inference \
        -p symphony-idle -p symphony-orchestrator -p symphony-exec -p symphony-daemon
    )
    echo "==> Cross-compiled Linux (${TARGET}) ELF binaries via x86_64-linux-gnu-gcc."
  else
    echo "Cross-compiling C/ASM dependencies (ring, libsqlite3) from ${HOST_OS} to ${TARGET} requires either:" >&2
    echo "  1. Zig cross-linker: brew install zig cargo-zigbuild" >&2
    echo "  2. Running Docker Desktop / OrbStack and passing --docker" >&2
    exit 1
  fi
  exit 0
fi

# Native Linux x86_64 host
echo "==> Building headless crates & symphony-daemon on Linux (${TARGET})..."
(
  cd "${ROOT_DIR}"
  cargo build --target "${TARGET}" ${PROFILE_FLAG} \
    -p symphony-core -p symphony-mesh -p symphony-inference \
    -p symphony-idle -p symphony-orchestrator -p symphony-exec -p symphony-daemon
)

if [[ "${HEADLESS_ONLY}" -eq 0 ]]; then
  echo "==> Checking Linux WebKitGTK / Tauri v2 system headers..."
  if ! pkg-config --exists webkit2gtk-4.1; then
    echo "Missing webkit2gtk-4.1 development headers." >&2
    echo "On Debian / Ubuntu-based Linux distros, install with:" >&2
    echo "  sudo apt-get update && sudo apt-get install -y libwebkit2gtk-4.1-dev build-essential curl wget file libxdo-dev libssl-dev libayatana-appindicator3-dev librsvg2-dev patchelf" >&2
    exit 1
  fi

  (
    cd "${ROOT_DIR}/apps/symphony-app"
    if [[ ! -d node_modules/.bin ]]; then
      npm install
    fi
    npm run build
  )

  (
    cd "${ROOT_DIR}"
    cargo build --target "${TARGET}" ${PROFILE_FLAG} -p symphony-app --features custom-protocol
  )
fi

echo "==> Linux (${TARGET}) build complete."
