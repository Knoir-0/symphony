#!/usr/bin/env bash
set -euo pipefail

# Builds a self-contained macOS Apple Silicon (arm64) `llama-server` binary with
# Metal compute + embedded Metal shader library from `third_party/llama.cpp`
# and stages it as a Tauri externalBin sidecar for `.app` bundling.
#
# Usage:
#   ./scripts/build-llama-server-macos.sh [--install-local]

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
LLAMA_DIR="${ROOT_DIR}/third_party/llama.cpp"
BUILD_DIR="${LLAMA_DIR}/build-macos-arm64"
LLAMA_CPP_TAG="${LLAMA_CPP_TAG:-v1.1.1}"
SIDECAR_DIR="${ROOT_DIR}/apps/symphony-app/src-tauri/binaries"
SIDECAR_BIN="${SIDECAR_DIR}/llama-server-aarch64-apple-darwin"
INSTALL_LOCAL=0

for arg in "$@"; do
  case "$arg" in
    --install-local)
      INSTALL_LOCAL=1
      ;;
    *)
      echo "Unknown argument: $arg" >&2
      echo "Usage: $0 [--install-local]" >&2
      exit 1
      ;;
  esac
done

if [[ "$(uname -s)" != "Darwin" ]]; then
  echo "build-llama-server-macos.sh must be run on macOS." >&2
  exit 1
fi

if ! command -v cmake >/dev/null 2>&1; then
  echo "Missing cmake. Install with: brew install cmake" >&2
  exit 1
fi

if [[ ! -f "${LLAMA_DIR}/CMakeLists.txt" ]]; then
  echo "==> Fetching llama.cpp (${LLAMA_CPP_TAG}) into third_party/llama.cpp..."
  mkdir -p "$(dirname "${LLAMA_DIR}")"
  git clone --depth 1 --branch "${LLAMA_CPP_TAG}" https://github.com/ggml-org/llama.cpp.git "${LLAMA_DIR}"
fi

echo "==> Configuring llama-server (macOS arm64, Metal, static)..."
cmake -S "${LLAMA_DIR}" -B "${BUILD_DIR}" \
  -DCMAKE_BUILD_TYPE=Release \
  -DCMAKE_OSX_ARCHITECTURES=arm64 \
  -DGGML_METAL=ON \
  -DGGML_METAL_EMBED_LIBRARY=ON \
  -DGGML_NATIVE=OFF \
  -DBUILD_SHARED_LIBS=OFF \
  -DLLAMA_OPENSSL=OFF \
  -DLLAMA_BUILD_TOOLS=ON \
  -DLLAMA_BUILD_SERVER=ON \
  -DLLAMA_BUILD_TESTS=OFF \
  -DLLAMA_BUILD_EXAMPLES=OFF \
  -DLLAMA_BUILD_APP=OFF \
  -DLLAMA_BUILD_UI=OFF \
  -DLLAMA_USE_PREBUILT_UI=OFF

JOBS="$(sysctl -n hw.ncpu 2>/dev/null || echo 4)"
echo "==> Compiling llama-server (${JOBS} jobs)..."
cmake --build "${BUILD_DIR}" --target llama-server -j "${JOBS}"

mkdir -p "${SIDECAR_DIR}"
install -m 755 "${BUILD_DIR}/bin/llama-server" "${SIDECAR_BIN}"
echo "==> Staged macOS sidecar binary at ${SIDECAR_BIN}"

if [[ "${INSTALL_LOCAL}" -eq 1 ]]; then
  LOCAL_BIN_DIR="${SYMPHONY_DATA_ROOT:-$HOME/Library/Application Support/dev.symphony.symphony}/data/bin"
  mkdir -p "${LOCAL_BIN_DIR}"
  install -m 755 "${SIDECAR_BIN}" "${LOCAL_BIN_DIR}/llama-server"
  echo "==> Installed local Symphony-managed binary at ${LOCAL_BIN_DIR}/llama-server"
fi
