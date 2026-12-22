#!/usr/bin/env bash
# Builds packaging/android/notices/icebow-notices.jar, the Java classes for Android push
# decryption, FCM token registration, and interactive notification actions.
#
# Needs a JDK 11+ (JAVA_HOME, /Library/Java/JavaVirtualMachines/temurin-21.jdk, or javac on PATH)
# and an Android SDK platform android-35+ (ANDROID_HOME or ANDROID_SDK_ROOT, else ~/Library/Android/sdk).
#
#   packaging/android/notices/build.sh          builds icebow-notices.jar and runs PushCryptoTest
#   packaging/android/notices/build.sh --check  verifies the committed jar matches java/
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
sdk="${ANDROID_HOME:-${ANDROID_SDK_ROOT:-$HOME/Library/Android/sdk}}"

find_android_jar() {
  local platform
  for platform in "$sdk/platforms/android-35" "$sdk/platforms/android-36" "$sdk/platforms/android-34"; do
    if [[ -f "$platform/android.jar" ]]; then
      echo "$platform/android.jar"
      return 0
    fi
  done
  platform="$(find "$sdk/platforms" -mindepth 1 -maxdepth 1 -type d -name 'android-*' 2>/dev/null | sort -V | tail -n 1 || true)"
  if [[ -n "$platform" && -f "$platform/android.jar" ]]; then
    echo "$platform/android.jar"
    return 0
  fi
  echo "error: no android.jar found under $sdk/platforms; install Android SDK platform android-35" >&2
  exit 1
}

find_jdk_bin() {
  local candidate
  if [[ -n "${JAVA_HOME:-}" && -x "$JAVA_HOME/bin/javac" ]]; then
    echo "$JAVA_HOME/bin"
    return 0
  fi
  for candidate in \
    "/Library/Java/JavaVirtualMachines/temurin-21.jdk/Contents/Home/bin" \
    "/Library/Java/JavaVirtualMachines/microsoft-11.jdk/Contents/Home/bin" \
    "/opt/homebrew/opt/openjdk/bin" \
    "/Applications/Android Studio.app/Contents/jbr/Contents/Home/bin"; do
    if [[ -x "$candidate/javac" ]]; then
      echo "$candidate"
      return 0
    fi
  done
  if command -v javac >/dev/null 2>&1 && javac -version >/dev/null 2>&1; then
    dirname "$(command -v javac)"
    return 0
  fi
  echo "error: no JDK found (set JAVA_HOME or install JDK 11+)" >&2
  exit 1
}

android_jar="$(find_android_jar)"
jdk_bin="$(find_jdk_bin)"
jar_out="$here/icebow-notices.jar"

out="$(mktemp -d)"
trap 'rm -rf "$out"' EXIT
mkdir -p "$out/classes"

sources=()
while IFS= read -r src; do
  sources+=("$src")
done < <(find "$here/java" -name '*.java' | sort)

"$jdk_bin/javac" --release 11 -encoding UTF-8 -Xlint:all,-deprecation -Werror \
  -cp "$android_jar" -d "$out/classes" "${sources[@]}"

(cd "$out/classes" && find . -name '*.class' | sort > "$out/list")
(cd "$out/classes" && "$jdk_bin/jar" --create --date=2026-01-01T00:00:00Z --no-manifest \
  --file "$out/built.jar" @"$out/list")

d8="$(find "$sdk/build-tools" -mindepth 2 -maxdepth 2 -name d8 -type f 2>/dev/null | sort -V | tail -n 1 || true)"
if [[ -n "$d8" && -x "$d8" ]]; then
  mkdir -p "$out/dex"
  JAVA_HOME="$(dirname "$jdk_bin")" "$d8" --release --min-api 26 --lib "$android_jar" --output "$out/dex" "$out/built.jar"
fi

if [[ -f "$here/test/PushCryptoTest.java" ]]; then
  mkdir -p "$out/test-classes"
  "$jdk_bin/javac" --release 11 -encoding UTF-8 -cp "$out/classes" -d "$out/test-classes" "$here/test/PushCryptoTest.java"
  "$jdk_bin/java" -cp "$out/classes:$out/test-classes" dev.icebow.app.notices.PushCryptoTest
fi

if [[ "${1:-}" == "--check" ]]; then
  mkdir -p "$out/committed" "$out/fresh"
  (cd "$out/committed" && "$jdk_bin/jar" --extract --file "$jar_out")
  (cd "$out/fresh" && "$jdk_bin/jar" --extract --file "$out/built.jar")
  if ! diff -r "$out/committed" "$out/fresh" >/dev/null; then
    echo "error: packaging/android/notices/icebow-notices.jar is out of date; run packaging/android/notices/build.sh" >&2
    exit 1
  fi
  echo "packaging/android/notices/icebow-notices.jar matches java/"
else
  cp "$out/built.jar" "$jar_out"
  echo "built packaging/android/notices/icebow-notices.jar"
fi
