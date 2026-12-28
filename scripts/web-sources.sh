#!/usr/bin/env bash
# Prints what Icebow for browsers is made from, as one hash. scripts/build-web.sh keeps it beside what
# it builds, in build/web/made-from, and a build that takes that along compares the two. It needs Git
# alone, so that Git Bash on Windows runs it as it is.
#
# It goes by name and content: a checkout or a merge touches files it does not change. Contents count as
# Git keeps them, so a checkout with line ends of its own is the same source. It takes in all that the
# build reads, with what `include_str!`, nsh.json and Cargo's patches name.
set -euo pipefail
export LC_ALL=C
cd "$(dirname "${BASH_SOURCE[0]}")/.."

list="$(mktemp)"
trap 'rm -f "$list"' EXIT
git ls-files --cached --others --exclude-standard -- \
  Cargo.toml Cargo.lock .cargo nsh.json theme.json src assets locales release-notes crates patches \
  scripts/build-web.sh scripts/web-sources.sh scripts/common.sh |
  sort -u | while IFS= read -r file; do [[ ! -f "$file" ]] || printf '%s\n' "$file"; done >"$list"
git hash-object --stdin-paths <"$list" | paste -d ' ' - "$list" | git hash-object --stdin
