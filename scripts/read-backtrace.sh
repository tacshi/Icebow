#!/usr/bin/env bash
set -euo pipefail

show_help() {
  cat <<'HELP'
Names the functions and lines of a backtrace a released Icebow wrote to app.log.

  scripts/read-backtrace.sh <symbols> <backtrace>

<symbols> is from that release's Icebow-<version>-<os>-<arch>-symbols archive, unpacked: Icebow.exe
of Windows, with its .pdb left beside it, or the program inside a Mac's .dSYM
(Icebow.dSYM/Contents/Resources/DWARF/Icebow).
<backtrace> is a file with the lines of app.log from "Icebow <version> loaded at 0x…" to the end of
the frames. It takes llvm-symbolizer (`rustup component add llvm-tools`, or LLVM's own).
HELP
}

if [[ "${1:-}" == -h || "${1:-}" == --help || $# -ne 2 ]]; then
  show_help
  [[ $# -eq 1 ]] && exit 0 || exit 2
fi
SYMBOLS="$1" TRACE="$2"
SYMBOLIZER="$(command -v llvm-symbolizer || find "$(rustc --print sysroot)" -name 'llvm-symbolizer*' -type f 2>/dev/null | head -n 1)"
[[ -n "$SYMBOLIZER" ]] || { echo "Error: llvm-symbolizer is needed: rustup component add llvm-tools" >&2; exit 1; }
BASE="$(sed -n 's/.*loaded at \(0x[0-9a-f]*\).*/\1/p' "$TRACE" | head -n 1)"
[[ -n "$BASE" ]] || { echo "Error: $TRACE does not say where Icebow was loaded" >&2; exit 1; }
# A Windows program is read by offsets from its start; a Mac's is linked at 4 GiB.
OPTIONS=(--pretty-print --obj="$SYMBOLS")
LINKED=$((0x100000000))
if [[ "$SYMBOLS" == *.exe ]]; then
  OPTIONS+=(--relative-address)
  LINKED=0
fi
sed -n 's/^ *[0-9]*: *\(0x[0-9a-f]*\).*/\1/p' "$TRACE" | while read -r address; do
  offset=$((address - BASE + LINKED))
  ((offset >= 0)) || continue
  "$SYMBOLIZER" "${OPTIONS[@]}" "$(printf '0x%x' "$offset")"
done | sed '/^$/d'
