#!/usr/bin/env bash
# Builds Tern for the iOS simulator, with its alternate icons (scripts/ios-icons.sh), installs
# it there and opens it.
#
#   scripts/run-simulator.sh [<simulator>]    by name or UDID; the booted one if none is named
set -euo pipefail
source "$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)/common.sh"

if [[ "${1:-}" == -h || "${1:-}" == --help ]]; then sed -n '2,5p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//'; exit 0; fi
SIMULATOR="${1:-booted}"
start_log ios-simulator
PACKAGE="$OUT/nsh/ios-simulator"
echo "Building $APP_NAME $VERSION for the iOS simulator"
nsh_package ios-simulator "$PACKAGE"
quiet bash "$ROOT/scripts/ios-icons.sh" "$PACKAGE/$APP_NAME.app" -
echo "Installing on $SIMULATOR"
quiet xcrun simctl install "$SIMULATOR" "$PACKAGE/$APP_NAME.app"
quiet xcrun simctl launch --terminate-running-process "$SIMULATOR" "$APP_ID"
echo "Done."
