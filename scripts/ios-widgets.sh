#!/usr/bin/env bash
# Builds Icebow's iOS Quota Widget extension (packaging/ios/widgets), which reads `quota.json`
# from `group.dev.icebow.app`, and the small framework the app calls to redraw it, and puts
# both in an iOS app `nsh package` built:
#   scripts/ios-widgets.sh <app> -                       for the simulator, signed ad hoc
#   scripts/ios-widgets.sh <app> <identity> <profile>    for devices, with the extension's profile
set -euo pipefail
source "$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)/common.sh"
app="$1"
identity="$2"
profile="${3:-}"
widgets="$ROOT/packaging/ios/widgets"
name=IcebowWidgets
appex="$app/PlugIns/$name.appex"

if [[ "$identity" == - ]]; then
  host_arch="$(uname -m)"
  case "$host_arch" in
    arm64|aarch64) arch=arm64 ;;
    x86_64) arch=x86_64 ;;
    *) die "unsupported Mac architecture for iOS Simulator: $host_arch" ;;
  esac
  sdk=iphonesimulator platform=iPhoneSimulator target="${arch}-apple-ios16.0-simulator"
  # A simulator reads an app's entitlements from its program, not from an ad hoc signature.
  linked=(-Xlinker -sectcreate -Xlinker __TEXT -Xlinker __entitlements -Xlinker "$widgets/$name.entitlements")
else
  [[ -f "$profile" ]] || die "the widgets extension needs a development profile for $APP_ID.widgets"
  arch=arm64
  sdk=iphoneos platform=iPhoneOS target=arm64-apple-ios16.0
  linked=()
fi

rm -rf "$appex"
mkdir -p "$appex"
sdk_build="$(xcrun --sdk "$sdk" --show-sdk-build-version 2>/dev/null || echo unknown)"
cache="$OUT/ios-cache/$sdk-$sdk_build-$arch"
bin="$cache/$name"
widget_sources=(
  "$widgets/IcebowQuotaWidget.swift"
  "$widgets/IcebowMark.swift"
  "$widgets/ProviderMarks.swift"
)
needs_build=false
if [[ ! -f "$bin" ]]; then
  needs_build=true
else
  for src in "${widget_sources[@]}"; do
    if [[ "$src" -nt "$bin" ]]; then
      needs_build=true
      break
    fi
  done
  if [[ "$identity" == - && "$widgets/$name.entitlements" -nt "$bin" ]]; then
    needs_build=true
  fi
fi
if [[ "$needs_build" == true ]]; then
  mkdir -p "$cache"
  tmp="$bin.$$.tmp"
  rm -f "$tmp"
  xcrun --sdk "$sdk" swiftc -O -target "$target" -application-extension -parse-as-library -module-name "$name" \
    -framework WidgetKit -framework SwiftUI -Xlinker -e -Xlinker _NSExtensionMain \
    ${linked[@]+"${linked[@]}"} -o "$tmp" "${widget_sources[@]}"
  mv "$tmp" "$bin"
fi
cp "$bin" "$appex/$name"
build="$(python3 -c 'import json,sys; d=json.load(open(sys.argv[1])); v=d.get("build"); print(d["version"] if v in (None, "") else v)' "$ROOT/nsh.json")"
cp "$widgets/Info.plist" "$appex/Info.plist"
plutil -replace CFBundleShortVersionString -string "$VERSION" "$appex/Info.plist"
plutil -replace CFBundleVersion -string "$build" "$appex/Info.plist"
plutil -replace CFBundleSupportedPlatforms -json "[\"$platform\"]" "$appex/Info.plist"
plutil -replace DTPlatformName -string "$sdk" "$appex/Info.plist"

# WidgetKit's reload is Swift only: the app loads this framework by name to call it.
reload=IcebowWidgetReload
framework="$app/Frameworks/$reload.framework"
rm -rf "$framework"
mkdir -p "$framework"
reload_bin="$cache/$reload"
if [[ ! -f "$reload_bin" || "$widgets/WidgetReload.swift" -nt "$reload_bin" ]]; then
  mkdir -p "$cache"
  tmp="$reload_bin.$$.tmp"
  rm -f "$tmp"
  xcrun --sdk "$sdk" swiftc -O -target "$target" -parse-as-library -module-name "$reload" -emit-library \
    -framework WidgetKit -Xlinker -install_name -Xlinker "@rpath/$reload.framework/$reload" \
    -o "$tmp" "$widgets/WidgetReload.swift"
  mv "$tmp" "$reload_bin"
fi
cp "$reload_bin" "$framework/$reload"
plutil -create xml1 "$framework/Info.plist"
plutil -insert CFBundleExecutable -string "$reload" "$framework/Info.plist"
plutil -insert CFBundleIdentifier -string "$APP_ID.widgetreload" "$framework/Info.plist"
plutil -insert CFBundlePackageType -string FMWK "$framework/Info.plist"
plutil -insert CFBundleShortVersionString -string "$VERSION" "$framework/Info.plist"
plutil -insert CFBundleVersion -string "$build" "$framework/Info.plist"
plutil -insert CFBundleSupportedPlatforms -json "[\"$platform\"]" "$framework/Info.plist"
plutil -insert MinimumOSVersion -string 16.0 "$framework/Info.plist"
codesign --force --sign "$identity" "$framework"

if [[ "$identity" == - ]]; then
  codesign --force --sign - "$appex"
else
  cp "$profile" "$appex/embedded.mobileprovision"
  rights="$(mktemp)"
  trap 'rm -f "$rights"' EXIT
  python3 - "$profile" "$widgets/$name.entitlements" "$APP_ID.widgets" "$rights" <<'PY'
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
