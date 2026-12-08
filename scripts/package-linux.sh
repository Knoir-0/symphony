#!/usr/bin/env bash
set -euo pipefail

# Linux Packaging & Validation Script (x86_64 & aarch64 Flatpak, AppImage, systemd --user)
#
# Modes:
#   ./scripts/package-linux.sh --validate                      # Validates Flatpak manifest, AppImage AppRun & systemd units
#   ./scripts/package-linux.sh --flatpak [--arch x86_64|aarch64] # Builds `dev.knoir.symphony` Flatpak bundle
#   ./scripts/package-linux.sh --appimage                      # Stages AppDir (`symphony-app` + `symphony-daemon`) and packages `Symphony-x86_64.AppImage`

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
MANIFEST="${ROOT_DIR}/packaging/flatpak/dev.knoir.symphony.yml"
DESKTOP_FILE="${ROOT_DIR}/packaging/flatpak/dev.knoir.symphony.desktop"
METAINFO_FILE="${ROOT_DIR}/packaging/flatpak/dev.knoir.symphony.metainfo.xml"
ENTRYPOINT_SH="${ROOT_DIR}/packaging/flatpak/symphony-entrypoint.sh"
APPRUN_SH="${ROOT_DIR}/packaging/appimage/AppRun"
FLATPAK_UNIT="${ROOT_DIR}/packaging/linux/symphony-daemon-flatpak.service"
APPIMAGE_UNIT="${ROOT_DIR}/packaging/linux/symphony-daemon-appimage.service"
NATIVE_UNIT="${ROOT_DIR}/packaging/linux/symphony-daemon-native.service"
INSTALLER_SH="${ROOT_DIR}/packaging/linux/install-linux-user-service.sh"
DIST_DIR="${ROOT_DIR}/target/linux-dist"

MODE="${1:---validate}"
ARCH_ARG="$(uname -m)"
if [[ "${ARCH_ARG}" == "arm64" ]]; then
  ARCH_ARG="aarch64"
fi
if [[ "${2:-}" == "--arch" && -n "${3:-}" ]]; then
  ARCH_ARG="$3"
fi

validate_assets() {
  echo "==> Validating Linux Flatpak (x86_64/aarch64), AppImage, and systemd --user packaging..."
  for f in "${MANIFEST}" "${DESKTOP_FILE}" "${METAINFO_FILE}" "${ENTRYPOINT_SH}" "${APPRUN_SH}" "${FLATPAK_UNIT}" "${APPIMAGE_UNIT}" "${NATIVE_UNIT}" "${INSTALLER_SH}"; do
    if [[ ! -f "${f}" ]]; then
      echo "Missing required packaging file: ${f}" >&2
      exit 1
    fi
  done

  bash -n "${ENTRYPOINT_SH}"
  bash -n "${APPRUN_SH}"
  bash -n "${INSTALLER_SH}"

  python3 - "${MANIFEST}" "${METAINFO_FILE}" "${DESKTOP_FILE}" "${FLATPAK_UNIT}" "${APPIMAGE_UNIT}" "${NATIVE_UNIT}" <<'PY'
import pathlib, sys, xml.etree.ElementTree as ET

manifest_path, metainfo_path, desktop_path, fp_unit_path, ai_unit_path, native_unit_path = [
    pathlib.Path(p) for p in sys.argv[1:7]
]

manifest = manifest_path.read_text()
required_manifest_tokens = [
    "id: dev.knoir.symphony",
    "name: llama-cpp-vulkan",
    "buildsystem: cmake-ninja",
    "-DGGML_VULKAN=ON",
    "-DGGML_NATIVE=OFF",
    "-DLLAMA_BUILD_SERVER=ON",
    "https://github.com/ggml-org/llama.cpp.git",
    "--device=dri",
    "--talk-name=org.freedesktop.UPower",
    "--talk-name=org.freedesktop.login1",
    "--talk-name=org.freedesktop.ScreenSaver",
    "--filesystem=~/.steam/registry.vdf:ro",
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

ai_unit = ai_unit_path.read_text()
assert "Symphony-x86_64.AppImage\" --daemon" in ai_unit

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
    if ! command -v flatpak-builder >/dev/null 2>&1; then
      echo "flatpak-builder is required to build the Flatpak bundle on Linux." >&2
      echo "Install org.gnome.Sdk//47, org.freedesktop.Sdk.Extension.rust-stable//24.08, and org.freedesktop.Sdk.Extension.node20//24.08." >&2
      exit 1
    fi
    mkdir -p "${DIST_DIR}"
    BUILD_DIR="${DIST_DIR}/flatpak-build-${ARCH_ARG}"
    REPO_DIR="${DIST_DIR}/flatpak-repo"
    BUNDLE_OUT="${DIST_DIR}/symphony-linux-${ARCH_ARG}.flatpak"

    flatpak-builder --force-clean --user --arch="${ARCH_ARG}" --repo="${REPO_DIR}" "${BUILD_DIR}" "${MANIFEST}"
    flatpak build-bundle --arch="${ARCH_ARG}" "${REPO_DIR}" "${BUNDLE_OUT}" dev.knoir.symphony
    echo "==> Built Linux (${ARCH_ARG}) Flatpak bundle: ${BUNDLE_OUT}"
    ;;

  --appimage)
    validate_assets
    if [[ "$(uname -s)" != "Linux" ]]; then
      echo "--appimage build must be executed on a Linux x86_64 host." >&2
      exit 1
    fi
    "${ROOT_DIR}/scripts/build-linux-x86_64.sh" --release
    mkdir -p "${DIST_DIR}"
    APPDIR="${DIST_DIR}/Symphony.AppDir"
    rm -rf "${APPDIR}"
    mkdir -p "${APPDIR}/usr/bin" "${APPDIR}/usr/share/applications" "${APPDIR}/usr/share/icons/hicolor/128x128/apps"

    cp "${ROOT_DIR}/target/x86_64-unknown-linux-gnu/release/symphony-daemon" "${APPDIR}/usr/bin/symphony-daemon"
    cp "${ROOT_DIR}/target/x86_64-unknown-linux-gnu/release/symphony-app" "${APPDIR}/usr/bin/symphony-app"
    cp "${APPRUN_SH}" "${APPDIR}/AppRun"
    chmod +x "${APPDIR}/AppRun" "${APPDIR}/usr/bin/symphony-daemon" "${APPDIR}/usr/bin/symphony-app"

    sed 's|Exec=symphony-entrypoint.sh %U|Exec=AppRun %U|' "${DESKTOP_FILE}" > "${APPDIR}/dev.knoir.symphony.desktop"
    cp "${APPDIR}/dev.knoir.symphony.desktop" "${APPDIR}/usr/share/applications/dev.knoir.symphony.desktop"
    cp "${ROOT_DIR}/apps/symphony-app/src-tauri/icons/128x128.png" "${APPDIR}/dev.knoir.symphony.png"
    cp "${ROOT_DIR}/apps/symphony-app/src-tauri/icons/128x128.png" "${APPDIR}/usr/share/icons/hicolor/128x128/apps/dev.knoir.symphony.png"

    if command -v appimagetool >/dev/null 2>&1; then
      ARCH=x86_64 appimagetool "${APPDIR}" "${DIST_DIR}/Symphony-x86_64.AppImage"
      echo "==> Built ${DIST_DIR}/Symphony-x86_64.AppImage"
    else
      echo "==> Staged AppDir at ${APPDIR} (install appimagetool to emit final .AppImage)."
    fi
    ;;

  *)
    echo "Unknown mode: ${MODE}" >&2
    echo "Usage: $0 [--validate | --flatpak [--arch x86_64|aarch64] | --appimage]" >&2
    exit 1
    ;;
esac
