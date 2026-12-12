#!/usr/bin/env bash
set -euo pipefail

# Linux Packaging & Validation Script (x86_64 & aarch64 Flatpak, systemd --user)
#
# Modes:
#   ./scripts/package-linux.sh --validate                                   # Validates Flatpak manifest & systemd units
#   ./scripts/package-linux.sh --flatpak [--arch x86_64|aarch64] [--docker] # Builds `dev.knoir.symphony` Flatpak bundle

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
MANIFEST="${ROOT_DIR}/packaging/flatpak/dev.knoir.symphony.yml"
DESKTOP_FILE="${ROOT_DIR}/packaging/flatpak/dev.knoir.symphony.desktop"
METAINFO_FILE="${ROOT_DIR}/packaging/flatpak/dev.knoir.symphony.metainfo.xml"
ENTRYPOINT_SH="${ROOT_DIR}/packaging/flatpak/symphony-entrypoint.sh"
FLATPAK_UNIT="${ROOT_DIR}/packaging/linux/symphony-daemon-flatpak.service"
NATIVE_UNIT="${ROOT_DIR}/packaging/linux/symphony-daemon-native.service"
INSTALLER_SH="${ROOT_DIR}/packaging/linux/install-linux-user-service.sh"
DOCKERFILE_DIR="${ROOT_DIR}/packaging/linux"
DOCKERFILE_PATH="${DOCKERFILE_DIR}/Dockerfile"
DIST_DIR="${ROOT_DIR}/target/linux-dist"

MODE="--validate"
USE_DOCKER=0
JOBS_ARG="${FLATPAK_JOBS:-}"
ARCH_ARG="$(uname -m)"
if [[ "${ARCH_ARG}" == "arm64" ]]; then
  ARCH_ARG="aarch64"
fi

usage() {
  echo "Usage: $0 [--validate | --flatpak [--arch x86_64|aarch64] [--jobs N]] [--docker]" >&2
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    --validate|--flatpak)
      MODE="$1"
      shift
      ;;
    --docker)
      USE_DOCKER=1
      shift
      ;;
    --jobs)
      if [[ -z "${2:-}" ]]; then
        echo "Missing value for --jobs (expected positive integer)" >&2
        usage
        exit 1
      fi
      JOBS_ARG="$2"
      shift 2
      ;;
    --jobs=*)
      JOBS_ARG="${1#--jobs=}"
      shift
      ;;
    --arch)
      if [[ -z "${2:-}" ]]; then
        echo "Missing value for --arch (expected x86_64 or aarch64)" >&2
        usage
        exit 1
      fi
      ARCH_ARG="$2"
      shift 2
      ;;
    --arch=*)
      ARCH_ARG="${1#--arch=}"
      shift
      ;;
    -h|--help)
      usage
      exit 0
      ;;
    *)
      echo "Unknown argument: $1" >&2
      usage
      exit 1
      ;;
  esac
done

if [[ "${ARCH_ARG}" == "arm64" ]]; then
  ARCH_ARG="aarch64"
fi
if [[ "${ARCH_ARG}" != "x86_64" && "${ARCH_ARG}" != "aarch64" ]]; then
  echo "Unsupported architecture: ${ARCH_ARG} (expected x86_64 or aarch64)" >&2
  exit 1
fi
if [[ -n "${JOBS_ARG}" ]] && ! [[ "${JOBS_ARG}" =~ ^[1-9][0-9]*$ ]]; then
  echo "Invalid --jobs value: ${JOBS_ARG} (expected positive integer)" >&2
  exit 1
fi

compute_flatpak_jobs() {
  if [[ -n "${JOBS_ARG}" ]]; then
    echo "${JOBS_ARG}"
    return
  fi
  local cpus=1
  if command -v nproc >/dev/null 2>&1; then
    cpus="$(nproc)"
  fi
  local mem_jobs="${cpus}"
  if [[ -r /proc/meminfo ]]; then
    local mem_kb
    mem_kb="$(awk '/^MemTotal:/ { print $2; exit }' /proc/meminfo)"
    if [[ -n "${mem_kb}" && "${mem_kb}" -gt 0 ]]; then
      # Budget ~3 GiB RAM per parallel compiler job to avoid OOM-killing heavy C++/Rust
      # translation units (e.g. llama.cpp's ggml-vulkan.cpp) inside Docker VMs.
      local mem_gib=$(( mem_kb / 1048576 ))
      mem_jobs=$(( mem_gib / 3 ))
      if [[ "${mem_jobs}" -lt 1 ]]; then
        mem_jobs=1
      fi
    fi
  fi
  if [[ "${mem_jobs}" -lt "${cpus}" ]]; then
    echo "${mem_jobs}"
  else
    echo "${cpus}"
  fi
}

require_docker() {
  if ! command -v docker >/dev/null 2>&1; then
    echo "Docker is required for --docker mode. Install Docker Desktop or OrbStack." >&2
    exit 1
  fi
  if ! docker info >/dev/null 2>&1; then
    echo "Docker daemon is not running. Start Docker Desktop or OrbStack and retry." >&2
    exit 1
  fi
  if [[ ! -f "${DOCKERFILE_PATH}" ]]; then
    echo "Missing Linux packaging Dockerfile: ${DOCKERFILE_PATH}" >&2
    exit 1
  fi
}

validate_assets() {
  echo "==> Validating Linux Flatpak (x86_64/aarch64) and systemd --user packaging..."
  for f in "${MANIFEST}" "${DESKTOP_FILE}" "${METAINFO_FILE}" "${ENTRYPOINT_SH}" "${FLATPAK_UNIT}" "${NATIVE_UNIT}" "${INSTALLER_SH}"; do
    if [[ ! -f "${f}" ]]; then
      echo "Missing required packaging file: ${f}" >&2
      exit 1
    fi
  done

  bash -n "${ENTRYPOINT_SH}"
  bash -n "${INSTALLER_SH}"

  python3 - "${MANIFEST}" "${METAINFO_FILE}" "${DESKTOP_FILE}" "${FLATPAK_UNIT}" "${NATIVE_UNIT}" <<'PY'
import pathlib, sys, xml.etree.ElementTree as ET

manifest_path, metainfo_path, desktop_path, fp_unit_path, native_unit_path = [
    pathlib.Path(p) for p in sys.argv[1:6]
]

manifest = manifest_path.read_text()
required_manifest_tokens = [
    "id: dev.knoir.symphony",
    "name: llama-cpp-vulkan",
    "buildsystem: cmake-ninja",
    "-DGGML_VULKAN=ON",
    "-DGGML_NATIVE=OFF",
    "-DLLAMA_BUILD_TOOLS=ON",
    "-DLLAMA_BUILD_SERVER=ON",
    "install -Dm755 bin/llama-server /app/bin/llama-server",
    "https://github.com/ggml-org/llama.cpp.git",
    "--device=dri",
    "--talk-name=org.freedesktop.UPower",
    "--talk-name=org.freedesktop.login1",
    "--talk-name=org.freedesktop.ScreenSaver",
    "--filesystem=~/.steam/registry.vdf:ro",
    "custom-protocol",
]
for tok in required_manifest_tokens:
    assert tok in manifest, f"Flatpak manifest missing required token: {tok}"

tree = ET.parse(metainfo_path)
root = tree.getroot()
assert root.findtext("id") == "dev.knoir.symphony", "AppStream <id> mismatch"

desktop_txt = desktop_path.read_text()
assert "[Desktop Entry]" in desktop_txt and "Exec=symphony-entrypoint.sh" in desktop_txt

fp_unit = fp_unit_path.read_text()
assert "ExecStart=/usr/bin/flatpak run --command=symphony-daemon dev.knoir.symphony" in fp_unit
assert "IOSchedulingClass=idle" in fp_unit

native_unit = native_unit_path.read_text()
assert "ExecStart=%h/.local/bin/symphony-daemon" in native_unit
PY

  echo "==> Linux packaging validation passed!"
}

case "${MODE}" in
  --validate)
    validate_assets
    ;;

  --flatpak)
    validate_assets
    if [[ "${USE_DOCKER}" -eq 1 ]]; then
      require_docker
      if [[ "${ARCH_ARG}" == "x86_64" ]]; then
        DOCKER_PLATFORM="linux/amd64"
      else
        DOCKER_PLATFORM="linux/arm64"
      fi
      IMAGE_TAG="symphony-linux-flatpak:${ARCH_ARG}"
      echo "==> Building Docker Flatpak builder image (${IMAGE_TAG}, ${DOCKER_PLATFORM})..."
      docker build --platform "${DOCKER_PLATFORM}" --target flatpak -f "${DOCKERFILE_PATH}" -t "${IMAGE_TAG}" "${DOCKERFILE_DIR}"
      echo "==> Building Linux (${ARCH_ARG}) Flatpak bundle inside Docker..."
      DOCKER_CMD=(./scripts/package-linux.sh --flatpak --arch "${ARCH_ARG}")
      if [[ -n "${JOBS_ARG}" ]]; then
        DOCKER_CMD+=(--jobs "${JOBS_ARG}")
      fi
      docker run --rm --privileged --platform "${DOCKER_PLATFORM}" \
        -v "${ROOT_DIR}:/workspace" \
        -v "symphony-linux-flatpak-node-modules-${ARCH_ARG}:/workspace/apps/symphony-app/node_modules" \
        -w /workspace \
        "${IMAGE_TAG}" \
        "${DOCKER_CMD[@]}"
      exit 0
    fi
    if ! command -v flatpak-builder >/dev/null 2>&1; then
      echo "flatpak-builder is required to build the Flatpak bundle on Linux." >&2
      echo "Install org.gnome.Sdk//51, org.freedesktop.Sdk.Extension.rust-stable//26.08, and org.freedesktop.Sdk.Extension.node24//26.08." >&2
      echo "On macOS, pass --docker to build inside a Linux container." >&2
      exit 1
    fi
    mkdir -p "${DIST_DIR}"
    BUILD_DIR="${DIST_DIR}/flatpak-build-${ARCH_ARG}"
    REPO_DIR="${DIST_DIR}/flatpak-repo"
    BUNDLE_OUT="${DIST_DIR}/symphony-linux-${ARCH_ARG}.flatpak"
    RESOLVED_JOBS="$(compute_flatpak_jobs)"
    echo "==> Running flatpak-builder for ${ARCH_ARG} with --jobs=${RESOLVED_JOBS}..."

    flatpak-builder --force-clean --user --arch="${ARCH_ARG}" --jobs="${RESOLVED_JOBS}" --repo="${REPO_DIR}" "${BUILD_DIR}" "${MANIFEST}"
    flatpak build-bundle --arch="${ARCH_ARG}" "${REPO_DIR}" "${BUNDLE_OUT}" dev.knoir.symphony
    echo "==> Built Linux (${ARCH_ARG}) Flatpak bundle: ${BUNDLE_OUT}"
    ;;

  *)
    echo "Unknown mode: ${MODE}" >&2
    echo "Usage: $0 [--validate | --flatpak [--arch x86_64|aarch64]] [--docker]" >&2
    exit 1
    ;;
esac
