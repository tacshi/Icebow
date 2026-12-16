#!/usr/bin/env bash
# Builds Icebow's notice extension (packaging/ios/notices), which opens what a host sealed in a
# notice it pushed, and puts it in an iOS app `nsh package` built:
#   scripts/ios-notices.sh <app> -                       for the simulator, signed ad hoc
#   scripts/ios-notices.sh <app> <identity> <profile>    for devices, with the extension's profile
set -euo pipefail
source "$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)/common.sh"
app="$1"
identity="$2"
profile="${3:-}"
notices="$ROOT/packaging/ios/notices"
name=IcebowNotices
appex="$app/PlugIns/$name.appex"

if [[ "$identity" == - ]]; then
  host_arch="$(uname -m)"
  case "$host_arch" in
    arm64|aarch64) arch=arm64 ;;
    x86_64) arch=x86_64 ;;
    *) die "unsupported Mac architecture for iOS Simulator: $host_arch" ;;
  esac
  sdk=iphonesimulator platform=iPhoneSimulator target="${arch}-apple-ios15.0-simulator"
  # A simulator reads an app's entitlements from its program, not from an ad hoc signature.
  linked=(-Xlinker -sectcreate -Xlinker __TEXT -Xlinker __entitlements -Xlinker "$notices/$name.entitlements")
else
  [[ -f "$profile" ]] || die "the notice extension needs a development profile for $APP_ID.notices"
  arch=arm64
  sdk=iphoneos platform=iPhoneOS target=arm64-apple-ios15.0
  linked=()
fi

rm -rf "$appex"
mkdir -p "$appex"
sdk_build="$(xcrun --sdk "$sdk" --show-sdk-build-version 2>/dev/null || echo unknown)"
cache="$OUT/ios-cache/$sdk-$sdk_build-$arch"
bin="$cache/$name"
needs_build=false
if [[ ! -f "$bin" || "$notices/NotificationService.swift" -nt "$bin" ]]; then
  needs_build=true
elif [[ "$identity" == - && "$notices/$name.entitlements" -nt "$bin" ]]; then
  needs_build=true
fi
if [[ "$needs_build" == true ]]; then
  mkdir -p "$cache"
  tmp="$bin.$$.tmp"
  rm -f "$tmp"
  xcrun --sdk "$sdk" swiftc -O -target "$target" -application-extension -parse-as-library -module-name "$name" \
    -Xlinker -e -Xlinker _NSExtensionMain ${linked[@]+"${linked[@]}"} -o "$tmp" "$notices/NotificationService.swift"
  mv "$tmp" "$bin"
fi
cp "$bin" "$appex/$name"
build="$(python3 -c 'import json,sys; d=json.load(open(sys.argv[1])); v=d.get("build"); print(d["version"] if v in (None, "") else v)' "$ROOT/nsh.json")"
cp "$notices/Info.plist" "$appex/Info.plist"
plutil -replace CFBundleShortVersionString -string "$VERSION" "$appex/Info.plist"
plutil -replace CFBundleVersion -string "$build" "$appex/Info.plist"
plutil -replace CFBundleSupportedPlatforms -json "[\"$platform\"]" "$appex/Info.plist"
plutil -replace DTPlatformName -string "$sdk" "$appex/Info.plist"

if [[ "$identity" == - ]]; then
  codesign --force --sign - "$appex"
else
  cp "$profile" "$appex/embedded.mobileprovision"
  rights="$(mktemp)"
  trap 'rm -f "$rights"' EXIT
  python3 - "$profile" "$notices/$name.entitlements" "$APP_ID.notices" "$rights" <<'PY'
import plistlib, subprocess, sys
profile_path, base_ent_path, bundle_id, out_path = sys.argv[1:5]
decoded = subprocess.run(["security", "cms", "-D", "-i", profile_path], capture_output=True, check=True).stdout
profile = plistlib.loads(decoded)
prof_ent = profile.get("Entitlements", {})
with open(base_ent_path, "rb") as f:
    ent = plistlib.load(f)
team = (prof_ent.get("com.apple.developer.team-identifier")
        or (profile.get("TeamIdentifier") or [""])[0]
        or prof_ent.get("application-identifier", "").partition(".")[0])
if team:
    ent["application-identifier"] = f"{team}.{bundle_id}"
    ent["com.apple.developer.team-identifier"] = team
if "get-task-allow" in prof_ent:
    ent["get-task-allow"] = bool(prof_ent["get-task-allow"])
with open(out_path, "wb") as f:
    plistlib.dump(ent, f)
PY
  codesign --force --sign "$identity" --entitlements "$rights" "$appex"
  rm -f "$rights"
  trap - EXIT
fi
if [[ "${ICEBOW_IOS_SKIP_APP_SIGN:-}" != 1 ]]; then
  codesign --force --sign "$identity" --preserve-metadata=identifier,entitlements,flags "$app"
fi
