#!/bin/sh
# Builds BuzzBee for the iOS 6 that PortQuarry runs: an armv7 app linked against the stub
# libraries in stubs/, packed as an unencrypted IPA. Needs clang with the ARM target and Apple's ld.
# Usage: build.sh OUTPUT.ipa
set -eu
HERE="$(cd "$(dirname "$0")" && pwd)"
OUTPUT="$(cd "$(dirname "$1")" && pwd)/$(basename "$1")"
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT
APP="$WORK/Payload/BuzzBee.app"
mkdir -p "$APP"
rustc --edition 2021 -O "$HERE/art.rs" -o "$WORK/buzzbee-art"
"$WORK/buzzbee-art" "$WORK/generated" "$APP"
# ARM rather than Thumb code: the linker leaves the Thumb bit out of the entry point and of
# Objective-C method addresses for this old target.
clang -target armv7-apple-ios6.0 -marm -O2 -fno-objc-arc -fobjc-runtime=ios-6.0 -Wall -Wno-incompatible-sysroot \
    -isysroot /var/empty -I "$WORK/generated" -c "$HERE/BuzzBee.m" -o "$WORK/BuzzBee.o"
clang -target armv7-apple-ios6.0 -Wno-incompatible-sysroot -isysroot /var/empty -nostdlib -Wl,-dead_strip \
    -o "$APP/BuzzBee" "$WORK/BuzzBee.o" "$HERE"/stubs/*.tbd
cp "$HERE/Info.plist" "$APP/Info.plist"
rm -f "$OUTPUT"
(cd "$WORK" && COPYFILE_DISABLE=1 zip -qrX "$OUTPUT" Payload)
echo "$OUTPUT"
