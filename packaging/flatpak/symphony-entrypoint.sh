#!/usr/bin/env bash
set -euo pipefail

export PATH="/app/bin:${PATH}"
export LD_LIBRARY_PATH="/app/lib:${LD_LIBRARY_PATH:-}"

if [[ "${1:-}" == "--daemon" ]]; then
  shift
  exec /app/bin/symphony-daemon "$@"
fi

exec /app/bin/symphony-app "$@"
