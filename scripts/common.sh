#!/usr/bin/env bash

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd -P)"
OUT="$ROOT/build"

nsh_json() {
  python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))[sys.argv[2]])' "$ROOT/nsh.json" "$1"
}

APP_NAME="$(nsh_json name)"
APP_ID="$(nsh_json id)"
VERSION="$(nsh_json version)"

die() {
  echo "Error: $*" >&2
  exit 1
}

start_log() {
  LOG="$OUT/logs/$1.log"
  mkdir -p "$(dirname "$LOG")"
  : >"$LOG"
}

quiet() {
  local status=0
  "$@" >>"$LOG" 2>&1 || status=$?
  if ((status != 0)); then
    tail -n 100 "$LOG" >&2
    echo "Failed: $1 (full log: $LOG)" >&2
  fi
  return "$status"
}

nsh_package() {
  command -v nsh >/dev/null 2>&1 || die "The nsh command line is needed: https://nsh.dev"
  local target="$1" out="$2"
  shift 2
  rm -rf "$out"
  remove_stale_builds
  (cd "$ROOT" && quiet nsh package --target "$target" --out "$out" "$@")
}

remove_stale_builds() {
  local target_dir="${CARGO_TARGET_DIR:-$ROOT/target}"
  local info line output dep stale deps removed=""
  local sep=$'\x1f' escaped='\ '
  for info in "$target_dir"/*/nsh-app-*.d "$target_dir"/*/*/nsh-app-*.d; do
    [[ -f "$info" ]] || continue
    IFS= read -r line <"$info" || true
    line="${line//"$escaped"/$sep}"
    output="${line%%: *}"
    output="${output//$sep/ }"
    [[ -f "$output" ]] || continue
    stale=""
    for dep in "$ROOT/Cargo.lock" "$ROOT/Cargo.toml" "$ROOT/nsh.json"; do
      [[ "$dep" -nt "$output" ]] && stale=1
    done
    if [[ -z "$stale" ]]; then
      IFS=' ' read -ra deps <<<"${line#*: }"
      for dep in "${deps[@]}"; do
        dep="${dep//$sep/ }"
        if [[ -f "$dep" && "$dep" -nt "$output" ]]; then
          stale=1
          break
        fi
      done
    fi
    if [[ -n "$stale" ]]; then
      rm -f "$output"
      removed=1
    fi
  done
  [[ -z "$removed" ]] || echo "Rebuilding the app: its code changed since it was built"
}

TSNET_GO_PATH="${HOME}/.asdf/shims:${HOME}/.asdf/bin:${PATH}:/opt/homebrew/bin:/usr/local/go/bin:/usr/local/bin"

build_tsnet_mobile() {
  [[ -d "$ROOT/tailscale-bridge" ]] || return 0
  if PATH="$TSNET_GO_PATH" command -v go >/dev/null 2>&1; then
    echo "Preparing built-in Tailscale archive ($*)…"
    quiet bash "$ROOT/scripts/build-tsnet-mobile.sh" "$@"
  else
    echo "Note: go not found; building without built-in Tailscale (libicebow_tsnet)." >&2
  fi
}
