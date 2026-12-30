#!/usr/bin/env bash
# Build the offline training package. Run from a clean checkout.
set -euo pipefail
cd "$(dirname "$0")/../mobile"
export NDK_HOME="${NDK_HOME:-${ANDROID_NDK_HOME:?Set NDK_HOME or ANDROID_NDK_HOME}}"
export ANDROID_HOME="${ANDROID_HOME:-${ANDROID_SDK_ROOT:?Set ANDROID_HOME or ANDROID_SDK_ROOT}}"
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0
case "${1:-}" in
  "") target=aarch64; abi=arm64-v8a; name=Alladin-arm64-debug.apk ;;
  --emulator) target=x86_64; abi=x86_64; name=Alladin-emulator.apk ;;
  *) exit 2 ;;
esac
project=src-tauri/gen/android
if [[ -d "$project" ]]; then
  echo "Android project already exists. Use a clean checkout." >&2
  exit 1
fi

npm run tauri -- android init --ci --skip-targets-install
npm run tauri -- icon ./app-icon.svg
# Keep the Android status icons legible above the dark local interface.
activity=$(find "$project/app/src/main" -name MainActivity.kt -print -quit)
sed -i 's/enableEdgeToEdge()/enableEdgeToEdge(androidx.activity.SystemBarStyle.dark(android.graphics.Color.TRANSPARENT))/' "$activity"
grep -q SystemBarStyle.dark "$activity"
# Tauri's debug library requests local network access for its dev server.
# The offline APK embeds its assets and uses neither network permission.
sed -i -e '/android.permission.INTERNET/d' \
  -e '/<\/manifest>/i\    <uses-permission xmlns:tools="http://schemas.android.com/tools" android:name="android.permission.ACCESS_LOCAL_NETWORK" tools:node="remove" />' \
  -e 's/<application$/<application android:allowBackup="false"/' "$project/app/src/main/AndroidManifest.xml"
npm run tauri -- android build --ci --target "$target" --apk --debug
mapfile -t apks < <(find "$project/app/build/outputs/apk" -type f -name '*.apk')
[[ ${#apks[@]} == 1 ]] || { echo "Expected one APK" >&2; exit 1; }
tools=$(find "$ANDROID_HOME/build-tools" -mindepth 1 -maxdepth 1 -type d | sort -V | tail -1)
"$tools/apksigner" verify --verbose "${apks[0]}"
"$tools/aapt" dump badging "${apks[0]}" > "$project/badging.txt"
grep -F "package: name='ru.alladin.demo'" "$project/badging.txt"
grep -E "^native-code: '$abi'[[:space:]]*$" "$project/badging.txt"
if grep -E 'android\.permission\.(INTERNET|ACCESS_LOCAL_NETWORK)' "$project/badging.txt"; then
  echo "Unexpected network permission" >&2
  exit 1
fi
mkdir -p out
cp "${apks[0]}" "out/$name"
cd out
sha256sum "$name" | tee "$name.sha256"
