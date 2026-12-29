#!/usr/bin/env bash
set -euo pipefail

if [[ "$(uname -s)" != "Darwin" ]]; then
  want_help=false
  for arg in "$@"; do
    if [[ "$arg" == "-h" || "$arg" == "--help" ]]; then
      want_help=true
      break
    fi
  done
  if [[ "$want_help" != true ]]; then
    echo "Error: iOS builds require macOS (Xcode and codesign are only available on macOS)." >&2
    exit 1
  fi
fi

source "$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)/common.sh"

show_help() {
  cat <<'HELP'
Builds Icebow signed for development, with its alternate icons (scripts/ios-icons.sh), its notice
extension (scripts/ios-notices.sh) and its quota widgets (scripts/ios-widgets.sh), installs it on
iPhones and iPads and opens it.

  scripts/run-ios.sh                    lists the paired devices and asks which (fast debug build)
  scripts/run-ios.sh --device <device>  a device by name or UDID (repeat for several)
  scripts/run-ios.sh --all              every device that can be reached now
  scripts/run-ios.sh --release          optimized build with `nsh package` instead of Cargo debug
  scripts/run-ios.sh --ipa [path]       package a signed .ipa for OTA install (skips device install unless --device/--all is given)
  scripts/run-ios.sh --app-store [path] an optimized .ipa signed for TestFlight and the App Store, which
                                        scripts/publish-testflight.sh uploads
  scripts/run-ios.sh --no-launch        install without opening
  scripts/run-ios.sh --list             only list the devices, and the signing it would use

By default this builds unoptimized Icebow with Cargo (fast incremental dev rebuilds, assembling
the .app bundle directly without running `nsh package`, caching icons and extensions). Pass
--release for an optimized build via `nsh package`.

Asked which devices, answer with numbers ("1", "1,3", "1 3"), "a" for all, or Enter for
those connected. Devices that cannot be reached now are listed too, marked [not reachable]:
they can still be picked.

Signing: ICEBOW_IOS_SIGN_IDENTITY (an "Apple Development: …" identity), ICEBOW_IOS_PROFILE (a
development .mobileprovision), ICEBOW_IOS_NOTICES_PROFILE (the notice extension's) and
ICEBOW_IOS_WIDGETS_PROFILE (the quota widgets extension's). Without them, the newest development
profiles on this Mac that cover the app and each extension (with group.dev.icebow.app), and
the identity of the app's team, are used. Missing extension profiles leave those extensions out.
--app-store looks for App Store profiles and an "Apple Distribution: …" identity instead, and needs
all three profiles.
HELP
}

REQUESTED=()
ALL=false
LAUNCH=true
LIST=false
RELEASE=false
IPA=false
IPA_OUT=""
SIGNED_FOR=development
while [[ $# -gt 0 ]]; do
  case "$1" in
    --device) REQUESTED+=("${2:?--device needs a name or UDID}"); shift 2 ;;
    --all) ALL=true; shift ;;
    --debug) RELEASE=false; shift ;;
    --release) RELEASE=true; shift ;;
    --ipa=*)
      IPA=true
      IPA_OUT="${1#--ipa=}"
      shift
      ;;
    --ipa)
      IPA=true
      if [[ $# -ge 2 && "$2" != -* ]]; then
        IPA_OUT="$2"
        shift 2
      else
        shift
      fi
      ;;
    --app-store)
      IPA=true RELEASE=true SIGNED_FOR=distribution
      if [[ $# -ge 2 && "$2" != -* ]]; then
        IPA_OUT="$2"
        shift 2
      else
        shift
      fi
      ;;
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
  python3 - "$1" "${2:-}" "$SIGNED_FOR" <<'PY'
import datetime, glob, os, plistlib, subprocess, sys

app = sys.argv[1]
required_group = sys.argv[2]
for_store = sys.argv[3] == "distribution"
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
        if not fits:
            continue
        develops = bool(rights.get("get-task-allow")) and "ProvisionedDevices" in profile
        sells = not rights.get("get-task-allow") and "ProvisionedDevices" not in profile and not profile.get("ProvisionsAllDevices")
        if not (sells if for_store else develops):
            continue
        groups = rights.get("com.apple.security.application-groups") or []
        if required_group and required_group not in groups:
            continue
        exp = profile.get("ExpirationDate")
        if exp:
            now_utc = datetime.datetime.now(datetime.timezone.utc)
            exp_utc = exp if exp.tzinfo else exp.replace(tzinfo=datetime.timezone.utc)
            if exp_utc < now_utc:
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

distribution_identities() {
  security find-identity -v -p codesigning 2>/dev/null | sed -n 's/^[^"]*"\(\(Apple\|iPhone\) Distribution:[^"]*\)".*/\1/p'
}

profile_signing_meta() {
  python3 - "$1" <<'PY'
import plistlib, subprocess, sys

try:
    decoded = subprocess.run(["security", "cms", "-D", "-i", sys.argv[1]], capture_output=True, check=True).stdout
    profile = plistlib.loads(decoded)
    ent = profile.get("Entitlements", {})
    team = (
        ent.get("com.apple.developer.team-identifier")
        or (profile.get("TeamIdentifier") or [""])[0]
        or ent.get("application-identifier", "").partition(".")[0]
    )
    kind = "development" if ent.get("get-task-allow") else "distribution"
    print(f"{kind}\t{team}")
except Exception:
    print("development\t")
PY
}

resolve_signing() {
  PROFILE="${ICEBOW_IOS_PROFILE:-}"
  IDENTITY="${ICEBOW_IOS_SIGN_IDENTITY:-}"
  local team="" kind="$SIGNED_FOR" found meta
  if [[ -z "$PROFILE" ]]; then
    found="$(find_profile "$APP_ID")"
    [[ -n "$found" || "$SIGNED_FOR" == development ]] || die "no App Store provisioning profile for $APP_ID is on this Mac.
Make one for each of $APP_ID, $APP_ID.notices and $APP_ID.widgets at developer.apple.com, and open them."
    [[ -n "$found" ]] || die "no development provisioning profile for $APP_ID is on this Mac.
Name one in ICEBOW_IOS_PROFILE, or let Xcode make one (open any project with this bundle id
and a device chosen)."
    PROFILE="${found%%$'\t'*}"
    team="${found##*$'\t'}"
  fi
  [[ -f "$PROFILE" ]] || die "no provisioning profile at $PROFILE"
  if [[ -z "$team" ]]; then
    meta="$(profile_signing_meta "$PROFILE")"
    kind="${meta%%$'\t'*}"
    team="${meta#*$'\t'}"
  fi
  if [[ -z "$IDENTITY" ]]; then
    if [[ "$kind" == "distribution" ]]; then
      IDENTITY="$(distribution_identities | { if [[ -n "$team" ]]; then grep -F "($team)" || true; else cat; fi; } | head -n 1)"
      [[ -n "$IDENTITY" ]] || IDENTITY="$(distribution_identities | head -n 1)"
      [[ -n "$IDENTITY" ]] || die "no \"Apple Distribution\" signing identity is in the keychain.
Name one in ICEBOW_IOS_SIGN_IDENTITY."
    else
      IDENTITY="$(development_identities | { if [[ -n "$team" ]]; then grep -F "($team)" || true; else cat; fi; } | head -n 1)"
      [[ -n "$IDENTITY" ]] || IDENTITY="$(development_identities | head -n 1)"
      [[ -n "$IDENTITY" ]] || die "no \"Apple Development\" signing identity is in the keychain.
Name one in ICEBOW_IOS_SIGN_IDENTITY."
    fi
  fi
  NOTICES_PROFILE="${ICEBOW_IOS_NOTICES_PROFILE:-}"
  if [[ -z "$NOTICES_PROFILE" ]]; then
    found="$(find_profile "$APP_ID.notices" "group.$APP_ID")"
    NOTICES_PROFILE="${found%%$'\t'*}"
  fi
  WIDGETS_PROFILE="${ICEBOW_IOS_WIDGETS_PROFILE:-}"
  if [[ -z "$WIDGETS_PROFILE" ]]; then
    found="$(find_profile "$APP_ID.widgets" "group.$APP_ID")"
    WIDGETS_PROFILE="${found%%$'\t'*}"
  fi
  if [[ "$SIGNED_FOR" == distribution ]]; then
    [[ "$kind" == distribution ]] || die "$(basename "$PROFILE") is a development profile, not an App Store one."
    [[ -n "$NOTICES_PROFILE" && -n "$WIDGETS_PROFILE" ]] ||
      die "the App Store build needs App Store profiles for $APP_ID.notices and $APP_ID.widgets too, with group.$APP_ID."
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

write_ios_icon() {
  local png="$1" cache="$2"
  local hash=""
  if command -v shasum >/dev/null 2>&1; then
    hash="$(shasum -a 256 "$png" | awk '{print $1}')"
  fi
  if [[ -n "$hash" && -f "$cache/partial.plist" && -f "$cache/Assets.car" && -f "$cache/icon.sha256" && "$(cat "$cache/icon.sha256")" == "$hash" ]]; then
    return 0
  fi
  local tmp stage rc=0
  tmp="$(mktemp -d)"
  stage="$tmp/out"
  mkdir -p "$tmp/Assets.xcassets/AppIcon.appiconset" "$stage"
  printf '%s\n' '{"info":{"author":"nsh","version":1}}' >"$tmp/Assets.xcassets/Contents.json"
  printf '%s\n' '{"images":[{"filename":"icon.png","idiom":"universal","platform":"ios","size":"1024x1024"}],"info":{"author":"nsh","version":1}}' >"$tmp/Assets.xcassets/AppIcon.appiconset/Contents.json"
  cp "$png" "$tmp/Assets.xcassets/AppIcon.appiconset/icon.png"
  quiet xcrun actool --compile "$stage" --platform iphoneos --minimum-deployment-target 15.0 \
    --app-icon AppIcon --output-partial-info-plist "$stage/partial.plist" \
    --target-device iphone --target-device ipad --output-format human-readable-text \
    "$tmp/Assets.xcassets" || rc=$?
  if ((rc == 0)); then
    [[ -n "$hash" ]] && printf '%s\n' "$hash" >"$stage/icon.sha256"
    mkdir -p "$(dirname "$cache")"
    rm -rf "$cache"
    mv "$stage" "$cache"
  fi
  rm -rf "$tmp"
  return "$rc"
}

write_ios_info_plist() {
  local out_plist="$1" partial_plist="${2:-}"
  python3 - "$ROOT/nsh.json" "$out_plist" "$partial_plist" <<'PY'
import json, os, plistlib, re, subprocess, sys

def run_text(cmd):
    try:
        return subprocess.run(cmd, capture_output=True, text=True, check=True).stdout.strip()
    except Exception:
        return ""

with open(sys.argv[1], "r", encoding="utf-8") as fh:
    nsh = json.load(fh)

name = nsh["name"]
app_id = nsh["id"]
version = str(nsh["version"])
build = str(nsh.get("build", version))
schemes = [str(s) for s in nsh.get("schemes", []) if s]
locales = [str(l) for l in nsh.get("locales", []) if l]
ios_info = (nsh.get("ios") or {}).get("infoPlist") or {}

plist = {
    "CFBundleDevelopmentRegion": "en",
    "CFBundleDisplayName": name,
    "CFBundleExecutable": name,
    "CFBundleIdentifier": app_id,
    "CFBundleInfoDictionaryVersion": "6.0",
    "CFBundleName": name,
    "CFBundlePackageType": "APPL",
    "CFBundleShortVersionString": version,
    "CFBundleVersion": build,
    "CFBundleSupportedPlatforms": ["iPhoneOS"],
    "LSRequiresIPhoneOS": True,
    "MinimumOSVersion": "15.0",
    "UIDeviceFamily": [1, 2],
    "UIRequiredDeviceCapabilities": ["arm64"],
    "UILaunchScreen": {},
    "UIApplicationSceneManifest": {
        "UIApplicationSupportsMultipleScenes": False,
    },
    "CADisableMinimumFrameDurationOnPhone": True,
    "UISupportedInterfaceOrientations": [
        "UIInterfaceOrientationPortrait",
        "UIInterfaceOrientationLandscapeLeft",
        "UIInterfaceOrientationLandscapeRight",
    ],
    "UISupportedInterfaceOrientations~ipad": [
        "UIInterfaceOrientationPortrait",
        "UIInterfaceOrientationPortraitUpsideDown",
        "UIInterfaceOrientationLandscapeLeft",
        "UIInterfaceOrientationLandscapeRight",
    ],
}

appearance = nsh.get("appearance")
if appearance == "light":
    plist["UIUserInterfaceStyle"] = "Light"
elif appearance == "dark":
    plist["UIUserInterfaceStyle"] = "Dark"

if locales:
    plist["CFBundleLocalizations"] = locales
if schemes:
    plist["CFBundleURLTypes"] = [{
        "CFBundleTypeRole": "Editor",
        "CFBundleURLName": app_id,
        "CFBundleURLSchemes": schemes,
    }]

sdk_version = run_text(["xcrun", "--sdk", "iphoneos", "--show-sdk-version"])
sdk_build = run_text(["xcrun", "--sdk", "iphoneos", "--show-sdk-build-version"])
xcode_out = run_text(["xcodebuild", "-version"])
host_build = run_text(["sw_vers", "-buildVersion"])
plist["DTPlatformName"] = "iphoneos"
plist["DTCompiler"] = "com.apple.compilers.llvm.clang.1_0"
if sdk_version:
    plist["DTPlatformVersion"] = sdk_version
    plist["DTSDKName"] = f"iphoneos{sdk_version}"
if sdk_build:
    plist["DTPlatformBuild"] = sdk_build
    plist["DTSDKBuild"] = sdk_build
if host_build:
    plist["BuildMachineOSBuild"] = host_build
m_ver = re.search(r"Xcode\s+(\d+)\.(\d+)(?:\.(\d+))?", xcode_out)
if m_ver:
    major, minor, patch = int(m_ver.group(1)), int(m_ver.group(2)), int(m_ver.group(3) or 0)
    plist["DTXcode"] = f"{major:02d}{minor}{patch}"
m_bld = re.search(r"Build version\s+(\S+)", xcode_out)
if m_bld:
    plist["DTXcodeBuild"] = m_bld.group(1)

for key, value in ios_info.items():
    plist[key] = value

partial_path = sys.argv[3]
if partial_path and os.path.isfile(partial_path):
    with open(partial_path, "rb") as fh:
        partial = plistlib.load(fh)
    for key, value in partial.items():
        plist[key] = value

plist.setdefault("CFBundleIcons", {})
plist.setdefault("CFBundleIcons~ipad", {})

with open(sys.argv[2], "wb") as fh:
    plistlib.dump(plist, fh, sort_keys=True)
PY
}

write_ios_entitlements() {
  python3 - "$1" "$2" "$3" <<'PY'
import plistlib, subprocess, sys

profile_path, bundle_id, out_path = sys.argv[1:4]
decoded = subprocess.run(["security", "cms", "-D", "-i", profile_path], capture_output=True, check=True).stdout
profile = plistlib.loads(decoded)
prof_ent = profile.get("Entitlements", {})
team = (
    prof_ent.get("com.apple.developer.team-identifier")
    or (profile.get("TeamIdentifier") or [""])[0]
    or prof_ent.get("application-identifier", "").partition(".")[0]
)

ent = {}
for key, value in prof_ent.items():
    if key in ("application-identifier", "keychain-access-groups"):
        continue
    if isinstance(value, str) and "*" in value:
        continue
    if isinstance(value, list):
        filtered = [v for v in value if not (isinstance(v, str) and "*" in v)]
        if filtered:
            ent[key] = filtered
        continue
    ent[key] = value

if team:
    ent["application-identifier"] = f"{team}.{bundle_id}"
    ent["com.apple.developer.team-identifier"] = team

with open(out_path, "wb") as fh:
    plistlib.dump(ent, fh, sort_keys=True)
PY
}

package_ipa() {
  local app_dir="$1" out_path="$2"
  local ipa_abs stage
  command -v zip >/dev/null 2>&1 || die "the zip command is needed to package an .ipa"
  ipa_abs="$(python3 -c 'import os,sys; print(os.path.abspath(sys.argv[1]))' "$out_path")"
  mkdir -p "$(dirname "$ipa_abs")"
  stage="$(mktemp -d)"
  mkdir -p "$stage/Payload"
  if command -v ditto >/dev/null 2>&1; then
    ditto "$app_dir" "$stage/Payload/$(basename "$app_dir")"
  else
    cp -a "$app_dir" "$stage/Payload/"
  fi
  rm -f "$ipa_abs"
  (cd "$stage" && quiet zip -qry "$ipa_abs" Payload)
  rm -rf "$stage"
  unzip -l "$ipa_abs" "Payload/$(basename "$app_dir")/Info.plist" >/dev/null 2>&1 ||
    die "packaged .ipa is missing Payload/$(basename "$app_dir")/Info.plist"
  echo "IPA: $ipa_abs"
}

INSTALL_DEVICES=true
if [[ "$IPA" == true && "$ALL" == false && ${#REQUESTED[@]} -eq 0 ]]; then
  INSTALL_DEVICES=false
fi

if [[ "$LIST" == true ]]; then
  discover
  echo "Devices:"
  listed
  resolve_signing
  exit 0
fi
if [[ "$INSTALL_DEVICES" == true ]]; then
  discover
  select_devices
fi
resolve_signing
start_log ios-run
build_tsnet_mobile aarch64-apple-ios
PACKAGE="$OUT/nsh/ios"
APP="$PACKAGE/$APP_NAME.app"
if [[ "$RELEASE" == true ]]; then
  echo "Building $APP_NAME $VERSION for iOS (release)"
  nsh_package ios "$PACKAGE" --sign "$IDENTITY" --profile "$PROFILE"
  ios_scene_manifest "$APP"
  if [[ -n "$NOTICES_PROFILE" ]]; then
    quiet env ICEBOW_IOS_SKIP_APP_SIGN=1 bash "$ROOT/scripts/ios-notices.sh" "$APP" "$IDENTITY" "$NOTICES_PROFILE"
  fi
  if [[ -n "$WIDGETS_PROFILE" ]]; then
    quiet env ICEBOW_IOS_SKIP_APP_SIGN=1 bash "$ROOT/scripts/ios-widgets.sh" "$APP" "$IDENTITY" "$WIDGETS_PROFILE"
  fi
  quiet bash "$ROOT/scripts/ios-icons.sh" "$APP" "$IDENTITY"
else
  echo "Building $APP_NAME $VERSION for iOS (debug)"
  command -v cargo >/dev/null 2>&1 || die "the cargo command is needed: https://rustup.rs"
  TARGET_DIR="${CARGO_TARGET_DIR:-$ROOT/target}"
  rm -rf "$PACKAGE"
  quiet env IPHONEOS_DEPLOYMENT_TARGET="${IPHONEOS_DEPLOYMENT_TARGET:-15.0}" \
    cargo build --target aarch64-apple-ios -p icebow --bin "$APP_NAME" --manifest-path "$ROOT/Cargo.toml"
  mkdir -p "$APP"
  cp "$TARGET_DIR/aarch64-apple-ios/debug/$APP_NAME" "$APP/$APP_NAME"
  printf 'APPL????' >"$APP/PkgInfo"
  ICON_PNG="$ROOT/$(nsh_json icon)"
  ICON_PARTIAL=""
  if [[ -f "$ICON_PNG" ]]; then
    ICON_CACHE="$OUT/ios-cache/icon"
    write_ios_icon "$ICON_PNG" "$ICON_CACHE"
    ICON_PARTIAL="$ICON_CACHE/partial.plist"
    for f in "$ICON_CACHE"/*; do
      [[ -f "$f" && "$(basename "$f")" != "partial.plist" && "$(basename "$f")" != "icon.sha256" ]] || continue
      cp "$f" "$APP/"
    done
  fi
  write_ios_info_plist "$APP/Info.plist" "$ICON_PARTIAL"
  if [[ -d "$ROOT/assets" ]]; then
    mkdir -p "$APP/nsh/assets/@icebow"
    cp -R "$ROOT/assets/." "$APP/nsh/assets/@icebow/"
  fi
  cp "$PROFILE" "$APP/embedded.mobileprovision"
  if [[ -n "$NOTICES_PROFILE" ]]; then
    quiet env ICEBOW_IOS_SKIP_APP_SIGN=1 bash "$ROOT/scripts/ios-notices.sh" "$APP" "$IDENTITY" "$NOTICES_PROFILE"
  fi
  if [[ -n "$WIDGETS_PROFILE" ]]; then
    quiet env ICEBOW_IOS_SKIP_APP_SIGN=1 bash "$ROOT/scripts/ios-widgets.sh" "$APP" "$IDENTITY" "$WIDGETS_PROFILE"
  fi
  quiet env ICEBOW_IOS_SKIP_APP_SIGN=1 bash "$ROOT/scripts/ios-icons.sh" "$APP" "$IDENTITY"
  RIGHTS="$(mktemp)"
  trap 'rm -f "$RIGHTS"' EXIT
  write_ios_entitlements "$PROFILE" "$APP_ID" "$RIGHTS"
  quiet codesign --force --sign "$IDENTITY" --entitlements "$RIGHTS" "$APP"
  rm -f "$RIGHTS"
  trap - EXIT
  quiet codesign --verify --deep --strict "$APP"
fi

if [[ "$IPA" == true ]]; then
  IPA_TARGET="${IPA_OUT:-$OUT/nsh/ios/$APP_NAME.ipa}"
  echo "Packaging .ipa…"
  package_ipa "$APP" "$IPA_TARGET"
fi

if [[ "$INSTALL_DEVICES" == true ]]; then
  FAILED=()
  for i in "${CHOSEN[@]}"; do
    echo "Installing on ${NAMES[$i]}"
    if ! quiet xcrun devicectl device install app --device "${UDIDS[$i]}" "$APP"; then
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
fi
echo "Done."
