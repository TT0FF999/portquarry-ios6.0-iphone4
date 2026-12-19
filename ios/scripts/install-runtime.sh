#!/bin/sh
# Xcode build phase: install bundled games and license notices and an optional firmware archive.
set -e

REPO="$PROJECT_DIR/.."

cp "$REPO/LICENSE" "$REPO/THIRD-PARTY-NOTICES.txt" "$CODESIGNING_FOLDER_PATH/"

# Games that come with the app, built from source for the guest's iOS 6 (games/buzzbee/README.md).
mkdir -p "$CODESIGNING_FOLDER_PATH/Games"
env -u SDKROOT -u IPHONEOS_DEPLOYMENT_TARGET -u MACOSX_DEPLOYMENT_TARGET \
    "$REPO/games/buzzbee/build.sh" "$CODESIGNING_FOLDER_PATH/Games/BuzzBee.ipa" >/dev/null

# Optional: ship a firmware archive inside the app so one package is all a tester installs.
rm -rf "$CODESIGNING_FOLDER_PATH/firmware"
if [ -n "$PQ_BUNDLED_FIRMWARE" ]; then
    [ -f "$PQ_BUNDLED_FIRMWARE" ] || { echo "error: $PQ_BUNDLED_FIRMWARE does not exist" >&2; exit 1; }
    mkdir -p "$CODESIGNING_FOLDER_PATH/firmware"
    cp "$PQ_BUNDLED_FIRMWARE" "$CODESIGNING_FOLDER_PATH/firmware/"
fi
