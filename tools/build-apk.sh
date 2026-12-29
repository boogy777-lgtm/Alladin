#!/usr/bin/env bash
# Build the offline training package. Run from a clean checkout.
set -euo pipefail
cd "$(dirname "$0")/../mobile"
export NDK_HOME="${NDK_HOME:-${ANDROID_NDK_HOME:?Set NDK_HOME or ANDROID_NDK_HOME}}"
export ANDROID_HOME="${ANDROID_HOME:-${ANDROID_SDK_ROOT:?Set ANDROID_HOME or ANDROID_SDK_ROOT}}"
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0
project=src-tauri/gen/android
if [[ -d "$project" ]]; then
  echo "Android project already exists. Use a clean checkout." >&2
  exit 1
fi

npm run tauri -- android init --ci --skip-targets-install
npm run tauri -- icon ./app-icon.svg
# SWARM-001 has no network sources. Enforce this in the final package too.
sed -i -e '/android.permission.INTERNET/d' -e 's/<application$/<application android:allowBackup="false"/' "$project/app/src/main/AndroidManifest.xml"
npm run tauri -- android build --ci --target aarch64 --apk --debug
mapfile -t apks < <(find "$project/app/build/outputs/apk" -type f -name '*.apk')
[[ ${#apks[@]} == 1 ]] || { echo "Expected one APK" >&2; exit 1; }
tools=$(find "$ANDROID_HOME/build-tools" -mindepth 1 -maxdepth 1 -type d | sort -V | tail -1)
"$tools/apksigner" verify --verbose "${apks[0]}"
"$tools/aapt" dump badging "${apks[0]}" > "$project/badging.txt"
grep -F "package: name='ru.alladin.demo'" "$project/badging.txt"
grep -E "^native-code: 'arm64-v8a'[[:space:]]*$" "$project/badging.txt"
if grep -F 'android.permission.INTERNET' "$project/badging.txt"; then
  echo "Unexpected network permission" >&2
  exit 1
fi
mkdir -p out
cp "${apks[0]}" out/Alladin-arm64-debug.apk
cd out
sha256sum Alladin-arm64-debug.apk | tee Alladin-arm64-debug.apk.sha256
