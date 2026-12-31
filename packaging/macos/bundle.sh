#!/bin/sh
# Builds dist/Comet Zero.app and a .dmg. Run on a Mac, after
# `cargo build --release -p comet-zero`.
#
# The result is not notarised, so it is meant for the Mac that built it.
set -eu
cd "$(dirname "$0")/../.."
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
app="dist/Comet Zero.app"
rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp "${CARGO_TARGET_DIR:-target}/release/comet-zero" "$app/Contents/MacOS/"
sed "s/VERSION/$version/" packaging/macos/Info.plist > "$app/Contents/Info.plist"
icons=$(mktemp -d)/comet.iconset
mkdir "$icons"
for size in 16 32 128 256 512; do
    sips -z $size $size packaging/icon-1024.png --out "$icons/icon_${size}x${size}.png" >/dev/null
    double=$((size * 2))
    sips -z $double $double packaging/icon-1024.png --out "$icons/icon_${size}x${size}@2x.png" >/dev/null
done
iconutil -c icns "$icons" -o "$app/Contents/Resources/comet-zero.icns"
cp LICENSE "$app/Contents/Resources/LICENSE.txt"
cp vendor/ffmpeg/COPYING.LGPLv2.1 "$app/Contents/Resources/LICENSE-FFmpeg.txt"
# Apple Silicon only runs signed code. "-" signs for this Mac, without an identity.
codesign --force --sign - "$app"
hdiutil create -volname "Comet Zero" -srcfolder "$app" -ov -format UDZO "dist/comet-zero-$version.dmg"
