#!/usr/bin/env bash
# Puts Tern's alternate icons (Sea, Sun, Night) into an iPhone app NSH packaged, and signs it
# again. NSH writes the Info.plist's icons itself, from nsh.json's one "icon", and has no way
# to name others (docs/brand/README.md, "On a phone"); iOS changes an app's icon only to one
# its Info.plist names. Ink, the app's own icon, stays as NSH made it.
#
#     scripts/ios-icons.sh <Tern.app> <signing identity, or - for the simulator>
#
# An .ipa beside the app is made again from it. The pictures are in packaging/ios/icons, drawn
# by docs/brand/icons.py; the app (src/app_icon/ios.rs) offers the icons once they are there.
set -euo pipefail
app="$1"
identity="$2"
icons="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)/packaging/ios/icons"
plist="$app/Info.plist"
buddy=/usr/libexec/PlistBuddy

# Each icon's files beside the program, under the names Xcode would give them, and its entry
# under the primary icon NSH wrote: on an iPhone, and on an iPad with its own sizes.
for key in CFBundleIcons CFBundleIcons~ipad; do
  "$buddy" -c "Delete :$key:CFBundleAlternateIcons" "$plist" 2>/dev/null || true
  "$buddy" -c "Add :$key:CFBundleAlternateIcons dict" "$plist"
done
for icon in sea sun night; do
  cp "$icons/$icon"*.png "$app/"
  for key in CFBundleIcons CFBundleIcons~ipad; do
    "$buddy" -c "Add :$key:CFBundleAlternateIcons:$icon dict" "$plist"
    "$buddy" -c "Add :$key:CFBundleAlternateIcons:$icon:CFBundleIconFiles array" "$plist"
    "$buddy" -c "Add :$key:CFBundleAlternateIcons:$icon:CFBundleIconFiles:0 string ${icon}60x60" "$plist"
  done
  "$buddy" -c "Add :CFBundleIcons~ipad:CFBundleAlternateIcons:$icon:CFBundleIconFiles:1 string ${icon}76x76" "$plist"
  "$buddy" -c "Add :CFBundleIcons~ipad:CFBundleAlternateIcons:$icon:CFBundleIconFiles:2 string ${icon}83.5x83.5" "$plist"
done

# Signed again as NSH signed it: the same identifier, entitlements and flags.
codesign --force --sign "$identity" --preserve-metadata=identifier,entitlements,flags "$app"

ipa="$(cd "$(dirname "$app")" && pwd)/$(basename "$app" .app).ipa"
if [ -f "$ipa" ]; then
  payload="$(mktemp -d)"
  mkdir "$payload/Payload"
  cp -R "$app" "$payload/Payload/"
  rm "$ipa"
  (cd "$payload" && zip -qry "$ipa" Payload)
  rm -r "$payload"
fi
