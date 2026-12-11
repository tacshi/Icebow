#!/usr/bin/env bash
set -euo pipefail
source "$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)/common.sh"

export PATH="${HOME}/.asdf/shims:${HOME}/.asdf/bin:${PATH}"

show_help() {
  cat <<'HELP'
Builds Alton's bundled built-in Tailscale helper (alton-tsnet) from tailscale-bridge/.

  scripts/build-tsnet.sh [output-path]

Defaults to build/tsnet/alton-tsnet (or alton-tsnet.exe when GOOS=windows).
Requires Go (supports asdf shims automatically).
HELP
}

if [[ "${1:-}" == -h || "${1:-}" == --help ]]; then
  show_help
  exit 0
fi

command -v go >/dev/null 2>&1 || die "go is needed to build alton-tsnet"

EXT=""
[[ "${GOOS:-}" == windows ]] && EXT=".exe"
DEST="${1:-$OUT/tsnet/alton-tsnet$EXT}"
mkdir -p "$(dirname "$DEST")"

(
  cd "$ROOT/tailscale-bridge"
  CGO_ENABLED=0 go build -trimpath -ldflags="-s -w" -o "$DEST" ./cmd/alton-tsnet
)
echo "Built $DEST"
