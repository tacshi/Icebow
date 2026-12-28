#!/usr/bin/env bash
set -euo pipefail
source "$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)/common.sh"

show_help() {
  cat <<'HELP'
Builds Icebow for this Mac, with a Mac's icon (src/presence/app_icon/glacier.png, on Apple's grid like the
Dock's other icons: nsh.json's is square, for a phone's system to round).

  scripts/build-macos.sh debug     build/Icebow-<arch>-debug.app, fast unoptimized dev build
  scripts/build-macos.sh release   build/Icebow-<version>-macos-<arch>.dmg, signed and notarized, and
                                   the same app as a .tar.gz, for nsh's updater

debug builds unoptimized Icebow and icebowd with Cargo (fast incremental dev rebuilds, assembling
the .app bundle with fonts and icon without running `nsh package`). release builds optimized
programs with `nsh package` and `cargo build --release`, then packages, signs and notarizes the
.dmg. Each carries its host, icebowd, beside its own program: the app
starts it from there whenever it finds none. A debug app that is running is closed while it is
replaced, and so is a host that runs from it; each starts again from the new build. A terminal
or session of that host ends with it, so a build run there (from a phone, say) hands this last
step to `scripts/build-macos.sh replace`, started in a session of its own, and Icebow comes back
a few seconds later. What that step did is kept in build/logs/macos-replace.log.

Signing: ICEBOW_MAC_SIGN_IDENTITY, else DEVELOPER_ID_APPLICATION, names a "Developer ID
Application: …" identity, or "-" for ad hoc. Unset, a debug build takes the keychain's
Developer ID identity if it holds just one, and is signed ad hoc otherwise; a release build
is signed ad hoc and will not pass Gatekeeper on other Macs. Notarizing uses the notarytool
keychain profile ICEBOW_NOTARY_PROFILE (default "Icebow").
HELP
}

MODE="${1:-}"
if [[ "$MODE" == -h || "$MODE" == --help ]]; then show_help; exit 0; fi
[[ "$MODE" == debug || "$MODE" == release || "$MODE" == replace ]] ||
  die "usage: scripts/build-macos.sh debug|release (see --help)"
[[ "$(uname -s)" == Darwin ]] || die "a Mac build runs on a Mac."
ARCH="$(uname -m)"
NOTARY="${ICEBOW_NOTARY_PROFILE:-Icebow}"
PACKAGE="$OUT/nsh/macos"
APP="$PACKAGE/$APP_NAME.app"
DEBUG_APP="$OUT/$APP_NAME-$ARCH-debug.app"
REPLACE_LOG="$OUT/logs/macos-replace.log"

pids_of() {
  ps -axww -o pid= -o command= | awk -v program="$1" '{
    pid = $1; $1 = ""; sub(/^ +/, "")
    if ($0 == program || index($0, program " ") == 1) print pid
  }'
}

stop_running() {
  local pids
  pids="$(pids_of "$1")"
  [[ -n "$pids" ]] || return 1
  echo "$2"
  kill -TERM $pids 2>/dev/null || true
  for _ in {1..50}; do
    [[ -n "$(pids_of "$1")" ]] || return 0
    sleep 0.1
  done
  pids="$(pids_of "$1")"
  if [[ -n "$pids" ]]; then
    kill -KILL $pids 2>/dev/null || true
    for _ in {1..20}; do
      [[ -n "$(pids_of "$1")" ]] || break
      sleep 0.1
    done
  fi
}

runs_under() {
  local pid=$$ parent
  while ((pid > 1)); do
    grep -qx "$pid" <<<"$1" && return 0
    parent="$(ps -o ppid= -p "$pid" | tr -d ' ')" || return 1
    [[ -n "$parent" && "$parent" != "$pid" ]] || return 1
    pid="$parent"
  done
  return 1
}

fast_copy() {
  cp -c "$1" "$2" 2>/dev/null || cp "$1" "$2"
}

replace_debug_app() {
  [[ -d "$APP" ]] || die "there is no build in $APP to put in place"
  local daemon="$DEBUG_APP/Contents/MacOS/icebowd" tsnet="$DEBUG_APP/Contents/MacOS/icebow-tsnet" was_open="" host_ran="" failed=""
  if stop_running "$DEBUG_APP/Contents/MacOS/$APP_NAME" "Closing the debug app that is running"; then was_open=1; fi
  if stop_running "$daemon" "Stopping the host that runs from the debug app"; then host_ran=1; fi
  stop_running "$tsnet" "Stopping built-in Tailscale helper" || true
  if rm -rf "$DEBUG_APP" && { mv "$APP" "$DEBUG_APP" 2>/dev/null || ditto "$APP" "$DEBUG_APP"; }; then
    echo "Built $DEBUG_APP"
  else
    failed="the new build could not be put in place"
  fi
  if [[ -z "$failed" && -n "$host_ran" && -x "$daemon" ]] && ! "$daemon" start; then
    failed="its host did not start again"
  fi
  if [[ -z "$failed" && -n "$was_open" && -d "$DEBUG_APP" ]]; then
    echo "Opening the debug app again"
    open "$DEBUG_APP" || failed="the debug app did not open again"
  fi
  [[ -z "$failed" ]] || die "$failed"
}

# A host's terminals and sessions end with it, so the step that stops it runs in a session of its own.
start_replace() {
  python3 -c 'import os, sys; os.fork() and os._exit(0); os.setsid(); os.execvp(sys.argv[1], sys.argv[1:])' \
    bash "$ROOT/scripts/build-macos.sh" replace </dev/null >"$REPLACE_LOG" 2>&1
  echo "Next the old host is stopped, and this terminal or session with it: a process of its own puts the new build"
  echo "in place and starts Icebow again, in a few seconds. Its log: $REPLACE_LOG"
}

if [[ "$MODE" == replace ]]; then
  echo "Putting the new build in place"
  sleep 2 # so what the build said last reaches the device showing its terminal, before that ends
  replace_debug_app
  exit 0
fi
start_log "macos-$MODE"

sign_identity() {
  local chosen="${ICEBOW_MAC_SIGN_IDENTITY:-${DEVELOPER_ID_APPLICATION:-}}" found
  if [[ -n "$chosen" || "$MODE" == release ]]; then
    echo "${chosen:--}"
    return
  fi
  found="$(security find-identity -v -p codesigning 2>/dev/null |
    sed -n 's/^[^"]*"\(Developer ID Application:[^"]*\)".*/\1/p')"
  if [[ -n "$found" && "$(wc -l <<<"$found" | tr -d ' ')" == 1 ]]; then echo "$found"; else echo -; fi
}

IDENTITY="$(sign_identity)"
if [[ "$MODE" == release && "$IDENTITY" != - ]]; then
  xcrun notarytool history --keychain-profile "$NOTARY" >/dev/null 2>&1 ||
    die "no working notarytool keychain profile named '$NOTARY'. Make one with
'xcrun notarytool store-credentials $NOTARY ...', or name another in ICEBOW_NOTARY_PROFILE."
fi

write_macos_info_plist() {
  python3 - "$ROOT/nsh.json" "$1" <<'PY'
import json, plistlib, sys

with open(sys.argv[1], "r", encoding="utf-8") as fh:
    nsh = json.load(fh)

name = nsh["name"]
app_id = nsh["id"]
version = str(nsh["version"])
build = str(nsh.get("build", version))
schemes = [str(s) for s in nsh.get("schemes", []) if s]
locales = [str(l) for l in nsh.get("locales", []) if l]

plist = {
    "CFBundleDevelopmentRegion": "en",
    "CFBundleDisplayName": name,
    "CFBundleExecutable": name,
    "CFBundleIconFile": "AppIcon",
    "CFBundleIdentifier": app_id,
    "CFBundleInfoDictionaryVersion": "6.0",
    "CFBundleName": name,
    "CFBundlePackageType": "APPL",
    "CFBundleShortVersionString": version,
    "CFBundleVersion": build,
    "LSMinimumSystemVersion": "14.0",
    "NSHighResolutionCapable": True,
    "NSSupportsAutomaticGraphicsSwitching": True,
}
if locales:
    plist["CFBundleLocalizations"] = locales
if schemes:
    plist["CFBundleURLTypes"] = [{
        "CFBundleTypeRole": "Editor",
        "CFBundleURLName": app_id,
        "CFBundleURLSchemes": schemes,
    }]

with open(sys.argv[2], "wb") as fh:
    plistlib.dump(plist, fh, sort_keys=True)
PY
}

write_macos_icon() {
  local png="$1" icns="$2"
  local hash=""
  if command -v shasum >/dev/null 2>&1; then
    hash="$(shasum -a 256 "$png" | awk '{print $1}')"
  fi
  if [[ -n "$hash" && -f "$icns" && -f "$icns.sha256" && "$(cat "$icns.sha256")" == "$hash" ]]; then
    return 0
  fi
  local tmp iconset rc=0
  tmp="$(mktemp -d)"
  iconset="$tmp/AppIcon.iconset"
  mkdir -p "$iconset" "$(dirname "$icns")"
  local pairs=(
    "16 icon_16x16.png"
    "32 icon_16x16@2x.png"
    "32 icon_32x32.png"
    "64 icon_32x32@2x.png"
    "128 icon_128x128.png"
    "256 icon_128x128@2x.png"
    "256 icon_256x256.png"
    "512 icon_256x256@2x.png"
    "512 icon_512x512.png"
    "1024 icon_512x512@2x.png"
  )
  local pair size name
  for pair in "${pairs[@]}"; do
    size="${pair%% *}"
    name="${pair#* }"
    quiet sips -z "$size" "$size" "$png" --out "$iconset/$name" || { rc=$?; break; }
  done
  if ((rc == 0)); then
    quiet iconutil -c icns "$iconset" -o "$icns" || rc=$?
  fi
  if ((rc == 0)) && [[ -n "$hash" ]]; then
    printf '%s\n' "$hash" >"$icns.sha256"
  fi
  rm -rf "$tmp"
  return "$rc"
}

echo "Building $APP_NAME $VERSION for macOS ($ARCH, $MODE)"
TARGET_DIR="${CARGO_TARGET_DIR:-$ROOT/target}"
HOST="$APP/Contents/MacOS/icebowd"
TSNET="$APP/Contents/MacOS/icebow-tsnet"
if [[ "$MODE" == debug ]]; then
  command -v cargo >/dev/null 2>&1 || die "the cargo command is needed: https://rustup.rs"
  rm -rf "$PACKAGE"
  quiet cargo build -p icebow -p icebowd --bin "$APP_NAME" --bin icebowd --manifest-path "$ROOT/Cargo.toml"
  mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
  fast_copy "$TARGET_DIR/debug/$APP_NAME" "$APP/Contents/MacOS/$APP_NAME"
  fast_copy "$TARGET_DIR/debug/icebowd" "$HOST"
  printf 'APPL????' >"$APP/Contents/PkgInfo"
  write_macos_info_plist "$APP/Contents/Info.plist"
  if [[ -d "$ROOT/assets" ]]; then
    mkdir -p "$APP/Contents/Resources/nsh/assets/@icebow"
    cp -cR "$ROOT/assets/." "$APP/Contents/Resources/nsh/assets/@icebow/" 2>/dev/null ||
      cp -R "$ROOT/assets/." "$APP/Contents/Resources/nsh/assets/@icebow/"
  fi
  ICON_PNG="$ROOT/src/presence/app_icon/glacier.png"
  if [[ -f "$ICON_PNG" ]]; then
    ICON_CACHE="$OUT/macos-icon.icns"
    write_macos_icon "$ICON_PNG" "$ICON_CACHE"
    fast_copy "$ICON_CACHE" "$APP/Contents/Resources/AppIcon.icns"
  fi
else
  keep_symbols
  nsh_package macos "$PACKAGE" --icon "$ROOT/src/presence/app_icon/glacier.png"
  [[ -d "$APP" ]] || die "nsh package made no $APP"
  echo "Building its host, icebowd"
  quiet cargo build --release -p icebowd --manifest-path "$ROOT/Cargo.toml"
  cp "$TARGET_DIR/release/icebowd" "$HOST"
  cp "$ROOT/LICENSE" "$ROOT/THIRD-PARTY-NOTICES.txt" "$APP/Contents/Resources/"
  SYMBOLS="$OUT/symbols"
  rm -rf "$SYMBOLS"
  mkdir -p "$SYMBOLS"
  for program in "$APP/Contents/MacOS/$APP_NAME" "$HOST"; do
    quiet dsymutil "$program" -o "$SYMBOLS/$(basename "$program").dSYM"
    quiet strip -S "$program"
  done
  SYMBOLS_ARCHIVE="$OUT/$APP_NAME-$VERSION-macos-$ARCH-symbols.tar.gz"
  quiet tar -czf "$SYMBOLS_ARCHIVE" -C "$SYMBOLS" .
fi
[[ -x "$APP/Contents/MacOS/$APP_NAME" ]] || die "build made no $APP/Contents/MacOS/$APP_NAME"

if [[ -d "$ROOT/tailscale-bridge" ]]; then
  TSNET_GOARCH="amd64"
  [[ "$ARCH" == arm64 ]] && TSNET_GOARCH="arm64"
  TSNET_CACHE="$OUT/tsnet/darwin-$TSNET_GOARCH-$MODE/icebow-tsnet"
  if PATH="$TSNET_GO_PATH" command -v go >/dev/null 2>&1; then
    if [[ "$MODE" == debug ]]; then
      quiet env GOOS=darwin GOARCH="$TSNET_GOARCH" bash "$ROOT/scripts/build-tsnet.sh" --debug "$TSNET_CACHE"
    else
      echo "Building built-in Tailscale helper, icebow-tsnet ($TSNET_GOARCH)"
      quiet env GOOS=darwin GOARCH="$TSNET_GOARCH" bash "$ROOT/scripts/build-tsnet.sh" --force "$TSNET_CACHE"
    fi
    fast_copy "$TSNET_CACHE" "$TSNET"
  elif [[ "$MODE" == release ]]; then
    die "go is required for macOS release builds so built-in Tailscale (icebow-tsnet) is bundled"
  elif [[ -x "$TSNET_CACHE" ]]; then
    fast_copy "$TSNET_CACHE" "$TSNET"
  elif [[ -x "$OUT/tsnet/icebow-tsnet" ]] && grep -qw "$ARCH" <<<"$(lipo -archs "$OUT/tsnet/icebow-tsnet" 2>/dev/null)"; then
    fast_copy "$OUT/tsnet/icebow-tsnet" "$TSNET"
  else
    echo "Note: go not found; bundling debug build without built-in Tailscale helper (icebow-tsnet)." >&2
  fi
fi

# Icebow for a browser, which icebowd serves. A debug build takes it as it was built last.
if [[ "$MODE" == release ]]; then
  bash "$ROOT/scripts/build-web.sh"
fi
if [[ -f "$OUT/web/$APP_NAME/index.html" ]]; then
  cp -cR "$OUT/web/$APP_NAME" "$APP/Contents/Resources/icebow-web" 2>/dev/null ||
    cp -R "$OUT/web/$APP_NAME" "$APP/Contents/Resources/icebow-web"
else
  echo "Note: this debug build has no Icebow for browsers: scripts/build-web.sh makes it." >&2
fi

if [[ "$IDENTITY" == - ]]; then
  echo "Signing ad hoc: the app will not pass Gatekeeper on other Macs." >&2
else
  echo "Signing as: $IDENTITY"
fi
SIGNING=(--force --sign "$IDENTITY")
[[ "$IDENTITY" == - ]] || SIGNING+=(--options runtime)
[[ "$IDENTITY" == - || "$MODE" == debug ]] || SIGNING+=(--timestamp)
HOST_INFO="$ROOT/packaging/macos/host-Info.plist"
quiet plutil -replace NSAppleEventsUsageDescription -string   "$(plutil -extract NSAppleEventsUsageDescription raw -o - "$HOST_INFO")" "$APP/Contents/Info.plist"
quiet plutil -replace NSLocalNetworkUsageDescription -string  "$(plutil -extract NSLocalNetworkUsageDescription raw -o - "$HOST_INFO")" "$APP/Contents/Info.plist"
quiet plutil -replace NSBonjourServices -json                 "$(plutil -extract NSBonjourServices json -o - "$HOST_INFO")" "$APP/Contents/Info.plist"
quiet plutil -replace NSBluetoothAlwaysUsageDescription -string   "$(plutil -extract NSBluetoothAlwaysUsageDescription raw -o - "$HOST_INFO")" "$APP/Contents/Info.plist"
quiet plutil -replace NSMicrophoneUsageDescription -string        "$(plutil -extract NSMicrophoneUsageDescription raw -o - "$HOST_INFO")" "$APP/Contents/Info.plist"
quiet plutil -replace NSSpeechRecognitionUsageDescription -string "$(plutil -extract NSSpeechRecognitionUsageDescription raw -o - "$HOST_INFO")" "$APP/Contents/Info.plist"
if [[ -x "$TSNET" ]]; then
  quiet codesign "${SIGNING[@]}" --identifier "$APP_ID.tsnet" "$TSNET"
fi
quiet codesign "${SIGNING[@]}" --identifier "$APP_ID.host"   --entitlements "$ROOT/packaging/macos/host.entitlements" "$HOST"
quiet codesign "${SIGNING[@]}" --entitlements "$ROOT/packaging/macos/app.entitlements" "$APP"
if [[ "$MODE" == release ]]; then
  quiet codesign --verify --deep --strict "$APP"
fi

if [[ "$MODE" == debug ]]; then
  if runs_under "$(pids_of "$DEBUG_APP/Contents/MacOS/icebowd")"; then start_replace; else replace_debug_app; fi
  exit 0
fi

STAGE="$(mktemp -d)"
trap 'rm -rf "$STAGE"' EXIT
ditto "$APP" "$STAGE/$APP_NAME.app"
ln -s /Applications "$STAGE/Applications"
DMG="$OUT/$APP_NAME-$VERSION-macos-$ARCH.dmg"
rm -f "$DMG"
quiet diskutil image create from --volumeName "$APP_NAME" --format UDZO "$STAGE" "$DMG"

if [[ "$IDENTITY" != - ]]; then
  quiet codesign --force --sign "$IDENTITY" --timestamp "$DMG"
  echo "Notarizing $(basename "$DMG")"
  NOTARIZED="$(xcrun notarytool submit "$DMG" --keychain-profile "$NOTARY" --wait --output-format json 2>>"$LOG" || true)"
  echo "$NOTARIZED" >>"$LOG"
  if ! grep -q '"status"[[:space:]]*:[[:space:]]*"Accepted"' <<<"$NOTARIZED"; then
    SUBMISSION="$(sed -n 's/.*"id"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' <<<"$NOTARIZED" | head -n 1)"
    [[ -z "$SUBMISSION" ]] || xcrun notarytool log "$SUBMISSION" --keychain-profile "$NOTARY" >&2 || true
    die "Apple did not accept $(basename "$DMG") for notarization."
  fi
  quiet xcrun stapler staple "$DMG"
  quiet spctl --assess --type open --context context:primary-signature --verbose=4 "$DMG"
  # Apple's answer for the disk image covers the app in it: stapled to the app too, an update opens
  # with no network.
  quiet xcrun stapler staple "$APP"
fi

# The updater finds its archive by Rust's name of the processor (nsh's `platform()`).
UPDATE="$OUT/$APP_NAME-$VERSION-macos-${ARCH/arm64/aarch64}.tar.gz"
rm -f "$UPDATE"
COPYFILE_DISABLE=1 quiet tar -czf "$UPDATE" -C "$PACKAGE" "$APP_NAME.app"
echo "Built $UPDATE"
echo "Built $DMG"
