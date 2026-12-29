#!/usr/bin/env bash
set -euo pipefail
source "$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)/common.sh"

show_help() {
  cat <<'HELP'
Builds Icebow for the iOS simulator, with its alternate icons (scripts/ios-icons.sh), its notice
extension (scripts/ios-notices.sh) and its quota widgets (scripts/ios-widgets.sh), installs it
there and opens it.

  scripts/run-simulator.sh [<simulator>]    by name or UDID; the booted one if none is named
  scripts/run-simulator.sh --duo            select or create an iPhone Duo and boot it
HELP
}

duo_simulator() {
  python3 - <<'PY'
import json, subprocess

def simctl(*args):
    return subprocess.check_output(["xcrun", "simctl", *args], text=True).strip()

inventory = json.loads(simctl("list", "-j"))
duo = "com.apple.CoreSimulator.SimDeviceType.iPhone-Duo"
runtimes_by_id = {
    r["identifier"]: tuple(map(int, r["version"].split(".")))
    for r in inventory["runtimes"]
}
devices = [
    (runtimes_by_id.get(runtime_id, (0,)), d)
    for runtime_id, group in inventory["devices"].items()
    for d in group
    if d["isAvailable"] and d.get("deviceTypeIdentifier") == duo
]
if devices:
    print(max(devices, key=lambda item: (item[1]["state"] == "Booted", item[1]["name"] == "iPhone Duo", item[0]))[1]["udid"])
else:
    runtimes = [
        r for r in inventory["runtimes"] if r["isAvailable"]
        and any(t["identifier"] == duo for t in r.get("supportedDeviceTypes", []))
    ]
    if not runtimes:
        raise SystemExit("Install an iPhone Duo simulator runtime in Xcode Settings > Components.")
    latest = max(runtimes, key=lambda r: tuple(map(int, r["version"].split("."))))
    print(simctl("create", "iPhone Duo", duo, latest["identifier"]))
PY
}

if [[ "${1:-}" == -h || "${1:-}" == --help ]]; then show_help; exit 0; fi
SIMULATOR="${1:-booted}"
start_log ios-simulator
DUO=false
if [[ "$SIMULATOR" == --duo || "$SIMULATOR" == "iPhone Duo" ]]; then
  DUO=true
  SIMULATOR="$(duo_simulator)"
fi
SIM_TARGET="aarch64-apple-ios-sim"
[[ "$(uname -m)" == arm64 ]] || SIM_TARGET="x86_64-apple-ios"
build_tsnet_mobile "$SIM_TARGET"
PACKAGE="$OUT/nsh/ios-simulator"
echo "Building $APP_NAME $VERSION for the iOS simulator"
nsh_package ios-simulator "$PACKAGE"
ios_scene_manifest "$PACKAGE/$APP_NAME.app"
quiet bash "$ROOT/scripts/ios-notices.sh" "$PACKAGE/$APP_NAME.app" -
quiet bash "$ROOT/scripts/ios-widgets.sh" "$PACKAGE/$APP_NAME.app" -
quiet bash "$ROOT/scripts/ios-icons.sh" "$PACKAGE/$APP_NAME.app" -
if [[ "$DUO" == true ]]; then
  echo "Starting iPhone Duo ($SIMULATOR)"
  quiet xcrun simctl bootstatus "$SIMULATOR" -b
fi
echo "Installing on $SIMULATOR"
quiet xcrun simctl install "$SIMULATOR" "$PACKAGE/$APP_NAME.app"
quiet xcrun simctl launch --terminate-running-process "$SIMULATOR" "$APP_ID"
echo "Done."
