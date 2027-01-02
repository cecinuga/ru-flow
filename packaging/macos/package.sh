#!/bin/sh
# Makes dist/ruflow-<version>-macos.dmg: package.sh 0.1.0
# Runs on a Mac. Needs target/THIRD-PARTY-LICENSES.txt and the release builds for
# aarch64-apple-darwin and x86_64-apple-darwin.
set -eu
version=$1
cd "$(dirname "$0")/../.."
dmg="dist/ruflow-$version-macos.dmg"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

app="$work/image/ru-flow.app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources" dist
sed "s/@VERSION@/$version/" packaging/macos/Info.plist > "$app/Contents/Info.plist"
plutil -lint "$app/Contents/Info.plist"
cp LICENSE NOTICE target/THIRD-PARTY-LICENSES.txt "$app/Contents/Resources/"

# One file for both processors, macOS runs the half that fits.
lipo -create -output "$app/Contents/MacOS/ruflow" \
    target/aarch64-apple-darwin/release/ruflow target/x86_64-apple-darwin/release/ruflow
lipo "$app/Contents/MacOS/ruflow" -verify_arch arm64 x86_64

# "@2x" is for Retina screens, and has twice the pixels that its name says. 512x512@2x is left
# out: the biggest logo has 512 pixels, and macOS can enlarge that by itself.
icons="$work/ruflow.iconset"
mkdir "$icons"
for size in 16 32 128 256 512; do
    cp "assets/logo/png/icon-$size.png" "$icons/icon_${size}x$size.png"
done
for size in 16 32 128 256; do
    cp "assets/logo/png/icon-$((size * 2)).png" "$icons/icon_${size}x$size@2x.png"
done
iconutil --convert icns --output "$app/Contents/Resources/ruflow.icns" "$icons"

# Comes last, because the signature covers every file in the app. "-" is an ad-hoc signature: it
# names nobody, but Apple Silicon doesn't start a program without one.
codesign --force --sign - "$app"
codesign --verify --deep --strict --verbose=2 "$app"

ln -s /Applications "$work/image/Applications" # to drag the app onto
# On GitHub's machines this sometimes fails with "Resource busy", because macOS is still
# looking at the new disk. It works a moment later.
tries=1
until hdiutil create -volname ru-flow -srcfolder "$work/image" -fs HFS+ -ov "$dmg"; do
    [ "$tries" -lt 5 ] || exit 1
    tries=$((tries + 1))
    sleep 5
done
hdiutil verify "$dmg"
ls -l dist
