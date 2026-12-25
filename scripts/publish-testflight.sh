#!/usr/bin/env bash
set -euo pipefail
source "$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)/common.sh"

show_help() {
  cat <<'HELP'
Builds Icebow for iPhone and iPad and gives it to its TestFlight group.

  scripts/publish-testflight.sh                 the version and build number in nsh.json
  scripts/publish-testflight.sh --check         build it and check it, and upload nothing
  scripts/publish-testflight.sh --allow-branch  from a branch other than main

App Store Connect takes each build number of a version once: scripts/publish.py --set-version counts it up,
or change "build" in nsh.json for another build of the same version, and commit it.

It needs asc (https://asccli.sh) signed in to App Store Connect, an "Apple Distribution" identity, and App
Store profiles for dev.icebow.app, dev.icebow.app.notices and dev.icebow.app.widgets (scripts/run-ios.sh
--help). docs/releasing.md says how to set those up.

  ASC_APP_ID                the app's number in App Store Connect (App Information, Apple ID)
  ICEBOW_TESTFLIGHT_GROUP   the group that gets the build (default "Beta")
HELP
}

CHECK=false
ALLOW_BRANCH=false
for arg in "$@"; do
  case "$arg" in
    --check) CHECK=true ;;
    --allow-branch) ALLOW_BRANCH=true ;;
    -h|--help) show_help; exit 0 ;;
    *) die "unknown option: $arg (see --help)" ;;
  esac
done

[[ "$(uname -s)" == Darwin ]] || die "an iPhone build is made on a Mac."
BUILD="$(nsh_json build)"
GROUP="${ICEBOW_TESTFLIGHT_GROUP:-Beta}"
IPA="$OUT/$APP_NAME-$VERSION-$BUILD.ipa"
cd "$ROOT"

if [[ "$CHECK" == false ]]; then
  command -v asc >/dev/null 2>&1 || die "asc is needed to upload: https://asccli.sh"
  [[ -n "${ASC_APP_ID:-}" ]] || die "set ASC_APP_ID to the app's number in App Store Connect."
  asc auth doctor >/dev/null || die "asc is not signed in to App Store Connect: run asc auth login."
  [[ -z "$(git status --porcelain --untracked-files=normal)" ]] || die "the checkout has changes: commit them first."
  BRANCH="$(git branch --show-current)"
  [[ "$BRANCH" == main || "$ALLOW_BRANCH" == true ]] || die "releases are made from main, and this is ${BRANCH:-a detached HEAD} (--allow-branch allows it)."
  git fetch -q origin "$BRANCH"
  [[ "$(git rev-parse HEAD)" == "$(git rev-parse FETCH_HEAD)" ]] || die "origin's $BRANCH is not at this commit: push or pull first."
fi
COMMIT="$(git rev-parse HEAD)"

bash "$ROOT/scripts/run-ios.sh" --app-store "$IPA"

WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT
unzip -q "$IPA" -d "$WORK"
APP="$(find "$WORK/Payload" -maxdepth 1 -name '*.app' | head -n 1)"
info() { plutil -extract "$2" raw -o - "$1/Info.plist" 2>/dev/null || true; }
for bundle in "$APP" "$APP"/PlugIns/*.appex; do
  [[ "$(info "$bundle" CFBundleShortVersionString)" == "$VERSION" && "$(info "$bundle" CFBundleVersion)" == "$BUILD" ]] ||
    die "$(basename "$bundle") says it is $(info "$bundle" CFBundleShortVersionString) ($(info "$bundle" CFBundleVersion)), not $VERSION ($BUILD)."
  codesign --verify --strict "$bundle" || die "$(basename "$bundle") is not signed properly."
  codesign -d --entitlements - --xml "$bundle" >"$WORK/rights" 2>/dev/null
  [[ "$(plutil -extract get-task-allow raw -o - "$WORK/rights" 2>/dev/null || true)" != true ]] ||
    die "$(basename "$bundle") is signed for development."
done
[[ "$(info "$APP" CFBundleIdentifier)" == "$APP_ID" ]] || die "the app is $(info "$APP" CFBundleIdentifier), not $APP_ID."
[[ -f "$APP/PrivacyInfo.xcprivacy" ]] || die "the app has no PrivacyInfo.xcprivacy, which Apple asks for."
[[ -d "$APP/PlugIns/IcebowNotices.appex" ]] || die "the app has no notice extension."
echo "Built $IPA"
if [[ "$CHECK" == true ]]; then exit 0; fi

[[ "$(git rev-parse HEAD)" == "$COMMIT" && -z "$(git status --porcelain --untracked-files=normal)" ]] ||
  die "the checkout changed while it was built, so the build is not of $COMMIT. Nothing was uploaded."
echo "Uploading $VERSION ($BUILD) for $GROUP"
asc publish testflight --app "$ASC_APP_ID" --ipa "$IPA" --version "$VERSION" --build-number "$BUILD" \
  --group "$GROUP" --wait --timeout 45m --output table
echo "$VERSION ($BUILD) is on TestFlight, for $GROUP."
