#!/bin/sh
# Sign the device build with an existing development provisioning profile and install it.
# Nothing is created on the developer account: the profile must already cover the device
# and its certificate must be in the keychain (a wildcard team profile works).
# Usage: install-device.sh <device UDID> <profile.mobileprovision> [bundle identifier]
# Set PQ_BUNDLED_FIRMWARE to a firmware archive to ship it inside the app.
set -e
REPO="$(cd "$(dirname "$0")/../.." && pwd)"
DEVICE="$1"
PROFILE="$2"
BUNDLE_ID="${3:-dev.portquarry.ios}"
[ -n "$DEVICE" ] && [ -f "$PROFILE" ] || { echo "usage: $0 <device UDID> <profile> [bundle id]" >&2; exit 2; }
"$REPO/ios/scripts/build-ipa.sh" "$REPO/build/dist/PortQuarry-device-unsigned.ipa" "$PQ_BUNDLED_FIRMWARE" >/dev/null
WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT
cp -R "$REPO/build/ios-derived-device-native/Build/Products/Release-iphoneos/PortQuarry.app" "$WORK/"
APP="$WORK/PortQuarry.app"
security cms -D -i "$PROFILE" > "$WORK/profile.plist"
TEAM=$(/usr/libexec/PlistBuddy -c 'Print :TeamIdentifier:0' "$WORK/profile.plist")
/usr/libexec/PlistBuddy -x -c 'Print :Entitlements' "$WORK/profile.plist" > "$WORK/entitlements.plist"
/usr/libexec/PlistBuddy -c "Set :application-identifier $TEAM.$BUNDLE_ID" "$WORK/entitlements.plist"
# The signing identity is the profile's certificate that is also in the keychain.
AVAILABLE=$(security find-identity -v -p codesigning | awk '{ print $2 }')
IDENTITY=
index=0
while certificate=$(plutil -extract "DeveloperCertificates.$index" raw -o - "$WORK/profile.plist" 2>/dev/null); do
    digest=$(printf '%s' "$certificate" | base64 -D | shasum -a 1 | awk '{ print toupper($1) }')
    if printf '%s\n' "$AVAILABLE" | grep -Fqx "$digest"; then
        IDENTITY=$digest
        break
    fi
    index=$((index + 1))
done
[ -n "$IDENTITY" ] || { echo "error: no certificate from this profile is in the keychain" >&2; exit 1; }
/usr/libexec/PlistBuddy -c "Set :CFBundleIdentifier $BUNDLE_ID" "$APP/Info.plist"
cp "$PROFILE" "$APP/embedded.mobileprovision"
for framework in "$APP"/Frameworks/*.framework; do
    [ -d "$framework" ] || continue
    /usr/bin/codesign --force --sign "$IDENTITY" --timestamp=none "$framework" 2>/dev/null
done
/usr/bin/codesign --force --sign "$IDENTITY" --timestamp=none --entitlements "$WORK/entitlements.plist" "$APP"
/usr/bin/codesign --verify --deep --strict "$APP"
xcrun devicectl device install app --device "$DEVICE" "$APP"
