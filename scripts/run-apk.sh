#!/usr/bin/env bash
set -euo pipefail
source "$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)/common.sh"

show_help() {
  cat <<'HELP'
Builds Icebow as an APK signed with the debug key, installs it on the Android devices connected
over USB or wireless debugging, and opens it.

  scripts/run-apk.sh                    lists the connected devices and asks which
  scripts/run-apk.sh --device <device>  a device by serial or model (repeat for several)
  scripts/run-apk.sh --all              every device ready now
  scripts/run-apk.sh --apk [path]       package a signed .apk for OTA install (skips device install unless --device/--all is given)
  scripts/run-apk.sh --abi <abis>       comma-separated ABIs (arm64-v8a, armeabi-v7a, x86_64, or all; default: arm64-v8a with --apk)
  scripts/run-apk.sh --no-launch        install without opening
  scripts/run-apk.sh --list             only list the devices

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
APK_MODE=false
APK_OUT=""
REQUESTED_ABIS=""
while [[ $# -gt 0 ]]; do
  case "$1" in
    --device) REQUESTED+=("${2:?--device needs a serial or model}"); shift 2 ;;
    --all) ALL=true; shift ;;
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
else
  ABIS="arm64-v8a"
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

# Embed libicebow_tsnet.so into the APK for every ABI present in lib/<abi>/ when not already bundled,
# keeping .so files uncompressed and 16 KB aligned, then re-signing atomically with the debug key.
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

  local bt zipalign apksigner
  local ks="${ICEBOW_ANDROID_KEYSTORE:-$HOME/.android/debug.keystore}"
  local ks_alias="${ICEBOW_ANDROID_KEY_ALIAS:-androiddebugkey}"
  local ks_pass="${ICEBOW_ANDROID_KEYSTORE_PASS:-android}"
  bt="$(find "$ANDROID_HOME/build-tools" -mindepth 1 -maxdepth 1 -type d 2>/dev/null | sort -V | tail -n 1)"
  zipalign="${bt:+$bt/zipalign}"
  apksigner="${bt:+$bt/apksigner}"
  [[ -x "$zipalign" && -x "$apksigner" ]] ||
    die "Android SDK build-tools (zipalign, apksigner) are needed to package libicebow_tsnet.so into $apk"

  if [[ ! -f "$ks" ]]; then
    local kt
    kt="$(find_keytool)" || die "keytool not found (install a JDK or set JAVA_HOME) to create $ks"
    mkdir -p "$(dirname "$ks")"
    quiet "$kt" -genkeypair -v -keystore "$ks" -storepass "$ks_pass" -alias "$ks_alias" \
      -keypass "$ks_pass" -keyalg RSA -keysize 2048 -validity 10000 -dname "CN=Android Debug,O=Android,C=US"
  fi

  cp "$apk" "$tmp/work.apk"
  # Remove stale v1 signatures before mutating and re-signing.
  zip -q -d "$tmp/work.apk" 'META-INF/*.SF' 'META-INF/*.RSA' 'META-INF/*.DSA' 'META-INF/*.EC' >/dev/null 2>&1 || true
  (cd "$tmp" && zip -0 -q "$tmp/work.apk" lib/*/libicebow_tsnet.so)
  if "$zipalign" --help 2>&1 | grep -q -- '-P '; then
    quiet "$zipalign" -P 16 -f 4 "$tmp/work.apk" "$tmp/aligned.apk"
  else
    echo "Warning: zipalign lacks -P 16; falling back to 4 KB alignment (Android 15+ 16 KB devices need build-tools 35+)." >&2
    quiet "$zipalign" -p -f 4 "$tmp/work.apk" "$tmp/aligned.apk"
  fi
  quiet "$apksigner" sign --ks "$ks" --ks-pass "pass:$ks_pass" --key-pass "pass:$ks_pass" \
    --ks-key-alias "$ks_alias" --out "$tmp/signed.apk" "$tmp/aligned.apk"
  mv "$tmp/signed.apk" "$apk"
}

echo "Building $APP_NAME $VERSION for Android${ABIS:+ ($ABIS)}"
nsh_package android "$PACKAGE" ${ABIS:+--abi "$ABIS"}
APK="$(find "$PACKAGE" -name '*.apk' -type f | head -n 1)"
[[ -n "$APK" ]] || die "nsh made no APK in $PACKAGE (log: $LOG)"
embed_tsnet_so_in_apk "$APK"

if [[ "$APK_MODE" == true ]]; then
  if [[ -n "$APK_OUT" ]]; then
    mkdir -p "$(dirname "$APK_OUT")"
    cp "$APK" "$APK_OUT"
    APK="$APK_OUT"
  fi
  echo "APK: $APK"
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
