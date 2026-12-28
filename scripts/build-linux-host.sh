#!/usr/bin/env bash
set -euo pipefail
source "$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)/common.sh"

show_help() {
  cat <<'HELP'
Packs Icebow's host for Linux (icebowd, with its built-in Tailscale) for scripts/install-host.sh.

  scripts/build-linux-host.sh [--debug] [amd64 | arm64 ...]

Defaults to both. It holds Icebow for browsers too, which scripts/build-web.sh builds first unless it
is up to date; ICEBOW_WEB_SITE names one built elsewhere instead.

The programs are static (musl), so they run on any distribution. On Linux it builds this machine's own
with musl-gcc, and with cargo-zigbuild and zig it builds either anywhere:
  brew install zig && cargo install cargo-zigbuild
  rustup target add x86_64-unknown-linux-musl aarch64-unknown-linux-musl

Writes build/linux-host/icebow-host-linux-<arch>.tar.gz, and SHA256SUMS beside them.
HELP
}

PROFILE="release"
ARCHES=()
while [[ $# -gt 0 ]]; do
  case "$1" in
    --debug) PROFILE="debug" ;;
    -h | --help) show_help; exit 0 ;;
    amd64 | arm64) ARCHES+=("$1") ;;
    *) die "unknown argument: $1 (see --help)" ;;
  esac
  shift
done
((${#ARCHES[@]} > 0)) || ARCHES=(amd64 arm64)

WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT

build_host() {
  local triple="$1" subcommand="build" cargo=(cargo) shim
  if [[ "$(uname -s)" != Linux || "$triple" != "$(uname -m)-"* ]] || ! command -v musl-gcc >/dev/null 2>&1; then
    if ! command -v cargo-zigbuild >/dev/null 2>&1 || ! command -v zig >/dev/null 2>&1; then
      die "building $triple here needs cargo-zigbuild and zig (see --help)"
    fi
    shim="$(TMPDIR="$WORK" make_zig_shim)"
    subcommand="zigbuild"
    cargo=(env "PATH=$shim:$PATH" cargo)
  fi
  local arguments=(--locked -p icebowd --bin icebowd --target "$triple" --manifest-path "$ROOT/Cargo.toml")
  [[ "$PROFILE" != release ]] || arguments+=(--release)
  CARGO_PROFILE_RELEASE_STRIP=symbols "${cargo[@]}" "$subcommand" "${arguments[@]}"
}

target_dir() {
  cargo metadata --format-version 1 --no-deps --manifest-path "$ROOT/Cargo.toml" |
    python3 -c 'import json, sys; print(json.load(sys.stdin)["target_directory"])'
}

SITE="${ICEBOW_WEB_SITE:-}"
if [[ -z "$SITE" ]]; then
  bash "$ROOT/scripts/build-web.sh"
  SITE="$OUT/web/$APP_NAME"
fi
[[ -f "$SITE/index.html" ]] || die "Icebow for browsers is not in $SITE"

DEST="$OUT/linux-host"
mkdir -p "$DEST"
TARGET_DIR="$(target_dir)"
for arch in "${ARCHES[@]}"; do
  case "$arch" in
    amd64) triple="x86_64-unknown-linux-musl" ;;
    arm64) triple="aarch64-unknown-linux-musl" ;;
  esac
  echo "Building Icebow's host for Linux $arch ($PROFILE)…"
  build_host "$triple"
  GOOS=linux GOARCH="$arch" bash "$ROOT/scripts/build-tsnet.sh" "$OUT/tsnet/linux-$arch/icebow-tsnet"
  pack="$WORK/$arch/icebow-host"
  mkdir -p "$pack"
  install -m 0755 "$TARGET_DIR/$triple/$PROFILE/icebowd" "$OUT/tsnet/linux-$arch/icebow-tsnet" "$pack/"
  install -m 0644 "$ROOT/LICENSE" "$ROOT/THIRD-PARTY-NOTICES.txt" "$pack/"
  cp -R "$SITE" "$pack/icebow-web"
  # Without these, macOS's own notes on files go along.
  COPYFILE_DISABLE=1 tar --format ustar -C "$WORK/$arch" -czf "$DEST/icebow-host-linux-$arch.tar.gz" icebow-host
  echo "Built $DEST/icebow-host-linux-$arch.tar.gz"
done

cd "$DEST"
if command -v sha256sum >/dev/null 2>&1; then
  sha256sum icebow-host-linux-*.tar.gz >SHA256SUMS
else
  shasum -a 256 icebow-host-linux-*.tar.gz >SHA256SUMS
fi
