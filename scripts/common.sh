#!/usr/bin/env bash
# What the build scripts share: where things are, the app's name, id and version from nsh.json,
# a log of what each step printed, and `nsh package` with programs that are out of date removed.

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
OUT="$ROOT/build"

command -v nsh >/dev/null 2>&1 || {
  echo "The nsh command line is needed: https://nsh.dev" >&2
  exit 1
}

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

# Runs a step with its output in the log, and shows the end of the log if it fails.
quiet() {
  local status=0
  "$@" >>"$LOG" 2>&1 || status=$?
  if ((status != 0)); then
    tail -n 100 "$LOG" >&2
    echo "Failed: $1 (full log: $LOG)" >&2
  fi
  return "$status"
}

# `nsh package --target <target> --out <folder> ...`, into a folder emptied first.
nsh_package() {
  local target="$1" out="$2"
  shift 2
  rm -rf "$out"
  remove_stale_builds
  (cd "$ROOT" && quiet nsh package --target "$target" --out "$out" "$@")
}

# nsh package reuses the app's programs it built before (target/**/nsh-app-*) however the code
# changed since, so a package could ship old code. Those whose sources (their Cargo dep-info),
# Cargo.lock, Cargo.toml or nsh.json changed since they were built are removed: nsh builds them
# again, and Cargo only what changed.
remove_stale_builds() {
  local info line output dep stale deps removed=""
  local sep=$'\x1f' escaped='\ '
  for info in "$ROOT"/target/*/nsh-app-*.d "$ROOT"/target/*/*/nsh-app-*.d; do
    [[ -f "$info" ]] || continue
    # "<output>: <source> <source> ...", with spaces in paths escaped.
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
