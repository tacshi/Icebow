#!/usr/bin/env bash
# Builds Gannet's notice extension (packaging/ios/notices), which opens what a host sealed in a
# notice it pushed, and puts it in an iOS app `nsh package` built:
#   scripts/ios-notices.sh <app> -                       for the simulator, signed ad hoc
#   scripts/ios-notices.sh <app> <identity> <profile>    for devices, with the extension's profile
set -euo pipefail
source "$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)/common.sh"
app="$1"
identity="$2"
profile="${3:-}"
notices="$ROOT/packaging/ios/notices"
name=GannetNotices
appex="$app/PlugIns/$name.appex"

if [[ "$identity" == - ]]; then
  sdk=iphonesimulator platform=iPhoneSimulator target=arm64-apple-ios15.0-simulator
  # A simulator reads an app's entitlements from its program, not from an ad hoc signature.
  linked=(-Xlinker -sectcreate -Xlinker __TEXT -Xlinker __entitlements -Xlinker "$notices/$name.entitlements")
else
  [[ -f "$profile" ]] || die "the notice extension needs a development profile for $APP_ID.notices"
  sdk=iphoneos platform=iPhoneOS target=arm64-apple-ios15.0
  linked=()
fi

rm -rf "$appex"
mkdir -p "$appex"
xcrun --sdk "$sdk" swiftc -O -target "$target" -application-extension -parse-as-library -module-name "$name" \
  -Xlinker -e -Xlinker _NSExtensionMain ${linked[@]+"${linked[@]}"} -o "$appex/$name" "$notices/NotificationService.swift"
sed -e "s/__VERSION__/$VERSION/" -e "s/__BUILD__/$(nsh_json build)/" -e "s/__PLATFORM__/$platform/" \
  -e "s/__SDK__/$sdk/" "$notices/Info.plist" >"$appex/Info.plist"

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
