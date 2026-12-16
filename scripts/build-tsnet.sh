#!/usr/bin/env bash
set -euo pipefail
source "$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)/common.sh"

export PATH="$TSNET_GO_PATH"

show_help() {
  cat <<'HELP'
Builds Icebow's bundled built-in Tailscale helper (icebow-tsnet) from tailscale-bridge/.

  scripts/build-tsnet.sh [output-path]

Defaults to build/tsnet/icebow-tsnet (or icebow-tsnet.exe when GOOS=windows).
Requires Go (supports asdf shims automatically).
HELP
}

if [[ "${1:-}" == -h || "${1:-}" == --help ]]; then
  show_help
  exit 0
fi

command -v go >/dev/null 2>&1 || die "go is needed to build icebow-tsnet"

EXT=""
[[ "${GOOS:-}" == windows ]] && EXT=".exe"
DEST="${1:-$OUT/tsnet/icebow-tsnet$EXT}"
mkdir -p "$(dirname "$DEST")"

(
  cd "$ROOT/tailscale-bridge"
  CGO_ENABLED=0 go build -trimpath -ldflags="-s -w" -o "$DEST" ./cmd/icebow-tsnet
)
echo "Built $DEST"
