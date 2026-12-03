#!/usr/bin/env bash
# Builds Gannet's iOS Quota Widget extension (packaging/ios/widgets), which reads `quota.json`
# from `group.app.capyvibe.gannet`, and the small framework the app calls to redraw it, and puts
# both in an iOS app `nsh package` built:
#   scripts/ios-widgets.sh <app> -                       for the simulator, signed ad hoc
#   scripts/ios-widgets.sh <app> <identity> <profile>    for devices, with the extension's profile
set -euo pipefail
source "$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)/common.sh"
app="$1"
identity="$2"
profile="${3:-}"
widgets="$ROOT/packaging/ios/widgets"
name=GannetWidgets
appex="$app/PlugIns/$name.appex"

if [[ "$identity" == - ]]; then
  sdk=iphonesimulator platform=iPhoneSimulator target=arm64-apple-ios16.0-simulator
  # A simulator reads an app's entitlements from its program, not from an ad hoc signature.
  linked=(-Xlinker -sectcreate -Xlinker __TEXT -Xlinker __entitlements -Xlinker "$widgets/$name.entitlements")
else
  [[ -f "$profile" ]] || die "the widgets extension needs a development profile for $APP_ID.widgets"
  sdk=iphoneos platform=iPhoneOS target=arm64-apple-ios16.0
  linked=()
fi

rm -rf "$appex"
mkdir -p "$appex"
xcrun --sdk "$sdk" swiftc -O -target "$target" -application-extension -parse-as-library -module-name "$name" \
  -framework WidgetKit -framework SwiftUI -Xlinker -e -Xlinker _NSExtensionMain \
  ${linked[@]+"${linked[@]}"} -o "$appex/$name" "$widgets/GannetQuotaWidget.swift"
sed -e "s/__VERSION__/$VERSION/" -e "s/__BUILD__/$(nsh_json build)/" -e "s/__PLATFORM__/$platform/" \
  -e "s/__SDK__/$sdk/" "$widgets/Info.plist" >"$appex/Info.plist"

# WidgetKit's reload is Swift only: the app loads this framework by name to call it.
reload=GannetWidgetReload
framework="$app/Frameworks/$reload.framework"
rm -rf "$framework"
mkdir -p "$framework"
xcrun --sdk "$sdk" swiftc -O -target "$target" -parse-as-library -module-name "$reload" -emit-library \
  -framework WidgetKit -Xlinker -install_name -Xlinker "@rpath/$reload.framework/$reload" \
  -o "$framework/$reload" "$widgets/WidgetReload.swift"
plutil -create xml1 "$framework/Info.plist"
plutil -insert CFBundleExecutable -string "$reload" "$framework/Info.plist"
plutil -insert CFBundleIdentifier -string "$APP_ID.widgetreload" "$framework/Info.plist"
plutil -insert CFBundlePackageType -string FMWK "$framework/Info.plist"
plutil -insert CFBundleShortVersionString -string "$VERSION" "$framework/Info.plist"
plutil -insert CFBundleVersion -string "$(nsh_json build)" "$framework/Info.plist"
plutil -insert CFBundleSupportedPlatforms -json "[\"$platform\"]" "$framework/Info.plist"
plutil -insert MinimumOSVersion -string 16.0 "$framework/Info.plist"
codesign --force --sign "$identity" "$framework"

if [[ "$identity" == - ]]; then
  codesign --force --sign - "$appex"
else
  cp "$profile" "$appex/embedded.mobileprovision"
  rights="$(mktemp)"
  security cms -D -i "$profile" | plutil -extract Entitlements xml1 -o "$rights" -
  codesign --force --sign "$identity" --entitlements "$rights" "$appex"
  rm -f "$rights"
fi
codesign --force --sign "$identity" --preserve-metadata=identifier,entitlements,flags "$app"
