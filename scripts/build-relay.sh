#!/usr/bin/env bash
set -euo pipefail
source "$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)/common.sh"

show_help() {
  cat <<'HELP'
Builds Icebow's self-hosted relay binary (icebow-relay) for this machine or another platform.

  scripts/build-relay.sh [options] [<target> ...]

Targets (shorthand or any Rust target triple):
  host             native target for this machine (default when none is given)
  linux-amd64      x86_64-unknown-linux-musl   (static; runs on any Ubuntu/Debian/Alpine)
  linux-arm64      aarch64-unknown-linux-musl  (static; runs on any Ubuntu/Debian/Alpine)
  linux-amd64-gnu  x86_64-unknown-linux-gnu
  linux-arm64-gnu  aarch64-unknown-linux-gnu
  macos-arm64      aarch64-apple-darwin
  macos-amd64      x86_64-apple-darwin
  windows-amd64    x86_64-pc-windows-msvc
  windows-arm64    aarch64-pc-windows-msvc
  all-linux        linux-amd64 and linux-arm64

Options:
  --out <path>       output directory (default: build/relay), or exact file path for one target
  --backend <mode>   cross-build backend: auto (default), native, zigbuild, or docker
  --debug            build the dev profile instead of --release
  --no-strip         keep debug symbols in release binaries
  -h, --help         show this help

Cross-building Linux binaries on macOS:
  With `cargo-zigbuild` and `zig` installed (recommended, fast native speed):
    scripts/build-relay.sh linux-amd64
  Without zigbuild, `auto` falls back to Docker for Linux targets (`--backend docker`).

Artifacts are written to build/relay/ (for example build/relay/icebow-relay-linux-amd64),
matching scripts/install-relay.sh --bin.
HELP
}

OUT_ARG=""
BACKEND="auto"
PROFILE="release"
STRIP=true
TARGETS=()

while [[ $# -gt 0 ]]; do
  case "$1" in
    --out)
      [[ $# -ge 2 ]] || die "--out requires a path"
      OUT_ARG="$2"
      shift 2
      ;;
    --out=*)
      OUT_ARG="${1#--out=}"
      shift
      ;;
    --backend)
      [[ $# -ge 2 ]] || die "--backend requires auto, native, zigbuild, or docker"
      BACKEND="$2"
      shift 2
      ;;
    --backend=*)
      BACKEND="${1#--backend=}"
      shift
      ;;
    --debug)
      PROFILE="debug"
      shift
      ;;
    --no-strip)
      STRIP=false
      shift
      ;;
    -h|--help)
      show_help
      exit 0
      ;;
    --)
      shift
      while [[ $# -gt 0 ]]; do
        TARGETS+=("$1")
        shift
      done
      ;;
    -*)
      die "unknown option: $1 (see --help)"
      ;;
    *)
      if [[ "$1" == "all-linux" ]]; then
        TARGETS+=(linux-amd64 linux-arm64)
      else
        TARGETS+=("$1")
      fi
      shift
      ;;
  esac
done

case "$BACKEND" in
  auto|native|zigbuild|docker) ;;
  *) die "unknown backend '$BACKEND' (expected auto, native, zigbuild, or docker)" ;;
esac

if ((${#TARGETS[@]} == 0)); then
  TARGETS=(host)
fi

HOST_TRIPLE=""
detect_host_triple() {
  if [[ -n "$HOST_TRIPLE" ]]; then
    echo "$HOST_TRIPLE"
    return 0
  fi
  command -v rustc >/dev/null 2>&1 || die "rustc is needed to detect the host target: https://rustup.rs"
  HOST_TRIPLE="$(rustc -vV | sed -n 's/^host: //p')"
  [[ -n "$HOST_TRIPLE" ]] || die "could not determine Rust host triple from rustc -vV"
  echo "$HOST_TRIPLE"
}

resolve_target() {
  local spec="$1"
  local triple="" artifact="" docker_platform=""
  case "$spec" in
    host)
      triple="$(detect_host_triple)"
      artifact="icebow-relay-$(host_artifact_suffix "$triple")"
      ;;
    linux-amd64|x86_64-unknown-linux-musl)
      triple="x86_64-unknown-linux-musl"
      artifact="icebow-relay-linux-amd64"
      docker_platform="linux/amd64"
      ;;
    linux-arm64|aarch64-unknown-linux-musl)
      triple="aarch64-unknown-linux-musl"
      artifact="icebow-relay-linux-arm64"
      docker_platform="linux/arm64"
      ;;
    linux-amd64-gnu|x86_64-unknown-linux-gnu)
      triple="x86_64-unknown-linux-gnu"
      artifact="icebow-relay-linux-amd64-gnu"
      docker_platform="linux/amd64"
      ;;
    linux-arm64-gnu|aarch64-unknown-linux-gnu)
      triple="aarch64-unknown-linux-gnu"
      artifact="icebow-relay-linux-arm64-gnu"
      docker_platform="linux/arm64"
      ;;
    macos-arm64|aarch64-apple-darwin)
      triple="aarch64-apple-darwin"
      artifact="icebow-relay-macos-arm64"
      ;;
    macos-amd64|x86_64-apple-darwin)
      triple="x86_64-apple-darwin"
      artifact="icebow-relay-macos-amd64"
      ;;
    windows-amd64|x86_64-pc-windows-msvc)
      triple="x86_64-pc-windows-msvc"
      artifact="icebow-relay-windows-amd64.exe"
      ;;
    windows-arm64|aarch64-pc-windows-msvc)
      triple="aarch64-pc-windows-msvc"
      artifact="icebow-relay-windows-arm64.exe"
      ;;
    *)
      triple="$spec"
      local clean_triple="${spec%%.*}"
      artifact="icebow-relay-${spec}"
      [[ "$clean_triple" == *windows* ]] && artifact="${artifact}.exe"
      case "$clean_triple" in
        x86_64-unknown-linux-*) docker_platform="linux/amd64" ;;
        aarch64-unknown-linux-*) docker_platform="linux/arm64" ;;
      esac
      ;;
  esac
  printf '%s\t%s\t%s\n' "$triple" "$artifact" "$docker_platform"
}

host_artifact_suffix() {
  case "$1" in
    x86_64-unknown-linux-musl) echo "linux-amd64" ;;
    aarch64-unknown-linux-musl) echo "linux-arm64" ;;
    x86_64-unknown-linux-gnu) echo "linux-amd64-gnu" ;;
    aarch64-unknown-linux-gnu) echo "linux-arm64-gnu" ;;
    aarch64-apple-darwin) echo "macos-arm64" ;;
    x86_64-apple-darwin) echo "macos-amd64" ;;
    x86_64-pc-windows-msvc) echo "windows-amd64.exe" ;;
    aarch64-pc-windows-msvc) echo "windows-arm64.exe" ;;
    *windows*) echo "$1.exe" ;;
    *) echo "$1" ;;
  esac
}

has_zigbuild() {
  command -v cargo-zigbuild >/dev/null 2>&1 && command -v zig >/dev/null 2>&1
}

has_docker() {
  command -v docker >/dev/null 2>&1 && docker info >/dev/null 2>&1
}

choose_backend() {
  local triple="$1" docker_platform="$2"
  local rust_triple="${triple%%.*}"
  if [[ "$BACKEND" != "auto" ]]; then
    echo "$BACKEND"
    return 0
  fi

  local host=""
  if command -v rustc >/dev/null 2>&1; then
    host="$(detect_host_triple)"
  fi

  if [[ -n "$host" && "$rust_triple" == "$host" ]]; then
    echo "native"
    return 0
  fi

  # macOS hosts can link both Apple Silicon and Intel Darwin targets natively.
  if [[ "$host" == *-apple-darwin && "$rust_triple" == *-apple-darwin ]]; then
    echo "native"
    return 0
  fi

  # Linux hosts with musl-gcc installed can build matching-arch musl targets natively.
  if [[ "$host" == x86_64-unknown-linux-* && "$rust_triple" == x86_64-unknown-linux-musl ]] &&
    command -v musl-gcc >/dev/null 2>&1; then
    echo "native"
    return 0
  fi
  if [[ "$host" == aarch64-unknown-linux-* && "$rust_triple" == aarch64-unknown-linux-musl ]] &&
    command -v musl-gcc >/dev/null 2>&1; then
    echo "native"
    return 0
  fi

  if has_zigbuild; then
    echo "zigbuild"
    return 0
  fi

  if [[ -n "$docker_platform" ]] && has_docker; then
    echo "docker"
    return 0
  fi

  if [[ -n "$docker_platform" ]]; then
    die "cannot cross-build $triple: install cargo-zigbuild + zig (brew install zig && cargo install cargo-zigbuild), or start Docker"
  fi
  die "cannot cross-build $triple: install cargo-zigbuild + zig, or pass --backend native if a cross-linker is configured"
}

ensure_rust_target() {
  local rust_triple="$1"
  command -v cargo >/dev/null 2>&1 || die "cargo is needed: https://rustup.rs"
  if command -v rustup >/dev/null 2>&1; then
    if ! grep -Fxq "$rust_triple" <<<"$(rustup target list --installed)"; then
      die "Rust target '$rust_triple' is not installed. Run: rustup target add $rust_triple"
    fi
  fi
}

CLEANUP_DIRS=()
cleanup() {
  if ((${#CLEANUP_DIRS[@]} > 0)); then
    rm -rf "${CLEANUP_DIRS[@]}"
  fi
}
trap cleanup EXIT

make_zig_shim() {
  local real_zig dir
  real_zig="$(command -v zig)"
  dir="$(mktemp -d)"
  cat >"$dir/zig" <<EOF
#!/usr/bin/env bash
if [[ "\${1:-}" == cc || "\${1:-}" == c++ ]]; then
  sub="\$1"; shift
  args=()
  for arg in "\$@"; do
    [[ "\$arg" == -Wl,-O1 ]] && continue
    args+=("\$arg")
  done
  exec $(printf '%q' "$real_zig") "\$sub" \${args[@]+"\${args[@]}"}
fi
exec $(printf '%q' "$real_zig") "\$@"
EOF
  chmod +x "$dir/zig"
  echo "$dir"
}

build_cargo() {
  local subcmd="$1" triple="$2" dest="$3"
  local rust_triple="${triple%%.*}"
  ensure_rust_target "$rust_triple"

  local target_dir="${CARGO_TARGET_DIR:-$ROOT/target}"
  local bin_ext=""
  [[ "$rust_triple" == *windows* ]] && bin_ext=".exe"

  local cargo_args=("$subcmd" --locked -p icebow-relay --bin icebow-relay --target "$triple" --manifest-path "$ROOT/Cargo.toml")
  local profile_dir="debug"
  local env_args=()
  if [[ "$subcmd" == "zigbuild" ]]; then
    has_zigbuild || die "--backend zigbuild requires both cargo-zigbuild and zig"
    # rustc passes -Wl,-O1 for ELF release links, which Zig >= 0.15 warns is deprecated
    # ("ignoring deprecated linker optimization setting"). Strip that single flag so real
    # linker diagnostics still surface without mutating RUSTFLAGS or busting Cargo's cache.
    local zig_shim
    zig_shim="$(make_zig_shim)"
    CLEANUP_DIRS+=("$zig_shim")
    env_args+=(PATH="$zig_shim:$PATH")
  fi
  if [[ "$PROFILE" == "release" ]]; then
    cargo_args+=(--release)
    profile_dir="release"
    if [[ "$STRIP" == true ]]; then
      env_args+=(CARGO_PROFILE_RELEASE_STRIP=symbols)
    fi
  fi

  echo "Building icebow-relay for $triple ($PROFILE, $subcmd)…"
  env ${env_args[@]+"${env_args[@]}"} cargo "${cargo_args[@]}"

  local built="$target_dir/$rust_triple/$profile_dir/icebow-relay$bin_ext"
  [[ -f "$built" ]] || die "cargo did not produce $built"
  mkdir -p "$(dirname "$dest")"
  cp "$built" "$dest"
  [[ -n "$bin_ext" ]] || chmod 0755 "$dest"
}

build_docker() {
  local triple="$1" docker_platform="$2" dest="$3"
  local rust_triple="${triple%%.*}"
  [[ -n "$docker_platform" ]] || die "--backend docker only supports Linux targets (got $triple)"
  has_docker || die "docker is not available or the Docker daemon is not running"

  local profile_flag="" profile_dir="debug" strip_env=""
  if [[ "$PROFILE" == "release" ]]; then
    profile_flag="--release"
    profile_dir="release"
    if [[ "$STRIP" == true ]]; then
      strip_env="CARGO_PROFILE_RELEASE_STRIP=symbols"
    fi
  fi

  echo "Building icebow-relay for $rust_triple ($PROFILE, docker $docker_platform)…"
  mkdir -p "$(dirname "$dest")"
  local out_dir out_name
  out_dir="$(cd "$(dirname "$dest")" && pwd -P)"
  out_name="$(basename "$dest")"

  local musl_setup=""
  if [[ "$rust_triple" == *-musl ]]; then
    musl_setup="apt-get update -qq && apt-get install -y -qq --no-install-recommends musl-tools >/dev/null && rustup target add ${rust_triple} &&"
  else
    musl_setup="rustup target add ${rust_triple} &&"
  fi

  docker run --rm \
    --platform "$docker_platform" \
    -v "$ROOT:/src:ro" \
    -v "$out_dir:/out" \
    -v "icebow-relay-cargo-registry:/usr/local/cargo/registry" \
    -v "icebow-relay-cargo-target-${rust_triple}:/target" \
    -w /src \
    rust:1-slim-bookworm \
    sh -eu -c "
      ${musl_setup}
      CARGO_TARGET_DIR=/target ${strip_env} cargo build ${profile_flag} --locked -p icebow-relay --bin icebow-relay --target ${rust_triple}
      install -m 0755 /target/${rust_triple}/${profile_dir}/icebow-relay /out/${out_name}
    "
}

dest_for() {
  local artifact="$1"
  if [[ -z "$OUT_ARG" ]]; then
    echo "$OUT/relay/$artifact"
  elif ((${#TARGETS[@]} == 1)) && [[ ! -d "$OUT_ARG" && "$OUT_ARG" != */ ]]; then
    echo "$OUT_ARG"
  else
    echo "${OUT_ARG%/}/$artifact"
  fi
}

BUILT_PATHS=()
for spec in "${TARGETS[@]}"; do
  resolved="$(resolve_target "$spec")"
  IFS=$'\t' read -r triple artifact docker_platform <<<"$resolved"
  backend="$(choose_backend "$triple" "$docker_platform")"
  dest="$(dest_for "$artifact")"

  case "$backend" in
    native)   build_cargo build "$triple" "$dest" ;;
    zigbuild) build_cargo zigbuild "$triple" "$dest" ;;
    docker)   build_docker "$triple" "$docker_platform" "$dest" ;;
  esac

  BUILT_PATHS+=("$dest")
  if command -v file >/dev/null 2>&1; then
    echo "Built $dest ($(du -h "$dest" | awk '{print $1}'))"
    echo "  $(file -b "$dest")"
  else
    echo "Built $dest"
  fi
done

if ((${#BUILT_PATHS[@]} == 1)) && [[ "${BUILT_PATHS[0]}" == *linux* ]]; then
  echo "To install on a Linux VPS:"
  echo "  scp ${BUILT_PATHS[0]} scripts/install-relay.sh <vps>:/tmp/"
  echo "  ssh <vps> 'sudo sh /tmp/install-relay.sh --bin /tmp/$(basename "${BUILT_PATHS[0]}") <domain> [<email>]'"
fi
