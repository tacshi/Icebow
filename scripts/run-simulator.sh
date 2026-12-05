#!/usr/bin/env bash
set -euo pipefail
source "$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)/common.sh"

show_help() {
  cat <<'HELP'
Builds Alton for the iOS simulator, with its alternate icons (scripts/ios-icons.sh), its notice
extension (scripts/ios-notices.sh) and its quota widgets (scripts/ios-widgets.sh), installs it
there and opens it.

  scripts/run-simulator.sh [<simulator>]    by name or UDID; the booted one if none is named
HELP
}

if [[ "${1:-}" == -h || "${1:-}" == --help ]]; then show_help; exit 0; fi
SIMULATOR="${1:-booted}"
start_log ios-simulator
PACKAGE="$OUT/nsh/ios-simulator"
echo "Building $APP_NAME $VERSION for the iOS simulator"
nsh_package ios-simulator "$PACKAGE"
quiet bash "$ROOT/scripts/ios-notices.sh" "$PACKAGE/$APP_NAME.app" -
quiet bash "$ROOT/scripts/ios-widgets.sh" "$PACKAGE/$APP_NAME.app" -
quiet bash "$ROOT/scripts/ios-icons.sh" "$PACKAGE/$APP_NAME.app" -
echo "Installing on $SIMULATOR"
quiet xcrun simctl install "$SIMULATOR" "$PACKAGE/$APP_NAME.app"
quiet xcrun simctl launch --terminate-running-process "$SIMULATOR" "$APP_ID"
echo "Done."
