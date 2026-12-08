#!/usr/bin/env bash
set -euo pipefail

# User-space `systemd --user` installer for Linux (x86_64 and arm64).
# Installs cleanly in `~/.config/systemd/user` without requiring root privileges.
#
# Usage:
#   ./packaging/linux/install-linux-user-service.sh --flatpak [bundle.flatpak]
#   ./packaging/linux/install-linux-user-service.sh --appimage <path/to/Symphony-x86_64.AppImage>
#   ./packaging/linux/install-linux-user-service.sh --native [path/to/symphony-daemon]
#   ./packaging/linux/install-linux-user-service.sh --uninstall

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
SYSTEMD_USER_DIR="${HOME}/.config/systemd/user"
UNIT_DEST="${SYSTEMD_USER_DIR}/symphony-daemon.service"

MODE="${1:---flatpak}"

case "${MODE}" in
  --flatpak)
    BUNDLE_PATH="${2:-}"
    if [[ -n "${BUNDLE_PATH}" ]]; then
      echo "==> Installing Symphony Flatpak bundle (--user): ${BUNDLE_PATH}"
      flatpak install --user -y "${BUNDLE_PATH}"
    fi
    mkdir -p "${SYSTEMD_USER_DIR}"
    cp "${SCRIPT_DIR}/symphony-daemon-flatpak.service" "${UNIT_DEST}"
    systemctl --user daemon-reload
    systemctl --user enable --now symphony-daemon.service
    echo "==> Enabled symphony-daemon.service (Flatpak) in user space."
    ;;

  --appimage)
    APPIMAGE_SRC="${2:-}"
    if [[ -z "${APPIMAGE_SRC}" || ! -f "${APPIMAGE_SRC}" ]]; then
      echo "Usage: $0 --appimage <path/to/Symphony-x86_64.AppImage>" >&2
      exit 1
    fi
    mkdir -p "${HOME}/Applications" "${SYSTEMD_USER_DIR}"
    DEST_APPIMAGE="${HOME}/Applications/Symphony-x86_64.AppImage"
    if [[ "$(cd "$(dirname "${APPIMAGE_SRC}")" && pwd)/$(basename "${APPIMAGE_SRC}")" != "${DEST_APPIMAGE}" ]]; then
      cp "${APPIMAGE_SRC}" "${DEST_APPIMAGE}"
    fi
    chmod +x "${DEST_APPIMAGE}"
    cp "${SCRIPT_DIR}/symphony-daemon-appimage.service" "${UNIT_DEST}"
    systemctl --user daemon-reload
    systemctl --user enable --now symphony-daemon.service
    echo "==> Installed ${DEST_APPIMAGE} and enabled symphony-daemon.service."
    ;;

  --native)
    DAEMON_SRC="${2:-}"
    mkdir -p "${HOME}/.local/bin" "${SYSTEMD_USER_DIR}"
    if [[ -n "${DAEMON_SRC}" ]]; then
      cp "${DAEMON_SRC}" "${HOME}/.local/bin/symphony-daemon"
      chmod +x "${HOME}/.local/bin/symphony-daemon"
    fi
    cp "${SCRIPT_DIR}/symphony-daemon-native.service" "${UNIT_DEST}"
    systemctl --user daemon-reload
    systemctl --user enable --now symphony-daemon.service
    echo "==> Enabled symphony-daemon.service (native) in user space."
    ;;

  --uninstall)
    systemctl --user disable --now symphony-daemon.service >/dev/null 2>&1 || true
    rm -f "${UNIT_DEST}"
    systemctl --user daemon-reload >/dev/null 2>&1 || true
    echo "==> Removed user-space symphony-daemon.service."
    ;;

  *)
    echo "Unknown option: ${MODE}" >&2
    echo "Usage: $0 [--flatpak [bundle.flatpak] | --appimage <AppImage> | --native [daemon-bin] | --uninstall]" >&2
    exit 1
    ;;
esac
