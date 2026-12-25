#!/usr/bin/env bash
set -euo pipefail
source "$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)/common.sh"

show_help() {
  cat <<'HELP'
Builds Icebow as an APK signed with the debug key, installs it on the Android devices connected
over USB or wireless debugging, and opens it.

  scripts/run-apk.sh                    lists the connected devices and asks which (fast debug build)
  scripts/run-apk.sh --device <device>  a device by serial or model (repeat for several)
  scripts/run-apk.sh --all              every device ready now
  scripts/run-apk.sh --release          optimized build with `nsh package` instead of Cargo debug
  scripts/run-apk.sh --apk [path]       package a signed .apk for OTA install (skips device install unless --device/--all is given)
  scripts/run-apk.sh --aab [path]       package a signed Android App Bundle, for Google Play (arm64-v8a and armeabi-v7a)
  scripts/run-apk.sh --abi <abis>       comma-separated ABIs (arm64-v8a, armeabi-v7a, x86_64, or all; default: arm64-v8a with --apk)
  scripts/run-apk.sh --no-launch        install without opening
  scripts/run-apk.sh --list             only list the devices

By default this builds unoptimized libnsh.so with Cargo (fast incremental dev rebuilds, reusing a
cached APK shell of manifest, resources, fonts, and dex without running `nsh package`). Pass
--release for an optimized build via `nsh package`.

Signing: ICEBOW_ANDROID_KEYSTORE, ICEBOW_ANDROID_KEY_ALIAS and ICEBOW_ANDROID_KEYSTORE_PASS name a release
key; unset, the debug key is used, which --aab refuses.

Asked which devices, answer with numbers ("1", "1,3", "1 3"), "a" for all, or Enter for those
ready. A device that has not allowed this computer to debug it is listed as [unauthorized]:
unlock it and accept the prompt, then run this again.

Only the ABIs of the chosen devices are built (or --abi / arm64-v8a when packaging with --apk).
adb comes from the Android SDK (ANDROID_HOME, else ~/Library/Android/sdk), before any other on the PATH.
HELP
}

REQUESTED=()
ALL=false
LAUNCH=true
LIST=false
RELEASE=false
APK_MODE=false
APK_OUT=""
AAB=false
REQUESTED_ABIS=""
while [[ $# -gt 0 ]]; do
  case "$1" in
    --device) REQUESTED+=("${2:?--device needs a serial or model}"); shift 2 ;;
    --all) ALL=true; shift ;;
    --debug) RELEASE=false; shift ;;
    --release) RELEASE=true; shift ;;
    --apk=*)
      APK_MODE=true
      APK_OUT="${1#--apk=}"
      shift
      ;;
    --apk)
      APK_MODE=true
      if [[ $# -ge 2 && "$2" != -* ]]; then
        APK_OUT="$2"
        shift 2
      else
        shift
      fi
      ;;
    --aab)
      AAB=true RELEASE=true APK_MODE=true
      if [[ $# -ge 2 && "$2" != -* ]]; then
        APK_OUT="$2"
        shift 2
      else
        shift
      fi
      ;;
    --abi=*)
      REQUESTED_ABIS="${1#--abi=}"
      shift
      ;;
    --abi)
      REQUESTED_ABIS="${2:?--abi needs a comma-separated list of ABIs}"
      shift 2
      ;;
    --no-launch) LAUNCH=false; shift ;;
    --list) LIST=true; shift ;;
    -h|--help) show_help; exit 0 ;;
    *) die "unknown option: $1 (see --help)" ;;
  esac
done

INSTALL_DEVICES=true
if [[ "$APK_MODE" == true && ${#REQUESTED[@]} -eq 0 && "$ALL" == false ]]; then
  INSTALL_DEVICES=false
fi

find_sdk() {
  if [[ -z "${ANDROID_HOME:-}" ]]; then
    local sdk
    for sdk in "${ANDROID_SDK_ROOT:-}" "$HOME/Library/Android/sdk" "$HOME/Android/Sdk"; do
      if [[ -n "$sdk" && -d "$sdk/platform-tools" ]]; then
        export ANDROID_HOME="$sdk"
        break
      fi
    done
  fi
  [[ -n "${ANDROID_HOME:-}" ]] || die "no Android SDK found. Name it in ANDROID_HOME."
  # The SDK's adb first: a Homebrew cask's copy can be quarantined, and macOS refuses to run it.
  export PATH="$ANDROID_HOME/platform-tools:$PATH"
  if [[ "$LIST" == true || "$INSTALL_DEVICES" == true ]]; then
    command -v adb >/dev/null 2>&1 || die "no adb in $ANDROID_HOME/platform-tools."
  fi
  if [[ -z "${ANDROID_NDK_HOME:-}" && -d "$ANDROID_HOME/ndk" ]]; then
    local ndk
    ndk="$(find "$ANDROID_HOME/ndk" -mindepth 1 -maxdepth 1 -type d | sort -V | tail -n 1)"
    [[ -z "$ndk" ]] || export ANDROID_NDK_HOME="$ndk"
  fi
}

with_timeout() {
  local secs="$1"
  shift
  if command -v timeout >/dev/null 2>&1; then
    timeout "$secs" "$@"
  elif command -v gtimeout >/dev/null 2>&1; then
    gtimeout "$secs" "$@"
  else
    python3 -c 'import subprocess, sys; sys.exit(subprocess.run(sys.argv[2:], timeout=float(sys.argv[1])).returncode)' "$secs" "$@"
  fi
}

SERIALS=()
NAMES=()
READY=()
discover() {
  local serial state rest model output
  echo "Looking for devices…"
  output="$(with_timeout 20 adb devices -l 2>/dev/null)" || die "adb could not list the devices."
  while read -r serial state rest; do
    [[ -n "$serial" && "$serial" != List ]] || continue
    model="$(sed -n 's/.*model:\([^ ]*\).*/\1/p' <<<"$rest" | tr _ ' ')"
    SERIALS+=("$serial")
    NAMES+=("${model:-$serial}")
    READY+=("$state")
  done <<<"$output"
  ((${#SERIALS[@]} > 0)) || die "no Android device is connected. Plug one in with USB debugging on."
}

listed() {
  local i suffix
  for i in "${!SERIALS[@]}"; do
    suffix=""
    [[ "${READY[$i]}" == device ]] || suffix="   [${READY[$i]}]"
    printf '  %d) %s — %s%s\n' "$((i + 1))" "${NAMES[$i]}" "${SERIALS[$i]}" "$suffix"
  done
}

CHOSEN=()
choose() {
  local index="$1" existing
  for existing in ${CHOSEN[@]+"${CHOSEN[@]}"}; do
    [[ "$existing" == "$index" ]] && return 0
  done
  CHOSEN+=("$index")
}
choose_ready() {
  local i
  for i in "${!SERIALS[@]}"; do
    if [[ "${READY[$i]}" == device ]]; then choose "$i"; fi
  done
  ((${#CHOSEN[@]} > 0))
}
find_device() {
  local i
  for i in "${!SERIALS[@]}"; do
    if [[ "${SERIALS[$i]}" == "$1" || "${NAMES[$i]}" == "$1" ]]; then
      echo "$i"
      return 0
    fi
  done
  return 1
}
parse_answer() {
  local answer="$1" token
  local picked=()
  if [[ -z "${answer// /}" ]]; then
    choose_ready && return 0
    echo "No device is ready: allow USB debugging on one, or pick one by number to try it anyway."
    return 1
  fi
  if [[ "$answer" == a || "$answer" == all ]]; then
    for token in "${!SERIALS[@]}"; do choose "$token"; done
    return 0
  fi
  for token in ${answer//,/ }; do
    [[ "$token" =~ ^[0-9]+$ ]] && ((token >= 1 && token <= ${#SERIALS[@]})) || return 1
    picked+=("$((token - 1))")
  done
  ((${#picked[@]} > 0)) || return 1
  for token in "${picked[@]}"; do choose "$token"; done
}
select_devices() {
  local i requested answer
  if ((${#REQUESTED[@]} > 0)); then
    for requested in "${REQUESTED[@]}"; do
      i="$(find_device "$requested")" || die "'$requested' is not a connected device."
      choose "$i"
    done
  elif [[ "$ALL" == true ]]; then
    choose_ready || die "no device is ready. Allow USB debugging on one, or name one with --device."
  elif [[ ! -t 0 ]]; then
    choose_ready || die "no device is ready. Name one with --device (repeatable), or --all."
  else
    echo "Devices:"
    listed
    while true; do
      printf 'Which [1-%d, comma separated, "a" for all, Enter for those ready]: ' "${#SERIALS[@]}"
      read -r answer
      parse_answer "$answer" && break
      [[ -z "${answer// /}" ]] || echo "Not a choice."
    done
  fi
  for i in "${CHOSEN[@]}"; do
    echo "On: ${NAMES[$i]} — ${SERIALS[$i]}"
  done
}

# The ABIs the chosen devices run, among those nsh builds; empty for nsh's default.
device_abis() {
  local i abi abis=""
  for i in "${CHOSEN[@]}"; do
    abi="$(with_timeout 10 adb -s "${SERIALS[$i]}" shell getprop ro.product.cpu.abi 2>/dev/null | tr -d '\r')" || continue
    case "$abi" in
      arm64-v8a|armeabi-v7a|x86_64) [[ ",$abis," == *",$abi,"* ]] || abis="${abis:+$abis,}$abi" ;;
    esac
  done
  echo "$abis"
}

normalize_abis() {
  local raw="$1" out="" abi
  [[ "$raw" == "all" ]] && { echo ""; return 0; }
  IFS=',' read -ra _PARTS <<<"$raw"
  for abi in "${_PARTS[@]}"; do
    case "$abi" in
      arm64-v8a|armeabi-v7a|x86_64)
        [[ ",$out," == *",$abi,"* ]] || out="${out:+$out,}$abi"
        ;;
      "") ;;
      *) die "unsupported ABI '$abi' (expected arm64-v8a, armeabi-v7a, x86_64, or all)" ;;
    esac
  done
  [[ -n "$out" ]] || die "--abi requires at least one ABI (arm64-v8a, armeabi-v7a, x86_64, or all)"
  echo "$out"
}

find_keytool() {
  if command -v keytool >/dev/null 2>&1; then
    command -v keytool
    return 0
  fi
  local candidate
  for candidate in \
    "${JAVA_HOME:-}/bin/keytool" \
    "/Applications/Android Studio.app/Contents/jbr/Contents/Home/bin/keytool"; do
    if [[ -x "$candidate" ]]; then
      echo "$candidate"
      return 0
    fi
  done
  return 1
}

find_build_tools() {
  local bt
  bt="$(find "$ANDROID_HOME/build-tools" -mindepth 1 -maxdepth 1 -type d 2>/dev/null | sort -V | tail -n 1)"
  [[ -n "$bt" && -d "$bt" ]] || die "no Android SDK build-tools found under $ANDROID_HOME/build-tools"
  echo "$bt"
}

find_android_jar() {
  local platform
  platform="$(find "$ANDROID_HOME/platforms" -mindepth 1 -maxdepth 1 -type d -name 'android-*' 2>/dev/null | sort -V | tail -n 1)"
  [[ -n "$platform" && -f "$platform/android.jar" ]] ||
    die "no Android SDK platform android.jar found under $ANDROID_HOME/platforms"
  echo "$platform/android.jar"
}

find_ndk_prebuilt() {
  local ndk="${ANDROID_NDK_HOME:-}" dir
  [[ -n "$ndk" && -d "$ndk" ]] ||
    die "Android NDK not found. Set ANDROID_NDK_HOME or install an NDK under $ANDROID_HOME/ndk."
  for dir in \
    "$ndk/toolchains/llvm/prebuilt/darwin-arm64" \
    "$ndk/toolchains/llvm/prebuilt/darwin-x86_64" \
    "$ndk/toolchains/llvm/prebuilt/linux-x86_64"; do
    if [[ -d "$dir/bin" ]]; then
      echo "$dir"
      return 0
    fi
  done
  die "no LLVM prebuilt toolchain found under $ndk/toolchains/llvm/prebuilt"
}

find_nsh_android_dex() {
  local candidate nsh_bin nsh_real
  if [[ -n "${NSH_RUNTIME_ANDROID_DEX:-}" && -f "$NSH_RUNTIME_ANDROID_DEX" ]]; then
    echo "$NSH_RUNTIME_ANDROID_DEX"
    return 0
  fi
  if command -v nsh >/dev/null 2>&1; then
    nsh_bin="$(command -v nsh)"
    nsh_real="$(python3 -c 'import os, sys; print(os.path.realpath(sys.argv[1]))' "$nsh_bin")"
    candidate="$(dirname "$(dirname "$nsh_real")")/runtime/android/release/classes.dex"
    if [[ -f "$candidate" ]]; then
      echo "$candidate"
      return 0
    fi
  fi
  candidate="$HOME/.nsh/runtime/android/release/classes.dex"
  if [[ -f "$candidate" ]]; then
    echo "$candidate"
    return 0
  fi
  return 1
}

ensure_debug_keystore() {
  local ks="$1" ks_alias="$2" ks_pass="$3"
  if [[ -f "$ks" ]]; then
    return 0
  fi
  local kt
  kt="$(find_keytool)" || die "keytool not found (install a JDK or set JAVA_HOME) to create $ks"
  mkdir -p "$(dirname "$ks")"
  quiet "$kt" -genkeypair -v -keystore "$ks" -storepass "$ks_pass" -alias "$ks_alias" \
    -keypass "$ks_pass" -keyalg RSA -keysize 2048 -validity 10000 -dname "CN=Android Debug,O=Android,C=US"
}

zipalign_and_sign() {
  local in_apk="$1" out_apk="$2" bt="$3"
  local zipalign="$bt/zipalign" apksigner="$bt/apksigner"
  [[ -x "$zipalign" && -x "$apksigner" ]] ||
    die "Android SDK build-tools (zipalign, apksigner) are needed in $bt"

  local ks="${ICEBOW_ANDROID_KEYSTORE:-$HOME/.android/debug.keystore}"
  local ks_alias="${ICEBOW_ANDROID_KEY_ALIAS:-androiddebugkey}"
  local ks_pass="${ICEBOW_ANDROID_KEYSTORE_PASS:-android}"
  ensure_debug_keystore "$ks" "$ks_alias" "$ks_pass"

  local tmp
  tmp="$(mktemp -d)"
  trap 'rm -rf "$tmp"' RETURN
  if grep -q -- '-P ' <<<"$("$zipalign" 2>&1 || true)"; then
    quiet "$zipalign" -P 16 -f 4 "$in_apk" "$tmp/aligned.apk"
  else
    echo "Warning: zipalign lacks -P 16; falling back to 4 KB alignment (Android 15+ 16 KB devices need build-tools 35+)." >&2
    quiet "$zipalign" -p -f 4 "$in_apk" "$tmp/aligned.apk"
  fi
  mkdir -p "$(dirname "$out_apk")"
  quiet "$apksigner" sign --ks "$ks" --ks-pass "pass:$ks_pass" --key-pass "pass:$ks_pass" \
    --ks-key-alias "$ks_alias" --out "$tmp/signed.apk" "$tmp/aligned.apk"
  mv "$tmp/signed.apk" "$out_apk"
}

write_android_manifest() {
  local out_xml="$1" has_icon="$2"
  python3 - "$ROOT/nsh.json" "$out_xml" "$has_icon" "$ROOT" <<'PY'
import json, os, sys
from xml.sax.saxutils import escape

with open(sys.argv[1], "r", encoding="utf-8") as fh:
    nsh = json.load(fh)

name = str(nsh["name"])
app_id = str(nsh["id"])
version = str(nsh["version"])
build = str(nsh.get("build", 1))
schemes = [str(s) for s in nsh.get("schemes", []) if s]
android_cfg = nsh.get("android") or {}
extra_perms = [str(p) for p in android_cfg.get("permissions", []) if p]
has_icon = sys.argv[3] == "1"
root_dir = sys.argv[4]

fcm_project = os.environ.get("ICEBOW_FCM_PROJECT_ID", "").strip()
fcm_sender = os.environ.get("ICEBOW_FCM_SENDER_ID", "").strip()
fcm_app_id = os.environ.get("ICEBOW_FCM_APP_ID", "").strip()
fcm_api_key = os.environ.get("ICEBOW_FCM_API_KEY", "").strip()
gs_path = os.environ.get("ICEBOW_ANDROID_GOOGLE_SERVICES", "").strip() or os.path.join(
    root_dir, "packaging", "android", "notices", "google-services.json"
)
if os.path.isfile(gs_path):
    with open(gs_path, "r", encoding="utf-8") as fh:
        gs = json.load(fh)
    info = gs.get("project_info") or {}
    fcm_project = fcm_project or str(info.get("project_id") or "").strip()
    fcm_sender = fcm_sender or str(info.get("project_number") or "").strip()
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
            fcm_api_key = fcm_api_key or str(keys[0].get("current_key") or "").strip()

perms = [
    f"{app_id}.DYNAMIC_RECEIVER_NOT_EXPORTED_PERMISSION",
    "android.permission.INTERNET",
    "android.permission.ACCESS_NETWORK_STATE",
]
for perm in extra_perms:
    if perm not in perms:
        perms.append(perm)

lines = [
    '<?xml version="1.0" encoding="utf-8"?>',
    f'<manifest xmlns:android="http://schemas.android.com/apk/res/android"',
    f'    package="{escape(app_id)}"',
    f'    android:versionCode="{escape(build)}"',
    f'    android:versionName="{escape(version)}">',
    '    <uses-sdk android:minSdkVersion="26" android:targetSdkVersion="35" />',
    f'    <permission android:name="{escape(app_id)}.DYNAMIC_RECEIVER_NOT_EXPORTED_PERMISSION"',
    '        android:protectionLevel="signature" />',
]
for perm in perms:
    lines.append(f'    <uses-permission android:name="{escape(perm)}" />')

lines.extend([
    '    <queries>',
    '        <package android:name="com.google.android.gms" />',
    '        <intent>',
    '            <action android:name="com.google.android.c2dm.intent.REGISTER" />',
    '        </intent>',
    '        <intent>',
    '            <action android:name="android.intent.action.PROCESS_TEXT" />',
    '            <data android:mimeType="text/plain" />',
    '        </intent>',
    '    </queries>',
    f'    <application android:label="{escape(name)}"',
])
if has_icon:
    lines.append('        android:icon="@mipmap/ic_launcher"')
lines.extend([
    '        android:debuggable="true"',
    '        android:extractNativeLibs="false"',
    '        android:enableOnBackInvokedCallback="true"',
    '        android:supportsRtl="true"',
    '        android:usesCleartextTraffic="true"',
    '        android:allowBackup="false"',
    '        android:theme="@android:style/Theme.Material.NoActionBar">',
    '        <meta-data android:name="com.longbridge.nsh.RUST" android:value="true" />',
    '        <provider android:name="com.longbridge.nsh.FilesProvider"',
    f'            android:authorities="{escape(app_id)}.files"',
    '            android:exported="false"',
    '            android:grantUriPermissions="true" />',
    '        <activity android:name="com.longbridge.nsh.AppActivity"',
    '            android:exported="true"',
    '            android:launchMode="singleTask"',
    '            android:windowSoftInputMode="adjustResize"',
    '            android:configChanges="orientation|screenSize|screenLayout|smallestScreenSize|keyboard|keyboardHidden|navigation|uiMode|density|fontScale|locale|layoutDirection">',
    '            <intent-filter>',
    '                <action android:name="android.intent.action.MAIN" />',
    '                <category android:name="android.intent.category.LAUNCHER" />',
    '            </intent-filter>',
])
for scheme in schemes:
    lines.extend([
        '            <intent-filter>',
        '                <action android:name="android.intent.action.VIEW" />',
        '                <category android:name="android.intent.category.DEFAULT" />',
        '                <category android:name="android.intent.category.BROWSABLE" />',
        f'                <data android:scheme="{escape(scheme)}" />',
        '            </intent-filter>',
    ])
lines.extend([
    '        </activity>',
    '        <receiver android:name="dev.icebow.app.notices.PushReceiver"',
    '            android:exported="true"',
    '            android:permission="com.google.android.c2dm.permission.SEND">',
    '            <intent-filter>',
    '                <action android:name="com.google.android.c2dm.intent.RECEIVE" />',
    '                <action android:name="com.google.android.c2dm.intent.REGISTRATION" />',
    f'                <category android:name="{escape(app_id)}" />',
    '            </intent-filter>',
    '        </receiver>',
    '        <receiver android:name="dev.icebow.app.notices.NoticeActionReceiver"',
    '            android:exported="false" />',
])
if fcm_project and fcm_sender and fcm_app_id and fcm_api_key:
    lines.extend([
        f'        <meta-data android:name="dev.icebow.app.fcm.project_id" android:value="{escape(fcm_project)}" />',
        f'        <meta-data android:name="dev.icebow.app.fcm.sender_id" android:value="{escape(fcm_sender)}" />',
        f'        <meta-data android:name="dev.icebow.app.fcm.app_id" android:value="{escape(fcm_app_id)}" />',
        f'        <meta-data android:name="dev.icebow.app.fcm.api_key" android:value="{escape(fcm_api_key)}" />',
    ])
lines.extend([
    '    </application>',
    '</manifest>',
])

with open(sys.argv[2], "w", encoding="utf-8") as fh:
    fh.write("\n".join(lines) + "\n")
PY
}

prepare_debug_base_apk() {
  local base_apk="$1" bt="$2" android_jar="$3" nsh_dex="$4"
  local aapt2="$bt/aapt2" d8="$bt/d8"
  [[ -x "$aapt2" ]] || die "aapt2 not found in $bt"

  local icon_png="" icon_rel
  icon_rel="$(nsh_json icon 2>/dev/null || true)"
  if [[ -n "$icon_rel" && -f "$ROOT/$icon_rel" ]]; then
    icon_png="$ROOT/$icon_rel"
  fi
  local sys_controls_jar="$ROOT/patches/nsh-system-controls/android/nsh-system-controls.jar"
  local sys_controls_dex="$OUT/android-debug-cache/sys-controls/classes.dex"
  local notices_jar="$ROOT/packaging/android/notices/icebow-notices.jar"
  local notices_dex="$OUT/android-debug-cache/notices/classes.dex"
  local gs_json="${ICEBOW_ANDROID_GOOGLE_SERVICES:-$ROOT/packaging/android/notices/google-services.json}"

  if [[ -f "$sys_controls_jar" ]]; then
    if [[ ! -f "$sys_controls_dex" || "$sys_controls_jar" -nt "$sys_controls_dex" ]]; then
      [[ -x "$d8" ]] || die "d8 not found in $bt (needed to dex nsh-system-controls.jar)"
      mkdir -p "$(dirname "$sys_controls_dex")"
      local dex_tmp
      dex_tmp="$(mktemp -d)"
      quiet "$d8" --min-api 26 --lib "$android_jar" --output "$dex_tmp" "$sys_controls_jar"
      mv "$dex_tmp/classes.dex" "$sys_controls_dex"
      rm -rf "$dex_tmp"
    fi
  fi

  if [[ -f "$notices_jar" ]]; then
    if [[ ! -f "$notices_dex" || "$notices_jar" -nt "$notices_dex" ]]; then
      [[ -x "$d8" ]] || die "d8 not found in $bt (needed to dex icebow-notices.jar)"
      mkdir -p "$(dirname "$notices_dex")"
      local dex_tmp
      dex_tmp="$(mktemp -d)"
      quiet "$d8" --min-api 26 --lib "$android_jar" --output "$dex_tmp" "$notices_jar"
      mv "$dex_tmp/classes.dex" "$notices_dex"
      rm -rf "$dex_tmp"
    fi
  fi

  local fresh=1
  if [[ ! -f "$base_apk" ]]; then
    fresh=0
  elif [[ "$ROOT/nsh.json" -nt "$base_apk" || "$ROOT/scripts/run-apk.sh" -nt "$base_apk" || "$nsh_dex" -nt "$base_apk" ]]; then
    fresh=0
  elif [[ -n "$icon_png" && "$icon_png" -nt "$base_apk" ]]; then
    fresh=0
  elif [[ -f "$sys_controls_dex" && "$sys_controls_dex" -nt "$base_apk" ]]; then
    fresh=0
  elif [[ -f "$notices_dex" && "$notices_dex" -nt "$base_apk" ]]; then
    fresh=0
  elif [[ -f "$gs_json" && "$gs_json" -nt "$base_apk" ]]; then
    fresh=0
  elif [[ -d "$ROOT/assets" ]]; then
    local newer_asset
    newer_asset="$(find "$ROOT/assets" -type f -newer "$base_apk" -print -quit 2>/dev/null || true)"
    [[ -z "$newer_asset" ]] || fresh=0
  fi

  if ((fresh == 1)); then
    return 0
  fi

  local tmp
  tmp="$(mktemp -d)"
  trap 'rm -rf "$tmp"' RETURN

  local has_icon=0
  local link_args=(-I "$android_jar" --manifest "$tmp/AndroidManifest.xml" --auto-add-overlay -o "$tmp/base.apk")
  if [[ -n "$icon_png" ]]; then
    has_icon=1
    mkdir -p "$tmp/res/mipmap-mdpi" "$tmp/res/mipmap-hdpi" "$tmp/res/mipmap-xhdpi" "$tmp/res/mipmap-xxhdpi" "$tmp/res/mipmap-xxxhdpi"
    if command -v sips >/dev/null 2>&1; then
      quiet sips -z 48 48 "$icon_png" --out "$tmp/res/mipmap-mdpi/ic_launcher.png"
      quiet sips -z 72 72 "$icon_png" --out "$tmp/res/mipmap-hdpi/ic_launcher.png"
      quiet sips -z 96 96 "$icon_png" --out "$tmp/res/mipmap-xhdpi/ic_launcher.png"
      quiet sips -z 144 144 "$icon_png" --out "$tmp/res/mipmap-xxhdpi/ic_launcher.png"
      quiet sips -z 192 192 "$icon_png" --out "$tmp/res/mipmap-xxxhdpi/ic_launcher.png"
    else
      cp "$icon_png" "$tmp/res/mipmap-xxxhdpi/ic_launcher.png"
    fi
    quiet "$aapt2" compile --dir "$tmp/res" -o "$tmp/res.zip"
    link_args+=("$tmp/res.zip")
  fi

  write_android_manifest "$tmp/AndroidManifest.xml" "$has_icon"

  if [[ -d "$ROOT/assets" ]]; then
    mkdir -p "$tmp/assets/nsh/assets/@icebow"
    cp -R "$ROOT/assets/." "$tmp/assets/nsh/assets/@icebow/"
    link_args+=(-A "$tmp/assets")
  fi

  quiet "$aapt2" link "${link_args[@]}"

  mkdir -p "$tmp/dex"
  cp "$nsh_dex" "$tmp/dex/classes.dex"
  local dex_files=(classes.dex)
  local dex_index=2
  if [[ -f "$sys_controls_dex" ]]; then
    cp "$sys_controls_dex" "$tmp/dex/classes${dex_index}.dex"
    dex_files+=("classes${dex_index}.dex")
    dex_index=$((dex_index + 1))
  fi
  if [[ -f "$notices_dex" ]]; then
    cp "$notices_dex" "$tmp/dex/classes${dex_index}.dex"
    dex_files+=("classes${dex_index}.dex")
  fi
  (cd "$tmp/dex" && zip -q "$tmp/base.apk" "${dex_files[@]}")

  mkdir -p "$(dirname "$base_apk")"
  mv "$tmp/base.apk" "$base_apk"
}

build_debug_android_abi() {
  local abi="$1" prebuilt="$2" target cc cxx env_target
  case "$abi" in
    arm64-v8a)
      target="aarch64-linux-android"
      cc="$prebuilt/bin/aarch64-linux-android26-clang"
      cxx="$prebuilt/bin/aarch64-linux-android26-clang++"
      env_target="AARCH64_LINUX_ANDROID"
      ;;
    armeabi-v7a)
      target="armv7-linux-androideabi"
      cc="$prebuilt/bin/armv7a-linux-androideabi26-clang"
      cxx="$prebuilt/bin/armv7a-linux-androideabi26-clang++"
      env_target="ARMV7_LINUX_ANDROIDEABI"
      ;;
    x86_64)
      target="x86_64-linux-android"
      cc="$prebuilt/bin/x86_64-linux-android26-clang"
      cxx="$prebuilt/bin/x86_64-linux-android26-clang++"
      env_target="X86_64_LINUX_ANDROID"
      ;;
    *) die "unsupported ABI '$abi'" ;;
  esac
  [[ -x "$cc" ]] || die "Android NDK compiler not found: $cc"
  local ar="$prebuilt/bin/llvm-ar"
  local ranlib="$prebuilt/bin/llvm-ranlib"
  local cc_key="CC_${target//-/_}"
  local cxx_key="CXX_${target//-/_}"
  local ar_key="AR_${target//-/_}"
  local ranlib_key="RANLIB_${target//-/_}"
  local linker_key="CARGO_TARGET_${env_target}_LINKER"

  quiet env \
    CARGO_PROFILE_DEV_DEBUG=0 \
    "$linker_key=$cc" \
    "$cc_key=$cc" \
    "$cxx_key=$cxx" \
    "$ar_key=$ar" \
    "$ranlib_key=$ranlib" \
    cargo build --target "$target" -p icebow-android --manifest-path "$ROOT/Cargo.toml"
}

# Embed libicebow_tsnet.so into the APK for every ABI present in lib/<abi>/ when not already bundled,
# keeping .so files uncompressed and 16 KB aligned, then re-signing atomically with the debug key.
# Puts the Tailscale helper in the bundle NSH made and signs it with the upload key. A bundle is
# signed as a .jar is, and Google Play signs what each device installs.
finish_aab() {
  local aab="$1" pair tmp jarsigner
  jarsigner="$(dirname "$(find_keytool)")/jarsigner"
  [[ -x "$jarsigner" ]] || die "jarsigner is needed, from the JDK (JAVA_HOME)"
  tmp="$(mktemp -d)"
  trap 'rm -rf "$tmp"' RETURN
  for pair in arm64-v8a:aarch64-linux-android armeabi-v7a:armv7-linux-androideabi x86_64:x86_64-linux-android; do
    local abi="${pair%%:*}" so="$OUT/tsnet/mobile/${pair#*:}/libicebow_tsnet.so"
    [[ -f "$so" ]] && unzip -l "$aab" "base/lib/$abi/*" >/dev/null 2>&1 || continue
    mkdir -p "$tmp/base/lib/$abi"
    cp "$so" "$tmp/base/lib/$abi/"
  done
  cp "$aab" "$tmp/work.aab"
  zip -q -d "$tmp/work.aab" 'META-INF/*.SF' 'META-INF/*.RSA' 'META-INF/*.DSA' 'META-INF/*.EC' META-INF/MANIFEST.MF >/dev/null 2>&1 || true
  if [[ -d "$tmp/base" ]]; then (cd "$tmp" && zip -q -r work.aab base); fi
  ICEBOW_STOREPASS="$ICEBOW_ANDROID_KEYSTORE_PASS" quiet "$jarsigner" -keystore "$ICEBOW_ANDROID_KEYSTORE" \
    -storepass:env ICEBOW_STOREPASS -sigalg SHA256withRSA -digestalg SHA-256 "$tmp/work.aab" "$ICEBOW_ANDROID_KEY_ALIAS"
  mv "$tmp/work.aab" "$aab"
}

embed_tsnet_so_in_apk() {
  local apk="$1"
  local abi target src added=0
  local tmp
  tmp="$(mktemp -d)"
  trap 'rm -rf "$tmp"' RETURN
  for abi in arm64-v8a armeabi-v7a x86_64; do
    case "$abi" in
      arm64-v8a) target="aarch64-linux-android" ;;
      armeabi-v7a) target="armv7-linux-androideabi" ;;
      x86_64) target="x86_64-linux-android" ;;
    esac
    src="$OUT/tsnet/mobile/$target/libicebow_tsnet.so"
    [[ -f "$src" ]] || continue
    unzip -l "$apk" "lib/$abi/*" >/dev/null 2>&1 || continue
    if unzip -l "$apk" "lib/$abi/libicebow_tsnet.so" >/dev/null 2>&1; then
      continue
    fi
    mkdir -p "$tmp/lib/$abi"
    cp "$src" "$tmp/lib/$abi/libicebow_tsnet.so"
    added=1
  done
  if ((added == 0)); then
    return 0
  fi

  local bt
  bt="$(find_build_tools)"
  cp "$apk" "$tmp/work.apk"
  # Remove stale v1 signatures before mutating and re-signing.
  zip -q -d "$tmp/work.apk" 'META-INF/*.SF' 'META-INF/*.RSA' 'META-INF/*.DSA' 'META-INF/*.EC' >/dev/null 2>&1 || true
  (cd "$tmp" && zip -0 -q "$tmp/work.apk" lib/*/libicebow_tsnet.so)
  zipalign_and_sign "$tmp/work.apk" "$apk" "$bt"
}

if [[ "$AAB" == true ]]; then
  [[ "$INSTALL_DEVICES" == false ]] || die "an App Bundle is for Google Play, not for a device: use --apk"
  [[ -n "${ICEBOW_ANDROID_KEYSTORE:-}" && -n "${ICEBOW_ANDROID_KEY_ALIAS:-}" && -n "${ICEBOW_ANDROID_KEYSTORE_PASS:-}" ]] ||
    die "Google Play takes a bundle signed with your upload key: set ICEBOW_ANDROID_KEYSTORE, ICEBOW_ANDROID_KEY_ALIAS and ICEBOW_ANDROID_KEYSTORE_PASS"
fi
find_sdk
if [[ "$LIST" == true ]]; then
  discover
  echo "Devices:"
  listed
  exit 0
fi
if [[ "$INSTALL_DEVICES" == true ]]; then
  discover
  select_devices
fi
start_log android-run
PACKAGE="$OUT/nsh/android"
if [[ -n "$REQUESTED_ABIS" ]]; then
  ABIS="$(normalize_abis "$REQUESTED_ABIS")"
elif [[ "$INSTALL_DEVICES" == true ]]; then
  ABIS="$(device_abis)"
elif [[ "$AAB" == true ]]; then
  ABIS="arm64-v8a,armeabi-v7a"
else
  ABIS="arm64-v8a"
fi
if [[ "$RELEASE" == false && -z "$ABIS" ]]; then
  if [[ "$REQUESTED_ABIS" == "all" ]]; then
    ABIS="arm64-v8a,armeabi-v7a,x86_64"
  else
    ABIS="arm64-v8a"
  fi
fi

TSNET_TARGETS=()
if [[ -z "$ABIS" ]]; then
  TSNET_TARGETS=(aarch64-linux-android armv7-linux-androideabi x86_64-linux-android)
else
  IFS=',' read -ra _ABI_LIST <<<"$ABIS"
  for _abi in "${_ABI_LIST[@]}"; do
    case "$_abi" in
      arm64-v8a) TSNET_TARGETS+=(aarch64-linux-android) ;;
      armeabi-v7a) TSNET_TARGETS+=(armv7-linux-androideabi) ;;
      x86_64) TSNET_TARGETS+=(x86_64-linux-android) ;;
    esac
  done
fi
((${#TSNET_TARGETS[@]} == 0)) || build_tsnet_mobile "${TSNET_TARGETS[@]}"

if [[ "$AAB" == true ]]; then
  echo "Building $APP_NAME $VERSION for Google Play ($ABIS)"
  nsh_package android "$PACKAGE" --format aab --abi "$ABIS"
  APK="$(find "$PACKAGE" -name '*.aab' -type f | head -n 1)"
  [[ -n "$APK" ]] || die "nsh made no .aab in $PACKAGE (log: $LOG)"
  finish_aab "$APK"
elif [[ "$RELEASE" == true ]]; then
  echo "Building $APP_NAME $VERSION for Android${ABIS:+ ($ABIS)} (release)"
  nsh_package android "$PACKAGE" ${ABIS:+--abi "$ABIS"}
  APK="$(find "$PACKAGE" -name '*.apk' -type f | head -n 1)"
  [[ -n "$APK" ]] || die "nsh made no APK in $PACKAGE (log: $LOG)"
  embed_tsnet_so_in_apk "$APK"
else
  echo "Building $APP_NAME $VERSION for Android ($ABIS, debug)"
  command -v cargo >/dev/null 2>&1 || die "the cargo command is needed: https://rustup.rs"
  command -v zip >/dev/null 2>&1 || die "the zip command is needed to package an .apk"
  BT="$(find_build_tools)"
  ANDROID_JAR="$(find_android_jar)"
  NDK_PREBUILT="$(find_ndk_prebuilt)"
  NSH_DEX="$(find_nsh_android_dex)" ||
    die "could not find NSH's Android runtime classes.dex (install nsh or pass --release)"

  BASE_APK="$OUT/android-debug-cache/base.apk"
  prepare_debug_base_apk "$BASE_APK" "$BT" "$ANDROID_JAR" "$NSH_DEX"

  TARGET_DIR="${CARGO_TARGET_DIR:-$ROOT/target}"
  STAGE_TMP="$(mktemp -d)"
  trap 'rm -rf "$STAGE_TMP"' EXIT
  cp "$BASE_APK" "$STAGE_TMP/work.apk"

  IFS=',' read -ra _DEBUG_ABIS <<<"$ABIS"
  for _abi in "${_DEBUG_ABIS[@]}"; do
    build_debug_android_abi "$_abi" "$NDK_PREBUILT"
    case "$_abi" in
      arm64-v8a) _target="aarch64-linux-android" ;;
      armeabi-v7a) _target="armv7-linux-androideabi" ;;
      x86_64) _target="x86_64-linux-android" ;;
    esac
    _so="$TARGET_DIR/$_target/debug/libicebow_android.so"
    [[ -f "$_so" ]] || die "cargo build made no $_so"
    mkdir -p "$STAGE_TMP/lib/$_abi"
    cp -c "$_so" "$STAGE_TMP/lib/$_abi/libnsh.so" 2>/dev/null || cp "$_so" "$STAGE_TMP/lib/$_abi/libnsh.so"
    _tsnet="$OUT/tsnet/mobile/$_target/libicebow_tsnet.so"
    if [[ -f "$_tsnet" ]]; then
      cp -c "$_tsnet" "$STAGE_TMP/lib/$_abi/libicebow_tsnet.so" 2>/dev/null ||
        cp "$_tsnet" "$STAGE_TMP/lib/$_abi/libicebow_tsnet.so"
    fi
  done

  (cd "$STAGE_TMP" && zip -0 -q "$STAGE_TMP/work.apk" lib/*/*.so)
  rm -rf "$PACKAGE"
  mkdir -p "$PACKAGE"
  APK="$PACKAGE/$APP_NAME.apk"
  zipalign_and_sign "$STAGE_TMP/work.apk" "$APK" "$BT"
  rm -rf "$STAGE_TMP"
  trap - EXIT
fi

if [[ "$APK_MODE" == true ]]; then
  if [[ -n "$APK_OUT" ]]; then
    mkdir -p "$(dirname "$APK_OUT")"
    cp "$APK" "$APK_OUT"
    APK="$APK_OUT"
  fi
  echo "Built $APK"
fi

if [[ "$INSTALL_DEVICES" == true ]]; then
  FAILED=()
  for i in "${CHOSEN[@]}"; do
    echo "Installing on ${NAMES[$i]}"
    if ! quiet with_timeout 300 adb -s "${SERIALS[$i]}" install -r "$APK"; then
      FAILED+=("${NAMES[$i]}")
      continue
    fi
    if [[ "$LAUNCH" == true ]]; then
      quiet with_timeout 30 adb -s "${SERIALS[$i]}" shell am force-stop "$APP_ID" || true
      quiet with_timeout 30 adb -s "${SERIALS[$i]}" shell monkey -p "$APP_ID" -c android.intent.category.LAUNCHER 1 ||
        FAILED+=("${NAMES[$i]} (opening it)")
    fi
  done
  if ((${#FAILED[@]} > 0)); then
    die "failed on ${#FAILED[@]} of ${#CHOSEN[@]} devices: $(printf '%s, ' "${FAILED[@]}" | sed 's/, $//')"
  fi
fi
echo "Done."
