#!/usr/bin/env bash
set -euo pipefail
source "$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)/common.sh"

show_help() {
  cat <<'HELP'
Builds Alton signed for development, with its alternate icons (scripts/ios-icons.sh), its notice
extension (scripts/ios-notices.sh) and its quota widgets (scripts/ios-widgets.sh), installs it on
iPhones and iPads and opens it.

  scripts/run-ios.sh                    lists the paired devices and asks which
  scripts/run-ios.sh --device <device>  a device by name or UDID (repeat for several)
  scripts/run-ios.sh --all              every device that can be reached now
  scripts/run-ios.sh --no-launch        install without opening
  scripts/run-ios.sh --list             only list the devices, and the signing it would use

Asked which devices, answer with numbers ("1", "1,3", "1 3"), "a" for all, or Enter for
those connected. Devices that cannot be reached now are listed too, marked [not reachable]:
they can still be picked.

Signing: ALTON_IOS_SIGN_IDENTITY (an "Apple Development: …" identity), ALTON_IOS_PROFILE (a
development .mobileprovision), ALTON_IOS_NOTICES_PROFILE (the notice extension's) and
ALTON_IOS_WIDGETS_PROFILE (the quota widgets extension's). Without them, the newest development
profiles on this Mac that cover the app and each extension (with group.app.capyvibe.alton), and
the identity of the app's team, are used. Missing extension profiles leave those extensions out.
HELP
}

REQUESTED=()
ALL=false
LAUNCH=true
LIST=false
while [[ $# -gt 0 ]]; do
  case "$1" in
    --device) REQUESTED+=("${2:?--device needs a name or UDID}"); shift 2 ;;
    --all) ALL=true; shift ;;
    --no-launch) LAUNCH=false; shift ;;
    --list) LIST=true; shift ;;
    -h|--help) show_help; exit 0 ;;
    *) die "unknown option: $1 (see --help)" ;;
  esac
done

NAMES=()
UDIDS=()
REACHABLE=()
discover() {
  local json reachable udid name
  json="$(mktemp)"
  echo "Looking for devices…"
  xcrun devicectl list devices --timeout 20 --json-output "$json" >/dev/null 2>&1 ||
    { rm -f "$json"; die "could not list the devices paired with this Mac."; }
  while IFS=$'\t' read -r reachable udid name; do
    [[ -n "$udid" ]] || continue
    REACHABLE+=("$reachable"); UDIDS+=("$udid"); NAMES+=("$name")
  done < <(python3 - "$json" <<'PY'
import json, sys

rows = []
for device in json.load(open(sys.argv[1]))["result"]["devices"]:
    hardware = device.get("hardwareProperties", {})
    properties = device.get("deviceProperties", {})
    connection = device.get("connectionProperties", {})
    if hardware.get("reality") == "simulated" or hardware.get("platform") != "iOS":
        continue
    udid = hardware.get("udid") or device.get("identifier")
    name = properties.get("name")
    if not udid or not name:
        continue
    reachable = properties.get("bootState") == "booted" or connection.get("transportType") is not None
    kind = hardware.get("deviceType") or "iOS"
    version = properties.get("osVersionNumber")
    label = f"{name} ({kind}{', iOS ' + version if version else ''})"
    rows.append((not reachable, name.lower(), "1" if reachable else "0", udid, label))
for _, _, reachable, udid, label in sorted(rows):
    print(f"{reachable}\t{udid}\t{label}")
PY
  )
  rm -f "$json"
  ((${#UDIDS[@]} > 0)) || die "no iPhone or iPad is paired with this Mac."
}

listed() {
  local i suffix
  for i in "${!UDIDS[@]}"; do
    suffix=""
    [[ "${REACHABLE[$i]}" == 1 ]] || suffix="   [not reachable]"
    printf '  %d) %s — %s%s\n' "$((i + 1))" "${NAMES[$i]}" "${UDIDS[$i]}" "$suffix"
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
choose_reachable() {
  local i
  for i in "${!UDIDS[@]}"; do
    if [[ "${REACHABLE[$i]}" == 1 ]]; then choose "$i"; fi
  done
  ((${#CHOSEN[@]} > 0))
}
find_device() {
  local i
  for i in "${!UDIDS[@]}"; do
    if [[ "${UDIDS[$i]}" == "$1" || "${NAMES[$i]%% (*}" == "$1" ]]; then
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
    choose_reachable && return 0
    echo "No device can be reached now: pick one by number to try it anyway."
    return 1
  fi
  if [[ "$answer" == a || "$answer" == all ]]; then
    for token in "${!UDIDS[@]}"; do choose "$token"; done
    return 0
  fi
  for token in ${answer//,/ }; do
    [[ "$token" =~ ^[0-9]+$ ]] && ((token >= 1 && token <= ${#UDIDS[@]})) || return 1
    picked+=("$((token - 1))")
  done
  ((${#picked[@]} > 0)) || return 1
  for token in "${picked[@]}"; do choose "$token"; done
}
select_devices() {
  local i requested answer
  if ((${#REQUESTED[@]} > 0)); then
    for requested in "${REQUESTED[@]}"; do
      i="$(find_device "$requested")" || die "'$requested' is not a device paired with this Mac."
      choose "$i"
    done
  elif [[ "$ALL" == true ]]; then
    choose_reachable || die "no device can be reached now. Name one with --device to try it anyway."
  elif [[ ! -t 0 ]]; then
    choose_reachable || die "no device can be reached now. Name one with --device (repeatable), or --all."
  else
    echo "Devices:"
    listed
    while true; do
      printf 'Which [1-%d, comma separated, "a" for all, Enter for those connected]: ' "${#UDIDS[@]}"
      read -r answer
      parse_answer "$answer" && break
      [[ -z "${answer// /}" ]] || echo "Not a choice."
    done
  fi
  for i in "${CHOSEN[@]}"; do
    echo "On: ${NAMES[$i]} — ${UDIDS[$i]}"
  done
}

find_profile() {
  python3 - "$1" "${2:-}" <<'PY'
import datetime, glob, os, plistlib, subprocess, sys

app = sys.argv[1]
required_group = sys.argv[2]
found = []
folders = ["~/Library/Developer/Xcode/UserData/Provisioning Profiles", "~/Library/MobileDevice/Provisioning Profiles"]
for folder in folders:
    for path in glob.glob(os.path.join(os.path.expanduser(folder), "*.mobileprovision")):
        try:
            decoded = subprocess.run(["security", "cms", "-D", "-i", path], capture_output=True, check=True).stdout
            profile = plistlib.loads(decoded)
        except Exception:
            continue
        rights = profile.get("Entitlements", {})
        team, _, covered = rights.get("application-identifier", "").partition(".")
        fits = covered == app or covered == "*" or (covered.endswith("*") and app.startswith(covered[:-1]))
        if not fits or not rights.get("get-task-allow") or "ProvisionedDevices" not in profile:
            continue
        groups = rights.get("com.apple.security.application-groups") or []
        if required_group and required_group not in groups:
            continue
        if profile.get("ExpirationDate") and profile["ExpirationDate"] < datetime.datetime.now():
            continue
        has_group = f"group.{app}" in groups
        found.append((covered == app, has_group, profile.get("CreationDate"), path, team))
if found:
    _, _, _, path, team = max(found)
    print(f"{path}\t{team}")
PY
}

profile_missing_capabilities() {
  python3 - "$1" "$2" <<'PY'
import plistlib, subprocess, sys

path, group = sys.argv[1:3]
try:
    decoded = subprocess.run(["security", "cms", "-D", "-i", path], capture_output=True, check=True).stdout
    rights = plistlib.loads(decoded).get("Entitlements", {})
except Exception:
    sys.exit(0)
_, _, covered = rights.get("application-identifier", "").partition(".")
groups = rights.get("com.apple.security.application-groups") or []
missing = []
if group not in groups:
    missing.append(group)
if not rights.get("aps-environment"):
    missing.append("Push Notifications")
if missing:
    print(f"{covered}\t{', '.join(missing)}")
PY
}

development_identities() {
  security find-identity -v -p codesigning 2>/dev/null | sed -n 's/^[^"]*"\(Apple Development:[^"]*\)".*/\1/p'
}

resolve_signing() {
  PROFILE="${ALTON_IOS_PROFILE:-}"
  IDENTITY="${ALTON_IOS_SIGN_IDENTITY:-}"
  local team="" found
  if [[ -z "$PROFILE" ]]; then
    found="$(find_profile "$APP_ID")"
    [[ -n "$found" ]] || die "no development provisioning profile for $APP_ID is on this Mac.
Name one in ALTON_IOS_PROFILE, or let Xcode make one (open any project with this bundle id
and a device chosen)."
    PROFILE="${found%%$'\t'*}"
    team="${found##*$'\t'}"
  fi
  [[ -f "$PROFILE" ]] || die "no provisioning profile at $PROFILE"
  if [[ -z "$IDENTITY" ]]; then
    IDENTITY="$(development_identities | { if [[ -n "$team" ]]; then grep -F "($team)" || true; else cat; fi; } | head -n 1)"
    [[ -n "$IDENTITY" ]] || IDENTITY="$(development_identities | head -n 1)"
    [[ -n "$IDENTITY" ]] || die "no \"Apple Development\" signing identity is in the keychain.
Name one in ALTON_IOS_SIGN_IDENTITY."
  fi
  NOTICES_PROFILE="${ALTON_IOS_NOTICES_PROFILE:-}"
  if [[ -z "$NOTICES_PROFILE" ]]; then
    found="$(find_profile "$APP_ID.notices" "group.$APP_ID")"
    NOTICES_PROFILE="${found%%$'\t'*}"
  fi
  WIDGETS_PROFILE="${ALTON_IOS_WIDGETS_PROFILE:-}"
  if [[ -z "$WIDGETS_PROFILE" ]]; then
    found="$(find_profile "$APP_ID.widgets" "group.$APP_ID")"
    WIDGETS_PROFILE="${found%%$'\t'*}"
  fi
  echo "Signing as: $IDENTITY"
  echo "Profile: $(basename "$PROFILE")"
  local missing covered caps
  missing="$(profile_missing_capabilities "$PROFILE" "group.$APP_ID")"
  if [[ -n "$missing" ]]; then
    covered="${missing%%$'\t'*}"
    caps="${missing#*$'\t'}"
    echo "Warning: $(basename "$PROFILE") ($covered) does not grant $caps: quota widgets and sealed push notices need a profile for $APP_ID with those capabilities." >&2
  fi
  if [[ -n "$NOTICES_PROFILE" ]]; then
    echo "Notice extension's profile: $(basename "$NOTICES_PROFILE")"
  else
    echo "No profile for $APP_ID.notices: notices pushed to this build show only that a session has news."
  fi
  if [[ -n "$WIDGETS_PROFILE" ]]; then
    echo "Widgets extension's profile: $(basename "$WIDGETS_PROFILE")"
  else
    echo "No profile for $APP_ID.widgets: quota widgets are left out of this build."
  fi
}

discover
if [[ "$LIST" == true ]]; then
  echo "Devices:"
  listed
  resolve_signing
  exit 0
fi
select_devices
resolve_signing
start_log ios-run
PACKAGE="$OUT/nsh/ios"
echo "Building $APP_NAME $VERSION for iOS"
nsh_package ios "$PACKAGE" --sign "$IDENTITY" --profile "$PROFILE"
if [[ -n "$NOTICES_PROFILE" ]]; then
  quiet bash "$ROOT/scripts/ios-notices.sh" "$PACKAGE/$APP_NAME.app" "$IDENTITY" "$NOTICES_PROFILE"
fi
if [[ -n "$WIDGETS_PROFILE" ]]; then
  quiet bash "$ROOT/scripts/ios-widgets.sh" "$PACKAGE/$APP_NAME.app" "$IDENTITY" "$WIDGETS_PROFILE"
fi
quiet bash "$ROOT/scripts/ios-icons.sh" "$PACKAGE/$APP_NAME.app" "$IDENTITY"

FAILED=()
for i in "${CHOSEN[@]}"; do
  echo "Installing on ${NAMES[$i]}"
  if ! quiet xcrun devicectl device install app --device "${UDIDS[$i]}" "$PACKAGE/$APP_NAME.app"; then
    FAILED+=("${NAMES[$i]}")
    continue
  fi
  if [[ "$LAUNCH" == true ]]; then
    quiet xcrun devicectl device process launch --terminate-existing --device "${UDIDS[$i]}" "$APP_ID" ||
      FAILED+=("${NAMES[$i]} (opening it: is it unlocked?)")
  fi
done
if ((${#FAILED[@]} > 0)); then
  die "failed on ${#FAILED[@]} of ${#CHOSEN[@]} devices: $(printf '%s, ' "${FAILED[@]}" | sed 's/, $//')"
fi
echo "Done."
