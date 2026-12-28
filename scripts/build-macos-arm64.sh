#!/usr/bin/env bash
set -euo pipefail

# Cross-platform build script for macOS Apple Silicon (aarch64-apple-darwin).
# Usage:
#   ./scripts/build-macos-arm64.sh [--release] [--bundle-app]

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
export PATH="$HOME/.cargo/bin:/opt/homebrew/bin:$PATH"

TARGET="aarch64-apple-darwin"
PROFILE_FLAG=""
BUNDLE_APP=0

for arg in "$@"; do
  case "$arg" in
    --release)
      PROFILE_FLAG="--release"
      ;;
    --bundle-app)
      BUNDLE_APP=1
      ;;
    *)
      echo "Unknown argument: $arg" >&2
      echo "Usage: $0 [--release] [--bundle-app]" >&2
      exit 1
      ;;
  esac
done

echo "==> Ensuring Rust target ${TARGET} is installed..."
rustup target add "${TARGET}"

echo "==> Building frontend assets (apps/symphony-app)..."
(
  cd "${ROOT_DIR}/apps/symphony-app"
  if [[ ! -d node_modules ]]; then
    npm install
  fi
  npm run build
)

echo "==> Compiling Symphony workspace binaries for ${TARGET}..."
(
  cd "${ROOT_DIR}"
  cargo build --target "${TARGET}" ${PROFILE_FLAG} -p symphony-core -p symphony-daemon -p symphony-app --features symphony-app/custom-protocol
)

if [[ "${BUNDLE_APP}" -eq 1 ]]; then
  echo "==> Building bundled llama-server (Metal) for ${TARGET}..."
  "${ROOT_DIR}/scripts/build-llama-server-macos.sh"

  echo "==> Creating macOS Tauri .app bundle (with bundled llama-server)..."
  (
    cd "${ROOT_DIR}/apps/symphony-app"
    npx tauri build --target "${TARGET}" --config src-tauri/tauri.macos.bundle.conf.json
  )
fi

echo "==> macOS (${TARGET}) build complete."
