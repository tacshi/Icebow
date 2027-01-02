#!/usr/bin/env bash

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd -P)"
OUT="$ROOT/build"

nsh_json() {
  python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))[sys.argv[2]])' "$ROOT/nsh.json" "$1"
}

# shellcheck disable=SC2034 # read by the scripts that source this
{
  APP_NAME="$(nsh_json name)"
  APP_ID="$(nsh_json id)"
  VERSION="$(nsh_json version)"
}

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

# nsh 0.10.x rejects apps whose direct nsh-* dependencies are redirected by
# [patch.crates-io] to paths outside a full longbridge/nsh checkout. Stage a
# thin wrapper package inside build/nsh-package (which still inherits
# $ROOT/.cargo/config.toml so all local patches apply when Cargo compiles)
# whose only direct nsh-* dependencies come from crates.io.
prepare_nsh_package_stage() {
  local stage="$1"
  python3 - "$ROOT" "$stage" <<'PY'
import json
import os
import re
import shutil
import sys

root, stage = sys.argv[1], sys.argv[2]
os.makedirs(stage, exist_ok=True)


def write_if_changed(path: str, content: str) -> None:
    try:
        with open(path, "r", encoding="utf-8") as fh:
            if fh.read() == content:
                return
    except FileNotFoundError:
        pass
    with open(path, "w", encoding="utf-8") as fh:
        fh.write(content)


def find_nsh_core_version() -> str:
    lock_path = os.path.join(root, "Cargo.lock")
    if os.path.isfile(lock_path):
        with open(lock_path, "r", encoding="utf-8") as fh:
            lock = fh.read()
        m = re.search(
            r'\[\[package\]\]\s+name\s*=\s*"nsh-core"\s+version\s*=\s*"([^"]+)"',
            lock,
        )
        if m:
            return m.group(1)
    toml_path = os.path.join(root, "Cargo.toml")
    with open(toml_path, "r", encoding="utf-8") as fh:
        toml = fh.read()
    m = re.search(r'^\s*nsh-core\s*=\s*\{[^}]*version\s*=\s*"([^"]+)"', toml, re.M)
    if m:
        return m.group(1)
    m = re.search(r'^\s*nsh-core\s*=\s*"([^"]+)"', toml, re.M)
    if m:
        return m.group(1)
    raise SystemExit("could not determine nsh-core version from Cargo.lock or Cargo.toml")


def patched_crates() -> set[str]:
    cfg_path = os.path.join(root, ".cargo", "config.toml")
    if not os.path.isfile(cfg_path):
        return set()
    patched = set()
    in_patch = False
    with open(cfg_path, "r", encoding="utf-8") as fh:
        for raw in fh:
            line = raw.strip()
            if not line or line.startswith("#"):
                continue
            if line.startswith("["):
                in_patch = line.startswith("[patch.")
                continue
            if in_patch and "=" in line:
                key = line.split("=", 1)[0].strip().strip('"').strip("'")
                if key:
                    patched.add(key)
    return patched


def rebase_path(value):
    if isinstance(value, str):
        if not value or os.path.isabs(value):
            return value
        return os.path.relpath(os.path.join(root, value), stage).replace("\\", "/")
    if isinstance(value, dict):
        return {k: rebase_path(v) for k, v in value.items()}
    return value


nsh_version = find_nsh_core_version()
patched = patched_crates()
root_rel = os.path.relpath(root, stage).replace("\\", "/")

with open(os.path.join(root, "nsh.json"), "r", encoding="utf-8") as fh:
    manifest = json.load(fh)

app_version = str(manifest.get("version", "0.1.0"))
app_id = str(manifest.get("id", "dev.icebow.app"))
manifest["rust"] = "."
if os.environ.get("ICEBOW_NO_SELF_UPDATE", "").strip().lower() in ("1", "true", "yes"):
    manifest.pop("updater", None)
for key in ("icon", "theme"):
    if key in manifest:
        manifest[key] = rebase_path(manifest[key])


def load_android_fcm_meta() -> dict[str, str]:
    project_id = os.environ.get("ICEBOW_FCM_PROJECT_ID", "").strip()
    sender_id = os.environ.get("ICEBOW_FCM_SENDER_ID", "").strip()
    fcm_app_id = os.environ.get("ICEBOW_FCM_APP_ID", "").strip()
    api_key = os.environ.get("ICEBOW_FCM_API_KEY", "").strip()
    gs_path = os.environ.get("ICEBOW_ANDROID_GOOGLE_SERVICES", "").strip() or os.path.join(
        root, "packaging", "android", "notices", "google-services.json"
    )
    if os.path.isfile(gs_path):
        with open(gs_path, "r", encoding="utf-8") as fh:
            gs = json.load(fh)
        info = gs.get("project_info") or {}
        project_id = project_id or str(info.get("project_id") or "").strip()
        sender_id = sender_id or str(info.get("project_number") or "").strip()
        clients = gs.get("client") or []
        chosen = None
        for client in clients:
            pkg = ((client.get("client_info") or {}).get("android_client_info") or {}).get("package_name")
            if pkg == app_id:
                chosen = client
                break
        if chosen is None and clients:
            chosen = clients[0]
        if chosen:
            fcm_app_id = fcm_app_id or str((chosen.get("client_info") or {}).get("mobilesdk_app_id") or "").strip()
            keys = chosen.get("api_key") or []
            if keys and isinstance(keys[0], dict):
                api_key = api_key or str(keys[0].get("current_key") or "").strip()
    if project_id and sender_id and fcm_app_id and api_key:
        return {
            "dev.icebow.app.fcm.project_id": project_id,
            "dev.icebow.app.fcm.sender_id": sender_id,
            "dev.icebow.app.fcm.app_id": fcm_app_id,
            "dev.icebow.app.fcm.api_key": api_key,
        }
    return {}


fcm_meta = load_android_fcm_meta()
if fcm_meta:
    from xml.sax.saxutils import escape as xml_escape

    android_cfg = manifest.setdefault("android", {})
    app_tags = list(android_cfg.get("application") or [])
    for k, v in fcm_meta.items():
        app_tags.append(f'<meta-data android:name="{xml_escape(k)}" android:value="{xml_escape(v)}" />')
    android_cfg["application"] = app_tags

write_if_changed(
    os.path.join(stage, "nsh.json"),
    json.dumps(manifest, indent=2) + "\n",
)

cargo_lines = [
    "[workspace]",
    "",
    "[package]",
    'name = "icebow-package"',
    f'version = "{app_version}"',
    'edition = "2024"',
    "publish = false",
    "",
    "[lib]",
    'path = "lib.rs"',
    "",
    "[dependencies]",
    f'icebow = {{ path = "{root_rel}" }}',
    f'nsh-core = "{nsh_version}"',
]
for target_os, crate in (
    ("linux", "nsh-platform-linux"),
    ("macos", "nsh-platform-macos"),
    ("windows", "nsh-platform-windows"),
):
    if crate not in patched:
        cargo_lines.extend([
            "",
            f'[target.\'cfg(target_os = "{target_os}")\'.dependencies]',
            f'{crate} = {{ version = "{nsh_version}", default-features = false }}',
        ])

write_if_changed(
    os.path.join(stage, "Cargo.toml"),
    "\n".join(cargo_lines) + "\n",
)

write_if_changed(
    os.path.join(stage, "lib.rs"),
    "\n".join([
        "use nsh_core::prelude::*;",
        "",
        "pub use icebow::App;",
        "",
        '#[native_module("icebow/package")]',
        "fn native(_registry: &mut Registry) {}",
        "",
    ]),
)

root_lock = os.path.join(root, "Cargo.lock")
stage_lock = os.path.join(stage, "Cargo.lock")
if os.path.isfile(root_lock):
    if not os.path.isfile(stage_lock) or os.path.getmtime(root_lock) > os.path.getmtime(stage_lock):
        shutil.copy2(root_lock, stage_lock)
PY
}

# A release keeps the line tables of its programs beside them, not in them, so a backtrace in a
# person's app.log can be read (`scripts/read-backtrace.sh`).
keep_symbols() {
  export CARGO_PROFILE_RELEASE_DEBUG=line-tables-only
  export CARGO_PROFILE_RELEASE_SPLIT_DEBUGINFO=packed
  export CARGO_PROFILE_RELEASE_STRIP=none
}

nsh_package() {
  command -v nsh >/dev/null 2>&1 || die "The nsh command line is needed: https://nsh.dev"
  local target="$1" out="$2"
  shift 2
  rm -rf "$out"
  remove_stale_builds
  local stage="$OUT/nsh-package"
  prepare_nsh_package_stage "$stage"
  # Use parallel ThinLTO across all CPU cores instead of single-threaded fat LTO in nsh's runner/web profiles.
  (cd "$ROOT" && quiet env \
    CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$ROOT/target}" \
    CARGO_PROFILE_RUNNER_LTO="${CARGO_PROFILE_RUNNER_LTO:-thin}" \
    CARGO_PROFILE_RUNNER_CODEGEN_UNITS="${CARGO_PROFILE_RUNNER_CODEGEN_UNITS:-16}" \
    CARGO_PROFILE_WEB_LTO="${CARGO_PROFILE_WEB_LTO:-thin}" \
    CARGO_PROFILE_WEB_CODEGEN_UNITS="${CARGO_PROFILE_WEB_CODEGEN_UNITS:-16}" \
    nsh package --target "$target" --out "$out" "$@" "$stage")
}

# NSH 0.11.1 can put the single-scene flag at the plist root and rejects
# a manifest in nsh.json. Move it before the extensions and icons re-sign the app.
ios_scene_manifest() {
  python3 - "$1/Info.plist" <<'PY'
import plistlib, sys
from pathlib import Path

path = Path(sys.argv[1])
info = plistlib.loads(path.read_bytes())
key = "UIApplicationSupportsMultipleScenes"
if key in info or "UIApplicationSceneManifest" not in info:
    manifest = info.setdefault("UIApplicationSceneManifest", {})
    manifest.setdefault(key, info.pop(key, False))
    path.write_bytes(plistlib.dumps(info))
PY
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

# The newest Android NDK here, or the one ANDROID_NDK_HOME names.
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

# The compilers inside the NDK `$1`, for the computer this runs on.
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

# Makes a folder with a `zig` that leaves out what rustc asks of a linker and Zig does not take, for
# the front of PATH: -Wl,-O1, which Zig >= 0.15 warns is deprecated, and the Cortex-A53 workaround
# of arm64 Linux, which it refuses. Real linker diagnostics still surface, RUSTFLAGS stay as they
# are and so does Cargo's cache.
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
    [[ "\$arg" == -Wl,-O1 || "\$arg" == -Wl,--fix-cortex-a53-843419 ]] && continue
    args+=("\$arg")
  done
  exec $(printf '%q' "$real_zig") "\$sub" \${args[@]+"\${args[@]}"}
fi
exec $(printf '%q' "$real_zig") "\$@"
EOF
  chmod +x "$dir/zig"
  echo "$dir"
}
