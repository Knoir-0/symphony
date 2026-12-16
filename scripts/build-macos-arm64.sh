#!/usr/bin/env bash
set -euo pipefail

# Cross-platform build script for macOS Apple Silicon (aarch64-apple-darwin).
# Builds the native `symphony-mlx-server` (`mlx-swift-lm`) sidecar, stages the
# version-matched `mlx.metallib`, compiles the frontend and Rust workspace, and
# optionally creates the signed/bundled Tauri `.app`/`.dmg`.
#
# Usage:
#   ./scripts/build-macos-arm64.sh [--release] [--bundle-app]

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
export PATH="$HOME/.cargo/bin:/opt/homebrew/bin:$PATH"

TARGET="aarch64-apple-darwin"
PROFILE_FLAG=""
BUNDLE_APP=0

# Official Apple mlx-metal 0.32.5 (macOS 14+ arm64) matching mlx-swift 0.33.1.
MLX_METAL_WHL_URL="https://files.pythonhosted.org/packages/82/9f/de0f97f5f59cef6335c5a22ce9f262da0f1743f70e7ab080286f5fb3bdee/mlx_metal-0.32.5-py3-none-macosx_14_0_arm64.whl"
MLX_METAL_WHL_SHA256="c662c3543b9c5da2cbe121269cdf099d14447a48dac2d4d3e96965df3629c787"
MLX_METALLIB_SHA256="ec8ff5107227f9f683f1d61c7940dbfc2a90fb199bf41dce11beb0db5393fca0"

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

echo "==> Building native MLX sidecar (native/symphony-mlx-server)..."
MLX_DIR="${ROOT_DIR}/native/symphony-mlx-server"
MLX_BIN="${MLX_DIR}/.build/release/symphony-mlx-server"
MLX_METALLIB="${MLX_DIR}/.build/release/mlx.metallib"
(
  cd "${MLX_DIR}"
  swift build -c release
)

if [[ ! -f "${MLX_METALLIB}" ]] || [[ "$(shasum -a 256 "${MLX_METALLIB}" | awk '{print $1}')" != "${MLX_METALLIB_SHA256}" ]]; then
  echo "==> Fetching SHA-256 verified mlx.metallib (MLX 0.32.5, macOS 14+ arm64)..."
  TMP_WHL="$(mktemp "${TMPDIR:-/tmp}/mlx_metal.XXXXXX.whl")"
  trap 'rm -f "${TMP_WHL}"' EXIT
  curl -fsSL "${MLX_METAL_WHL_URL}" -o "${TMP_WHL}"
  ACTUAL_WHL_SHA="$(shasum -a 256 "${TMP_WHL}" | awk '{print $1}')"
  if [[ "${ACTUAL_WHL_SHA}" != "${MLX_METAL_WHL_SHA256}" ]]; then
    echo "ERROR: mlx-metal wheel SHA-256 mismatch: expected ${MLX_METAL_WHL_SHA256}, got ${ACTUAL_WHL_SHA}" >&2
    exit 1
  fi
  unzip -p "${TMP_WHL}" "mlx/lib/mlx.metallib" > "${MLX_METALLIB}"
  ACTUAL_LIB_SHA="$(shasum -a 256 "${MLX_METALLIB}" | awk '{print $1}')"
  if [[ "${ACTUAL_LIB_SHA}" != "${MLX_METALLIB_SHA256}" ]]; then
    echo "ERROR: extracted mlx.metallib SHA-256 mismatch: expected ${MLX_METALLIB_SHA256}, got ${ACTUAL_LIB_SHA}" >&2
    exit 1
  fi
  rm -f "${TMP_WHL}"
  trap - EXIT
fi

echo "==> Staging symphony-mlx-server + mlx.metallib for Tauri bundle..."
MACOS_RES_DIR="${ROOT_DIR}/apps/symphony-app/src-tauri/resources/macos"
mkdir -p "${MACOS_RES_DIR}"
cp -f "${MLX_BIN}" "${MACOS_RES_DIR}/symphony-mlx-server"
chmod +x "${MACOS_RES_DIR}/symphony-mlx-server"
cp -f "${MLX_METALLIB}" "${MACOS_RES_DIR}/mlx.metallib"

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
  echo "==> Creating macOS Tauri .app bundle..."
  (
    cd "${ROOT_DIR}/apps/symphony-app"
    npx tauri build --target "${TARGET}"
  )
fi

echo "==> macOS (${TARGET}) build complete."
