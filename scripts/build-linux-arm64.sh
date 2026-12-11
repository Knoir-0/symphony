#!/usr/bin/env bash
set -euo pipefail

# Cross-platform build script for Linux arm64 (aarch64-unknown-linux-gnu).
# Supports standard 64-bit ARM Linux distributions (Debian, Ubuntu, Fedora, etc.).
#
# Usage:
#   ./scripts/build-linux-arm64.sh [--release] [--docker] [--headless-only]
#
# Notes:
# - On native Linux aarch64: builds `symphony-daemon` and, unless
#   `--headless-only` is passed or WebKitGTK is absent, the Tauri v2 `symphony-app`.
# - On macOS or Linux x86_64 hosts: cross-compiles real `aarch64-unknown-linux-gnu` ELF binaries
#   via `cargo-zigbuild` (recommended), `aarch64-linux-gnu-gcc`, or Docker (`--docker` linux/arm64).

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
export PATH="$HOME/.cargo/bin:/opt/homebrew/bin:$PATH"

TARGET="aarch64-unknown-linux-gnu"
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
HOST_ARCH="$(uname -m)"

if [[ "${USE_DOCKER}" -eq 1 ]]; then
  echo "==> Building Linux arm64 (${TARGET}) workspace inside Docker (linux/arm64)..."
  docker run --rm --platform linux/arm64 \
    -v "${ROOT_DIR}:/workspace" \
    -w /workspace \
    rust:1.85-bookworm \
    bash -c "cargo build --target ${TARGET} ${PROFILE_FLAG} -p symphony-core -p symphony-mesh -p symphony-inference -p symphony-idle -p symphony-orchestrator -p symphony-exec -p symphony-daemon"
  echo "==> Docker Linux (${TARGET}) headless build complete."
  exit 0
fi

rustup target add "${TARGET}"

if [[ "${HOST_OS}" != "Linux" || ( "${HOST_ARCH}" != "aarch64" && "${HOST_ARCH}" != "arm64" ) ]]; then
  echo "==> Host is ${HOST_OS}/${HOST_ARCH}; cross-compiling Linux arm64 crates for ${TARGET}..."
  if command -v cargo-zigbuild >/dev/null 2>&1 && command -v zig >/dev/null 2>&1; then
    (
      cd "${ROOT_DIR}"
      cargo zigbuild --target "${TARGET}" ${PROFILE_FLAG} \
        -p symphony-core -p symphony-mesh -p symphony-inference \
        -p symphony-idle -p symphony-orchestrator -p symphony-exec -p symphony-daemon
    )
    echo "==> Cross-compiled Linux arm64 (${TARGET}) ELF binaries via cargo-zigbuild."
  elif command -v aarch64-linux-gnu-gcc >/dev/null 2>&1; then
    (
      cd "${ROOT_DIR}"
      CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER=aarch64-linux-gnu-gcc \
        cargo build --target "${TARGET}" ${PROFILE_FLAG} \
        -p symphony-core -p symphony-mesh -p symphony-inference \
        -p symphony-idle -p symphony-orchestrator -p symphony-exec -p symphony-daemon
    )
    echo "==> Cross-compiled Linux arm64 (${TARGET}) ELF binaries via aarch64-linux-gnu-gcc."
  else
    echo "Cross-compiling C/ASM dependencies (ring, libsqlite3) from ${HOST_OS}/${HOST_ARCH} to ${TARGET} requires:" >&2
    echo "  1. Zig cross-linker: brew install zig cargo-zigbuild" >&2
    echo "  2. GNU cross-toolchain: apt-get install gcc-aarch64-linux-gnu" >&2
    echo "  3. Running Docker Desktop / OrbStack and passing --docker" >&2
    exit 1
  fi
  exit 0
fi

# Native Linux aarch64 host
echo "==> Building headless crates & symphony-daemon natively on Linux (${TARGET})..."
(
  cd "${ROOT_DIR}"
  cargo build --target "${TARGET}" ${PROFILE_FLAG} \
    -p symphony-core -p symphony-mesh -p symphony-inference \
    -p symphony-idle -p symphony-orchestrator -p symphony-exec -p symphony-daemon
)

if [[ "${HEADLESS_ONLY}" -eq 0 ]]; then
  echo "==> Checking Linux ARM64 WebKitGTK / Tauri v2 system headers..."
  if ! pkg-config --exists webkit2gtk-4.1; then
    echo "Note: webkit2gtk-4.1 headers not found (typical on headless Linux arm64 systems)." >&2
    echo "Headless symphony-daemon built cleanly! To also build the desktop UI on Pi 5 Desktop, run:" >&2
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

echo "==> Linux arm64 (${TARGET}) build complete."
