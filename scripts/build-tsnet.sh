#!/usr/bin/env bash
set -euo pipefail
source "$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)/common.sh"

export PATH="$TSNET_GO_PATH"

show_help() {
  cat <<'HELP'
Builds Icebow's bundled built-in Tailscale helper (icebow-tsnet) from tailscale-bridge/.

  scripts/build-tsnet.sh [--force] [--debug] [output-path]

Defaults to build/tsnet/icebow-tsnet (or icebow-tsnet.exe when GOOS=windows).
Skips rebuilding when the output binary is already newer than all Go sources under
tailscale-bridge/ unless --force is passed. --debug skips symbol stripping for faster links.
Requires Go (supports asdf shims automatically).
HELP
}

FORCE=false
DEBUG_BUILD=false
DEST=""
while [[ $# -gt 0 ]]; do
  case "$1" in
    --force) FORCE=true; shift ;;
    --debug) DEBUG_BUILD=true; shift ;;
    -h|--help) show_help; exit 0 ;;
    -*) die "unknown option: $1 (see --help)" ;;
    *)
      [[ -z "$DEST" ]] || die "unexpected argument: $1 (see --help)"
      DEST="$1"
      shift
      ;;
  esac
done

command -v go >/dev/null 2>&1 || die "go is needed to build icebow-tsnet"

EXT=""
[[ "${GOOS:-}" == windows ]] && EXT=".exe"
DEST="${DEST:-$OUT/tsnet/icebow-tsnet$EXT}"

is_fresh() {
  local dest="$1"
  [[ "$FORCE" == false && -x "$dest" ]] || return 1
  [[ "$ROOT/scripts/build-tsnet.sh" -nt "$dest" ]] && return 1
  local newer
  newer="$(find "$ROOT/tailscale-bridge" \
    \( -name '*.go' -o -name '*.c' -o -name '*.h' -o -name 'go.mod' -o -name 'go.sum' \) \
    -newer "$dest" -print -quit)" || return 1
  [[ -z "$newer" ]]
}

if is_fresh "$DEST"; then
  echo "Up to date: $DEST"
  exit 0
fi

mkdir -p "$(dirname "$DEST")"
TMP_OUT="${DEST}.$$.tmp"
trap 'rm -f "$TMP_OUT"' EXIT

GO_FLAGS=()
if [[ "$DEBUG_BUILD" == false ]]; then
  GO_FLAGS+=(-trimpath '-ldflags=-s -w')
fi

(
  cd "$ROOT/tailscale-bridge"
  CGO_ENABLED=0 go build ${GO_FLAGS[@]+"${GO_FLAGS[@]}"} -o "$TMP_OUT" ./cmd/icebow-tsnet
)
mv "$TMP_OUT" "$DEST"
trap - EXIT
echo "Built $DEST"
