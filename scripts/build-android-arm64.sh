#!/usr/bin/env bash
set -euo pipefail

# Cross-platform Android 12+ (arm64-v8a / aarch64-linux-android) build script for Symphony (PLAN.md Phase 5).
# Usage:
#   ./scripts/build-android-arm64.sh [--release] [--rust-only]
#
# Builds:
#   1. Tauri v2 responsive mobile frontend (React 19 + TypeScript + Tailwind v4)
#   2. Rust core/mesh/idle/inference/orchestrator shared library (`libsymphony_app_lib.so`, arm64-v8a)
#   3. C++17 NDK/JNI llama.cpp shared library (`libsymphony_llama_jni.so`, arm64-v8a via CMake)
#   4. Kotlin Foreground Service + AndroidKeyStore + IdleLockController APK (`arm64-v8a`, minSdk 31)

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
export PATH="$HOME/.cargo/bin:$HOME/.local/bin:/opt/homebrew/bin:$PATH"

BUILD_MODE="debug"
RUST_ONLY=0

for arg in "$@"; do
  case "$arg" in
    --release)
      BUILD_MODE="release"
      ;;
    --debug)
      BUILD_MODE="debug"
      ;;
    --rust-only)
      RUST_ONLY=1
      ;;
    *)
      echo "Unknown argument: $arg" >&2
      echo "Usage: $0 [--debug|--release] [--rust-only]" >&2
      exit 1
      ;;
  esac
done

# 1. Resolve Android SDK
if [[ -z "${ANDROID_HOME:-}" ]]; then
  if [[ -n "${ANDROID_SDK_ROOT:-}" && -d "${ANDROID_SDK_ROOT}" ]]; then
    export ANDROID_HOME="${ANDROID_SDK_ROOT}"
  elif [[ -d "$HOME/Library/Android/sdk" ]]; then
    export ANDROID_HOME="$HOME/Library/Android/sdk"
  elif [[ -d "$HOME/Android/Sdk" ]]; then
    export ANDROID_HOME="$HOME/Android/Sdk"
  else
    echo "ERROR: ANDROID_HOME not found. Install Android SDK via 'android sdk install ...' or set ANDROID_HOME." >&2
    exit 1
  fi
fi
export ANDROID_SDK_ROOT="${ANDROID_HOME}"

# 2. Resolve Android NDK
if [[ -z "${NDK_HOME:-}" ]]; then
  if [[ -d "${ANDROID_HOME}/ndk" ]]; then
    LATEST_NDK="$(ls -1 "${ANDROID_HOME}/ndk" | sort -V | tail -n 1 || true)"
    if [[ -n "${LATEST_NDK}" && -d "${ANDROID_HOME}/ndk/${LATEST_NDK}" ]]; then
      export NDK_HOME="${ANDROID_HOME}/ndk/${LATEST_NDK}"
    fi
  fi
fi
if [[ -z "${NDK_HOME:-}" || ! -d "${NDK_HOME}" ]]; then
  echo "ERROR: Android NDK not found under ${ANDROID_HOME}/ndk. Install with 'android sdk install ndk/26.0.10792818'." >&2
  exit 1
fi

# 3. Resolve JDK 21 / 17 compatible with Android Gradle Plugin
if [[ -z "${JAVA_HOME:-}" || "${JAVA_HOME}" == *"/27."* ]]; then
  if [[ -d "$HOME/.local/share/mise/installs/java" ]]; then
    JDK21_DIR="$(ls -1d "$HOME/.local/share/mise/installs/java"/21* 2>/dev/null | sort -V | tail -n 1 || true)"
    if [[ -n "${JDK21_DIR}" && -d "${JDK21_DIR}" ]]; then
      export JAVA_HOME="${JDK21_DIR}"
    fi
  fi
fi
if [[ -n "${JAVA_HOME:-}" ]]; then
  export PATH="${JAVA_HOME}/bin:${PATH}"
fi

rustup target add aarch64-linux-android >/dev/null 2>&1 || true

# Locate NDK LLVM prebuilt toolchain directory (macOS arm64/x86_64 or Linux x86_64)
PREBUILT_DIR="$(ls -1d "${NDK_HOME}/toolchains/llvm/prebuilt/"* | head -n 1)"
NDK_BIN="${PREBUILT_DIR}/bin"

export CC_aarch64_linux_android="${NDK_BIN}/aarch64-linux-android31-clang"
export CXX_aarch64_linux_android="${NDK_BIN}/aarch64-linux-android31-clang++"
export AR_aarch64_linux_android="${NDK_BIN}/llvm-ar"
export CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER="${NDK_BIN}/aarch64-linux-android31-clang"

if [[ "${RUST_ONLY}" -eq 1 ]]; then
  echo "==> Cross-compiling Rust Android arm64-v8a library (aarch64-linux-android, ${BUILD_MODE})..."
  PROFILE_ARG=""
  [[ "${BUILD_MODE}" == "release" ]] && PROFILE_ARG="--release"
  (
    cd "${ROOT_DIR}"
    cargo build --target aarch64-linux-android ${PROFILE_ARG} -p symphony-app
  )
  echo "==> Built target/aarch64-linux-android/${BUILD_MODE}/libsymphony_app_lib.so"
  exit 0
fi

echo "==> Building Tauri v2 Android APK (arm64-v8a, mode=${BUILD_MODE})..."
echo "    ANDROID_HOME=${ANDROID_HOME}"
echo "    NDK_HOME=${NDK_HOME}"
echo "    JAVA_HOME=${JAVA_HOME:-system}"

LLAMA_CPP_TAG="${SYMPHONY_LLAMA_CPP_TAG:-v1.1.1}"
LLAMA_CPP_CHECKOUT="${ROOT_DIR}/third_party/llama.cpp"
if [[ -z "${LLAMA_CPP_DIR:-}" && ! -f "${LLAMA_CPP_CHECKOUT}/CMakeLists.txt" ]]; then
  echo "==> Fetching upstream llama.cpp (${LLAMA_CPP_TAG}) into third_party/llama.cpp..."
  mkdir -p "${ROOT_DIR}/third_party"
  git clone --depth 1 --branch "${LLAMA_CPP_TAG}" https://github.com/ggml-org/llama.cpp.git "${LLAMA_CPP_CHECKOUT}"
fi

TAURI_DEBUG_FLAG="--debug"
if [[ "${BUILD_MODE}" == "release" ]]; then
  TAURI_DEBUG_FLAG=""
fi

(
  cd "${ROOT_DIR}/apps/symphony-app"
  if [[ ! -d node_modules ]]; then
    npm install
  fi
  npx tauri android build --apk --target aarch64 ${TAURI_DEBUG_FLAG} --ci
)

echo "==> Running Kotlin/Android JUnit policy verification (testDebugUnitTest)..."
(
  cd "${ROOT_DIR}/apps/symphony-app/src-tauri/gen/android"
  ./gradlew testDebugUnitTest --no-daemon
)

APK_FOUND="$(find "${ROOT_DIR}/apps/symphony-app/src-tauri/gen/android/app/build/outputs/apk" -name "*.apk" | sort | tail -n 1 || true)"
if [[ -n "${APK_FOUND}" ]]; then
  echo "==> Android arm64-v8a APK packaged successfully: ${APK_FOUND}"
else
  echo "ERROR: Gradle build finished without producing an .apk artifact" >&2
  exit 1
fi
