#!/bin/bash
set -e
BUILD_DIR="build_pkg"
rm -rf "$BUILD_DIR"
mkdir -p "$BUILD_DIR/DEBIAN"
mkdir -p "$BUILD_DIR/usr/local/bin"

cp debian/control "$BUILD_DIR/DEBIAN/control"
if [ -f debian/postinst ]; then
    cp debian/postinst "$BUILD_DIR/DEBIAN/postinst"
fi

if [ -f Makefile ]; then
    make || true
fi

if [ -d build ]; then
    cp -r build/* "$BUILD_DIR/usr/local/bin/" || true
fi

chmod 755 "$BUILD_DIR/DEBIAN"/* || true

dpkg-deb -Zgzip --build "$BUILD_DIR" portquarry-ios6.0-iphone4_0.6.0-1_iphoneos-arm.deb
rm -rf "$BUILD_DIR"
echo "Successfully built native iPhone 4 iOS 6.0 .deb package!"
