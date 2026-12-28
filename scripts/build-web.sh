#!/usr/bin/env bash
set -euo pipefail
source "$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)/common.sh"

show_help() {
  cat <<'HELP'
Builds Icebow for a browser: the site that every host serves (docs/self-hosting.md).

  scripts/build-web.sh [--force]

Writes build/web/Icebow, where a host built from this source finds it. The builds of the apps and of
the Linux host take it from there and put it beside icebowd. Skips building when nothing it is made
from changed, unless --force is passed. It takes some minutes.

Needs nsh, the wasm32-unknown-unknown target of Rust, a clang that builds for it with its llvm-ar
(Apple's does not come with one: brew install llvm@22), and the wasm-bindgen of the version in
Cargo.lock, which it fetches into build/tools when this machine has another. The clang is looked for
in the folder ICEBOW_WASM_LLVM names, where Homebrew and apt put theirs, and then on PATH. With brotli
installed the site is packed smaller.
HELP
}

FORCE=false
while [[ $# -gt 0 ]]; do
  case "$1" in
    --force) FORCE=true ;;
    -h | --help) show_help; exit 0 ;;
    *) die "unknown argument: $1 (see --help)" ;;
  esac
  shift
done

SITE="$OUT/web/$APP_NAME"
MADE_FROM="$OUT/web/made-from"

NOW="$(bash "$ROOT/scripts/web-sources.sh")"
if [[ "$FORCE" == false && -f "$SITE/index.html" && "$(cat "$MADE_FROM" 2>/dev/null)" == "$NOW" ]]; then
  echo "Up to date: $SITE"
  exit 0
fi

command -v python3 >/dev/null 2>&1 || die "python3 is needed"

# A folder with a clang that builds for wasm32, and the llvm-ar that packs what it builds: the one
# that tells Apple's clang, which names the target and comes without it, from one that will do.
find_llvm() {
  local folder on_path=""
  if command -v clang >/dev/null 2>&1; then
    on_path="$(dirname "$(command -v clang)")"
  fi
  for folder in "${ICEBOW_WASM_LLVM:-}" /opt/homebrew/opt/llvm*/bin /usr/local/opt/llvm*/bin /usr/lib/llvm-*/bin "$on_path"; do
    if [[ -x "$folder/clang" && -x "$folder/llvm-ar" ]] &&
      grep -qw wasm32 <<<"$("$folder/clang" --print-targets 2>/dev/null)"; then
      echo "$folder"
      return
    fi
  done
  die "a clang that builds for wasm32, with its llvm-ar, is needed (see --help)"
}

bindgen_wanted() {
  awk '$0 == "name = \"wasm-bindgen\"" { getline; gsub(/version = |"/, ""); print; exit }' "$ROOT/Cargo.lock"
}

# nsh runs the wasm-bindgen it finds first, which must be of the version the program was built with.
find_bindgen() {
  local wanted="$1" own="$OUT/tools/wasm-bindgen-$1"
  if [[ "$(wasm-bindgen --version 2>/dev/null)" == "wasm-bindgen $wanted" ]]; then
    dirname "$(command -v wasm-bindgen)"
    return
  fi
  if [[ ! -x "$own/bin/wasm-bindgen" ]]; then
    echo "Installing wasm-bindgen $wanted in $own" >&2
    cargo install --locked --quiet --root "$own" --version "$wanted" wasm-bindgen-cli >&2
  fi
  echo "$own/bin"
}

LLVM="$(find_llvm)"
WANTED="$(bindgen_wanted)"
BINDGEN="$(find_bindgen "$WANTED")"

echo "Building $APP_NAME $VERSION for browsers…"
start_log web
WORK="$OUT/web/.new"
export PATH="$BINDGEN:$LLVM:$PATH"
nsh_package web "$WORK"
[[ -f "$WORK/$APP_NAME/index.html" ]] || die "nsh package made no $WORK/$APP_NAME (log: $LOG)"

# The host sends what a browser takes: brotli or gzip. Every browser that runs the app takes both, so
# the plain copies would only make each app larger.
python3 - "$WORK/$APP_NAME" <<'PY'
import gzip
import pathlib
import shutil
import subprocess
import sys

if not shutil.which("brotli"):
    print("warning: brotli was not found, so the site is packed with gzip alone and loads slower", file=sys.stderr)
for file in sorted(pathlib.Path(sys.argv[1]).rglob("*")):
    if not file.is_file() or file.suffix in {".br", ".gz", ".png", ".webp", ".woff2"} or file.stat().st_size < 1400:
        continue
    packed = file.with_name(file.name + ".gz")
    if not packed.exists():
        packed.write_bytes(gzip.compress(file.read_bytes(), 9, mtime=0))
    if not file.with_name(file.name + ".br").exists() and shutil.which("brotli"):
        subprocess.run(["brotli", "--best", "--keep", str(file)], check=True)
    if file.name != "index.html":
        file.unlink()
PY

rm -rf "$SITE"
mv "$WORK/$APP_NAME" "$SITE"
rm -rf "$WORK"
printf '%s\n' "$NOW" >"$MADE_FROM"
echo "Built $SITE ($(du -sh "$SITE" | cut -f1 | tr -d ' '))"
