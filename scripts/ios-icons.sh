#!/usr/bin/env bash
set -euo pipefail
app="$1"
identity="$2"
icons="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)/packaging/ios/icons"
plist="$app/Info.plist"
buddy=/usr/libexec/PlistBuddy

for key in CFBundleIcons CFBundleIcons~ipad; do
  "$buddy" -c "Delete :$key:CFBundleAlternateIcons" "$plist" 2>/dev/null || true
  "$buddy" -c "Add :$key:CFBundleAlternateIcons dict" "$plist"
done
for icon in midnight frost obsidian; do
  cp "$icons/$icon"*.png "$app/"
  for key in CFBundleIcons CFBundleIcons~ipad; do
    "$buddy" -c "Add :$key:CFBundleAlternateIcons:$icon dict" "$plist"
    "$buddy" -c "Add :$key:CFBundleAlternateIcons:$icon:CFBundleIconFiles array" "$plist"
    "$buddy" -c "Add :$key:CFBundleAlternateIcons:$icon:CFBundleIconFiles:0 string ${icon}60x60" "$plist"
  done
  "$buddy" -c "Add :CFBundleIcons~ipad:CFBundleAlternateIcons:$icon:CFBundleIconFiles:1 string ${icon}76x76" "$plist"
  "$buddy" -c "Add :CFBundleIcons~ipad:CFBundleAlternateIcons:$icon:CFBundleIconFiles:2 string ${icon}83.5x83.5" "$plist"
done

if [[ "${ICEBOW_IOS_SKIP_APP_SIGN:-}" != 1 ]]; then
  codesign --force --sign "$identity" --preserve-metadata=identifier,entitlements,flags "$app"
fi

ipa="$(cd "$(dirname "$app")" && pwd)/$(basename "$app" .app).ipa"
if [ -f "$ipa" ]; then
  payload="$(mktemp -d)"
  trap 'rm -rf "$payload"' EXIT
  mkdir "$payload/Payload"
  cp -R "$app" "$payload/Payload/"
  (cd "$payload" && zip -qry "$payload/repacked.ipa" Payload)
  mv "$payload/repacked.ipa" "$ipa"
fi
