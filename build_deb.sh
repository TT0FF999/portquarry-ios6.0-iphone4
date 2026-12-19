#!/bin/bash
set -e
BUILD_DIR="build_deb"
rm -rf "$BUILD_DIR"
mkdir -p "$BUILD_DIR/DEBIAN"
mkdir -p "$BUILD_DIR/usr/bin"

cp debian/control "$BUILD_DIR/DEBIAN/control"
cp bin/portquarry "$BUILD_DIR/usr/bin/portquarry"
chmod 755 "$BUILD_DIR/usr/bin/portquarry"
chmod 755 "$BUILD_DIR/DEBIAN"/* || true

dpkg-deb -Zgzip --build "$BUILD_DIR" portquarry-ios6.0-iphone4_1.0.0-1_iphoneos-arm.deb
rm -rf "$BUILD_DIR"
echo "Successfully built portquarry-ios6.0-iphone4_1.0.0-1_iphoneos-arm.deb"
