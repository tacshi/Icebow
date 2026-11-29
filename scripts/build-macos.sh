#!/usr/bin/env bash
# Builds Tern for this Mac, with a Mac's icon (src/app_icon/ink.png, on Apple's grid like the
# Dock's other icons: nsh.json's is square, for a phone's system to round).
#
#   scripts/build-macos.sh debug     build/Tern-<arch>-debug.app, to run on this Mac
#   scripts/build-macos.sh release   build/Tern-<version>-macos-<arch>.dmg, signed and notarized
#
# Both are the same program, which `nsh package` always builds optimized; they differ in how
# they are signed and handed over. Each carries its host, ternd, beside its own program: the app
# starts it from there whenever it finds none. A debug app that is running is closed before it
# is replaced, and so is a host that runs from it.
#
# Signing: TERN_MAC_SIGN_IDENTITY, else DEVELOPER_ID_APPLICATION, names a "Developer ID
# Application: …" identity, or "-" for ad hoc. Unset, a debug build takes the keychain's
# Developer ID identity if it holds just one, and is signed ad hoc otherwise; a release build
# is signed ad hoc and will not pass Gatekeeper on other Macs. Notarizing uses the notarytool
# keychain profile TERN_NOTARY_PROFILE (default "Tern").
set -euo pipefail
source "$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)/common.sh"

MODE="${1:-}"
if [[ "$MODE" == -h || "$MODE" == --help ]]; then sed -n '2,15p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//'; exit 0; fi
[[ "$MODE" == debug || "$MODE" == release ]] || die "usage: scripts/build-macos.sh debug|release (see --help)"
[[ "$(uname -s)" == Darwin ]] || die "a Mac build runs on a Mac."
ARCH="$(uname -m)"
NOTARY="${TERN_NOTARY_PROFILE:-Tern}"
start_log "macos-$MODE"

sign_identity() {
  local chosen="${TERN_MAC_SIGN_IDENTITY:-${DEVELOPER_ID_APPLICATION:-}}" found
  if [[ -n "$chosen" || "$MODE" == release ]]; then
    echo "${chosen:--}"
    return
  fi
  found="$(security find-identity -v -p codesigning 2>/dev/null |
    sed -n 's/^[^"]*"\(Developer ID Application:[^"]*\)".*/\1/p')"
  if [[ -n "$found" && "$(wc -l <<<"$found" | tr -d ' ')" == 1 ]]; then echo "$found"; else echo -; fi
}

# The processes running the program at `$1`, matched by its whole path.
pids_of() {
  ps -axww -o pid= -o command= | awk -v program="$1" '{
    pid = $1; $1 = ""; sub(/^ +/, "")
    if ($0 == program || index($0, program " ") == 1) print pid
  }'
}

IDENTITY="$(sign_identity)"
if [[ "$MODE" == release && "$IDENTITY" != - ]]; then
  xcrun notarytool history --keychain-profile "$NOTARY" >/dev/null 2>&1 ||
    die "no working notarytool keychain profile named '$NOTARY'. Make one with
'xcrun notarytool store-credentials $NOTARY ...', or name another in TERN_NOTARY_PROFILE."
fi

echo "Building $APP_NAME $VERSION for macOS ($ARCH, $MODE)"
PACKAGE="$OUT/nsh/macos"
nsh_package macos "$PACKAGE" --icon "$ROOT/src/app_icon/ink.png"
APP="$PACKAGE/$APP_NAME.app"
[[ -d "$APP" ]] || die "nsh package made no $APP"
echo "Building its host, ternd"
quiet cargo build --release -p ternd --manifest-path "$ROOT/Cargo.toml"
HOST="$APP/Contents/MacOS/ternd"
cp "$ROOT/target/release/ternd" "$HOST"

if [[ "$IDENTITY" == - ]]; then
  echo "Signing ad hoc: the app will not pass Gatekeeper on other Macs." >&2
else
  echo "Signing as: $IDENTITY"
fi
SIGNING=(--force --sign "$IDENTITY")
[[ "$IDENTITY" == - ]] || SIGNING+=(--options runtime)
[[ "$IDENTITY" == - || "$MODE" == debug ]] || SIGNING+=(--timestamp)
# The host may send Apple events, so that what an agent runs to control another app is asked
# about rather than refused, and says why, in its own Info.plist and in the app's, which macOS
# may read for a program in the app's folder (packaging/macos).
HOST_INFO="$ROOT/packaging/macos/host-Info.plist"
quiet plutil -replace NSAppleEventsUsageDescription -string   "$(plutil -extract NSAppleEventsUsageDescription raw -o - "$HOST_INFO")" "$APP/Contents/Info.plist"
# What the app carries is signed before the app, whose signature covers it.
quiet codesign "${SIGNING[@]}" --identifier "$APP_ID.host"   --entitlements "$ROOT/packaging/macos/host.entitlements" "$HOST"
quiet codesign "${SIGNING[@]}" "$APP"
quiet codesign --verify --deep --strict "$APP"

if [[ "$MODE" == debug ]]; then
  DEBUG_APP="$OUT/$APP_NAME-$ARCH-debug.app"
  RUNNING="$(pids_of "$DEBUG_APP/Contents/MacOS/$APP_NAME")"
  if [[ -n "$RUNNING" ]]; then
    echo "Closing the debug app that is running"
    kill -TERM $RUNNING 2>/dev/null || true
    for _ in {1..50}; do
      [[ -n "$(pids_of "$DEBUG_APP/Contents/MacOS/$APP_NAME")" ]] || break
      sleep 0.1
    done
    RUNNING="$(pids_of "$DEBUG_APP/Contents/MacOS/$APP_NAME")"
    [[ -z "$RUNNING" ]] || kill -KILL $RUNNING 2>/dev/null || true
  fi
  # Asked to stop, the host ends well, and launchd leaves it stopped: the new app starts the
  # new one.
  HOSTS="$(pids_of "$DEBUG_APP/Contents/MacOS/ternd")"
  if [[ -n "$HOSTS" ]]; then
    echo "Stopping the host that runs from the debug app"
    kill -TERM $HOSTS 2>/dev/null || true
    for _ in {1..50}; do
      [[ -n "$(pids_of "$DEBUG_APP/Contents/MacOS/ternd")" ]] || break
      sleep 0.1
    done
  fi
  rm -rf "$DEBUG_APP"
  ditto "$APP" "$DEBUG_APP"
  echo "Built $DEBUG_APP"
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
  NOTARIZED="$(xcrun notarytool submit "$DMG" --keychain-profile "$NOTARY" --wait --output-format json 2>>"$LOG")"
  echo "$NOTARIZED" >>"$LOG"
  if ! grep -q '"status"[[:space:]]*:[[:space:]]*"Accepted"' <<<"$NOTARIZED"; then
    SUBMISSION="$(sed -n 's/.*"id"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' <<<"$NOTARIZED" | head -n 1)"
    [[ -z "$SUBMISSION" ]] || xcrun notarytool log "$SUBMISSION" --keychain-profile "$NOTARY" >&2 || true
    die "Apple did not accept $(basename "$DMG") for notarization."
  fi
  quiet xcrun stapler staple "$DMG"
  quiet spctl --assess --type open --context context:primary-signature --verbose=4 "$DMG"
fi
echo "Built $DMG"
