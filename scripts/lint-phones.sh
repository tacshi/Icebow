#!/usr/bin/env bash
set -euo pipefail
source "$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)/common.sh"

show_help() {
  cat <<'HELP'
Clippy for the phone apps, where any warning is an error.

  scripts/lint-phones.sh [android] [ios]

Without a name it lints Android, and on a Mac iPhone too. Android needs an NDK (ANDROID_NDK_HOME, or
one under ANDROID_HOME/ndk), and each needs its Rust target:

  rustup target add aarch64-linux-android aarch64-apple-ios-sim
HELP
}

lint_android() {
  local prebuilt cc
  prebuilt="$(find_ndk_prebuilt "$(find_ndk)")" ||
    die "Android NDK not found. Set ANDROID_NDK_HOME or install an NDK under ANDROID_HOME/ndk."
  cc="$prebuilt/bin/aarch64-linux-android26-clang"
  [[ -x "$cc" ]] || die "Android NDK compiler not found: $cc"
  env \
    "CC_aarch64_linux_android=$cc" \
    "CXX_aarch64_linux_android=$cc++" \
    "AR_aarch64_linux_android=$prebuilt/bin/llvm-ar" \
    "CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER=$cc" \
    cargo clippy -p icebow -p icebow-android --lib --target aarch64-linux-android -- -D warnings
}

lint_ios() {
  cargo clippy -p icebow --lib --bins --target aarch64-apple-ios-sim -- -D warnings
}

phones=()
for arg in "$@"; do
  case "$arg" in
    -h|--help) show_help; exit 0 ;;
    android|ios) phones+=("$arg") ;;
    *) show_help >&2; exit 1 ;;
  esac
done
if ((${#phones[@]} == 0)); then
  phones=(android)
  [[ "$(uname -s)" != Darwin ]] || phones+=(ios)
fi

cd "$ROOT"
for phone in "${phones[@]}"; do
  "lint_$phone"
done
