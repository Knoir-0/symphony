#!/usr/bin/env bash
set -euo pipefail

export PATH="/app/bin:${PATH}"
export LD_LIBRARY_PATH="/app/lib:${LD_LIBRARY_PATH:-}"

if [[ "${1:-}" == "--daemon" ]]; then
  shift
  exec /app/bin/symphony-daemon "$@"
fi

# Work around WebKitGTK 4.1 DMA-BUF / GBM crashes on Wayland, Gamescope, and AMD RADV (SteamOS).
export WEBKIT_DISABLE_DMABUF_RENDERER="${WEBKIT_DISABLE_DMABUF_RENDERER:-1}"

exec /app/bin/symphony-app "$@"
