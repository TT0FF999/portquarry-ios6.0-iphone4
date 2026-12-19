#!/bin/bash
set -e
BUILD_DIR="build_deb"
rm -rf "$BUILD_DIR"
mkdir -p "$BUILD_DIR/DEBIAN"
mkdir -p "$BUILD_DIR/usr/bin"
mkdir -p "$BUILD_DIR/Applications/PortQuarry.app"

cp debian/control "$BUILD_DIR/DEBIAN/control"
if [ -f debian/postinst ]; then
    cp debian/postinst "$BUILD_DIR/DEBIAN/postinst"
    chmod 755 "$BUILD_DIR/DEBIAN/postinst"
fi

cp bin/portquarry "$BUILD_DIR/usr/bin/portquarry"
chmod 755 "$BUILD_DIR/usr/bin/portquarry"

cp -r Applications/PortQuarry.app/* "$BUILD_DIR/Applications/PortQuarry.app/"
chmod 755 "$BUILD_DIR/Applications/PortQuarry.app/PortQuarryLauncher"

dpkg-deb -Zgzip --build "$BUILD_DIR" portquarry-ios6.0-iphone4_1.0.0-1_iphoneos-arm.deb
rm -rf "$BUILD_DIR"
echo "Successfully built native app bundle .deb package!"
