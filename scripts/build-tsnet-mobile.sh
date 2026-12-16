#!/usr/bin/env bash
set -euo pipefail
source "$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)/common.sh"

export PATH="$TSNET_GO_PATH"

show_help() {
  cat <<'HELP'
Builds Icebow's in-process built-in Tailscale native library for iOS (static libicebow_tsnet.a)
and Android (shared libicebow_tsnet.so) from tailscale-bridge/capi.

  scripts/build-tsnet-mobile.sh [--force] <target> [<target> ...]
  scripts/build-tsnet-mobile.sh [--force] --all

Supported Rust targets:
  aarch64-apple-ios          -> build/tsnet/mobile/<target>/libicebow_tsnet.a
  aarch64-apple-ios-sim      -> build/tsnet/mobile/<target>/libicebow_tsnet.a
  x86_64-apple-ios           -> build/tsnet/mobile/<target>/libicebow_tsnet.a
  aarch64-linux-android      -> build/tsnet/mobile/<target>/libicebow_tsnet.so
  armv7-linux-androideabi    -> build/tsnet/mobile/<target>/libicebow_tsnet.so
  x86_64-linux-android       -> build/tsnet/mobile/<target>/libicebow_tsnet.so

Auto-discovered by crates/icebow-link/build.rs. Skips targets whose library is already newer
than all Go sources under tailscale-bridge/ unless --force is passed. Requires Go (supports
asdf shims automatically).
HELP
}

FORCE=false
TARGETS=()
while [[ $# -gt 0 ]]; do
  case "$1" in
    --force) FORCE=true; shift ;;
    --all)
      TARGETS=(
        aarch64-apple-ios
        aarch64-apple-ios-sim
        x86_64-apple-ios
        aarch64-linux-android
        armv7-linux-androideabi
        x86_64-linux-android
      )
      shift
      ;;
    -h|--help) show_help; exit 0 ;;
    *) TARGETS+=("$1"); shift ;;
  esac
done

((${#TARGETS[@]} > 0)) || { show_help; exit 1; }
command -v go >/dev/null 2>&1 || die "go is needed to build libicebow_tsnet.a"

find_ndk() {
  if [[ -n "${ANDROID_NDK_HOME:-}" && -d "$ANDROID_NDK_HOME" ]]; then
    echo "$ANDROID_NDK_HOME"
    return 0
  fi
  local root ndk
  for root in "${ANDROID_HOME:-}" "${ANDROID_SDK_ROOT:-}" "$HOME/Library/Android/sdk" "$HOME/Android/Sdk"; do
    [[ -n "$root" && -d "$root/ndk" ]] || continue
    ndk="$(find "$root/ndk" -mindepth 1 -maxdepth 1 -type d | sort -V | tail -n 1)"
    if [[ -n "$ndk" && -d "$ndk" ]]; then
      echo "$ndk"
      return 0
    fi
  done
  return 1
}

find_ndk_prebuilt() {
  local ndk="$1" dir
  for dir in \
    "$ndk/toolchains/llvm/prebuilt/darwin-arm64" \
    "$ndk/toolchains/llvm/prebuilt/darwin-x86_64" \
    "$ndk/toolchains/llvm/prebuilt/linux-x86_64"; do
    if [[ -d "$dir/bin" ]]; then
      echo "$dir"
      return 0
    fi
  done
  return 1
}

is_fresh() {
  local dest="$1"
  [[ "$FORCE" == false && -f "$dest" ]] || return 1
  [[ "$ROOT/scripts/build-tsnet-mobile.sh" -nt "$dest" ]] && return 1
  local newer
  newer="$(find "$ROOT/tailscale-bridge" \
    \( -name '*.go' -o -name '*.c' -o -name '*.h' -o -name 'go.mod' -o -name 'go.sum' \) \
    -newer "$dest" -print -quit)" || return 1
  [[ -z "$newer" ]]
}

build_ios() {
  local target="$1" sdk_name="$2" goarch="$3" clang_arch="$4" min_flag="$5"
  local dest_dir="$OUT/tsnet/mobile/$target"
  local dest="$dest_dir/libicebow_tsnet.a"
  if is_fresh "$dest"; then
    echo "Up to date: $dest"
    return 0
  fi
  local sdk cc min_ver cflags
  sdk="$(xcrun --sdk "$sdk_name" --show-sdk-path)" || die "Xcode SDK '$sdk_name' not found"
  cc="$(xcrun --sdk "$sdk_name" --find clang)" || die "clang not found for SDK '$sdk_name'"
  min_ver="${IPHONEOS_DEPLOYMENT_TARGET:-15.0}"
  cflags="-arch $clang_arch ${min_flag}=${min_ver}"

  mkdir -p "$dest_dir"
  local tmp_out="$dest_dir/libicebow_tsnet.$$.tmp.a"
  local tmp_hdr="$dest_dir/libicebow_tsnet.$$.tmp.h"
  trap 'rm -f "$tmp_out" "$tmp_hdr"' RETURN
  rm -f "$tmp_out" "$tmp_hdr"
  echo "Building $dest (GOOS=ios GOARCH=$goarch SDK=$sdk_name)…"
  (
    cd "$ROOT/tailscale-bridge"
    # Do not pass -tags netgo: iOS lacks /etc/resolv.conf, so Go's pure-Go DNS resolver falls
    # back to 127.0.0.1:53 and fails every lookup. Without netgo, Go uses libSystem getaddrinfo
    # (supporting Wi-Fi, 5G/4G NAT64/DNS64, and active VPN DNS).
    SDKROOT="$sdk" GOOS=ios GOARCH="$goarch" CGO_ENABLED=1 \
      CC="$cc" \
      CGO_CFLAGS="$cflags" \
      CGO_LDFLAGS="$cflags" \
      go build -buildmode=c-archive -tags ios -trimpath -ldflags="-s -w" -o "$tmp_out" ./capi
  )
  mv "$tmp_out" "$dest"
  [[ -f "$tmp_hdr" ]] && mv "$tmp_hdr" "$dest_dir/libicebow_tsnet.h"
  trap - RETURN
  echo "Built $dest"
}

build_android() {
  local target="$1" goarch="$2" cc_prefix="$3" extra_env="${4:-}"
  local dest_dir="$OUT/tsnet/mobile/$target"
  local dest="$dest_dir/libicebow_tsnet.so"
  if is_fresh "$dest"; then
    echo "Up to date: $dest"
    return 0
  fi
  local ndk prebuilt api cc
  ndk="$(find_ndk)" || die "Android NDK not found. Set ANDROID_NDK_HOME or install an NDK under ANDROID_HOME/ndk."
  prebuilt="$(find_ndk_prebuilt "$ndk")" || die "No LLVM prebuilt toolchain found under $ndk/toolchains/llvm/prebuilt"
  api="${ICEBOW_ANDROID_API:-24}"
  cc="$prebuilt/bin/${cc_prefix}${api}-clang"
  [[ -x "$cc" ]] || die "Android NDK compiler not found: $cc"

  mkdir -p "$dest_dir"
  local tmp_out="$dest_dir/libicebow_tsnet.$$.tmp.so"
  local tmp_hdr="$dest_dir/libicebow_tsnet.$$.tmp.h"
  trap 'rm -f "$tmp_out" "$tmp_hdr"' RETURN
  rm -f "$tmp_out" "$tmp_hdr"
  echo "Building $dest (GOOS=android GOARCH=$goarch API=$api)…"
  (
    cd "$ROOT/tailscale-bridge"
    unset GOARM
    if [[ -n "$extra_env" ]]; then
      export "${extra_env?}"
    fi
    # Do not pass -tags netgo: Android lacks /etc/resolv.conf, so Go's pure-Go DNS resolver falls
    # back to 127.0.0.1:53. Without netgo (with CGO_ENABLED=1), Go uses Bionic getaddrinfo via netd.
    GOOS=android GOARCH="$goarch" CGO_ENABLED=1 \
      CC="$cc" \
      CGO_CFLAGS="-fPIC" \
      CGO_LDFLAGS="" \
      go build -buildmode=c-shared -tags android -trimpath \
        -ldflags="-s -w -extldflags=-Wl,-soname,libicebow_tsnet.so,-z,max-page-size=16384" \
        -o "$tmp_out" ./capi
  )
  mv "$tmp_out" "$dest"
  [[ -f "$tmp_hdr" ]] && mv "$tmp_hdr" "$dest_dir/libicebow_tsnet.h"
  trap - RETURN
  echo "Built $dest"
}

for target in "${TARGETS[@]}"; do
  case "$target" in
    aarch64-apple-ios)
      build_ios "$target" iphoneos arm64 arm64 -miphoneos-version-min
      ;;
    aarch64-apple-ios-sim)
      build_ios "$target" iphonesimulator arm64 arm64 -mios-simulator-version-min
      ;;
    x86_64-apple-ios)
      build_ios "$target" iphonesimulator amd64 x86_64 -mios-simulator-version-min
      ;;
    aarch64-linux-android)
      build_android "$target" arm64 aarch64-linux-android
      ;;
    armv7-linux-androideabi)
      build_android "$target" arm armv7a-linux-androideabi GOARM=7
      ;;
    x86_64-linux-android)
      build_android "$target" amd64 x86_64-linux-android
      ;;
    *)
      die "unsupported target: $target (see --help)"
      ;;
  esac
done
