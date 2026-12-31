#!/bin/sh
# Builds dist/comet-zero-VERSION-ARCH.tar.gz and, where dpkg exists, a .deb.
# Run `cargo build --release -p comet-zero` first.
set -eu
cd "$(dirname "$0")/../.."
target="${CARGO_TARGET_DIR:-target}"
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
arch=$(uname -m)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir -p dist

name="comet-zero-$version-$arch"
mkdir "$work/$name"
strip -o "$work/$name/comet-zero" "$target/release/comet-zero"
cp packaging/linux/comet-zero.desktop packaging/linux/install.sh README.md LICENSE "$work/$name/"
cp vendor/ffmpeg/COPYING.LGPLv2.1 "$work/$name/LICENSE.ffmpeg"
cp packaging/icon-256.png "$work/$name/comet-zero.png"
chmod 755 "$work/$name/install.sh"
tar -C "$work" -czf "dist/$name.tar.gz" "$name"
echo "dist/$name.tar.gz"

command -v dpkg-deb >/dev/null || exit 0
root="$work/deb"
install -Dm755 "$work/$name/comet-zero" "$root/usr/bin/comet-zero"
install -Dm644 packaging/linux/comet-zero.desktop "$root/usr/share/applications/comet-zero.desktop"
install -Dm644 packaging/icon-256.png "$root/usr/share/icons/hicolor/256x256/apps/comet-zero.png"
install -Dm644 packaging/comet-zero.svg "$root/usr/share/icons/hicolor/scalable/apps/comet-zero.svg"
install -Dm644 LICENSE "$root/usr/share/doc/comet-zero/copyright"
install -Dm644 vendor/ffmpeg/COPYING.LGPLv2.1 "$root/usr/share/doc/comet-zero/copyright.ffmpeg"

# Asks the packages on this machine which of them the program links to. The
# window libraries are loaded while it runs, so they are listed by hand.
mkdir -p "$work/shlibs/debian"
printf 'Source: comet-zero\n\nPackage: comet-zero\nArchitecture: any\n' > "$work/shlibs/debian/control"
linked=$(cd "$work/shlibs" && dpkg-shlibdeps -O "$root/usr/bin/comet-zero" 2>/dev/null |
    sed -n 's/^shlibs:Depends=//p')
mkdir "$root/DEBIAN"
cat > "$root/DEBIAN/control" <<CONTROL
Package: comet-zero
Version: $version
Architecture: $(dpkg --print-architecture)
Maintainer: Comet Zero contributors <noreply@example.com>
Section: web
Priority: optional
Provides: www-browser
Installed-Size: $(du -sk "$root/usr" | cut -f1)
Depends: ${linked:+$linked, }libegl1, libgl1, libx11-6, libx11-xcb1, libxcursor1, libxi6, libxkbcommon0, libxkbcommon-x11-0, libwayland-client0, libwayland-egl1
Recommends: xdg-desktop-portal, fonts-noto-cjk
Description: Calm, private, keyboard-first web browser
 Blocks ads and trackers, groups tabs in a tree with separate cookies per
 workspace, and finds pages by anything they said. Built on Servo.
CONTROL
deb="dist/comet-zero_${version}_$(dpkg --print-architecture).deb"
dpkg-deb --root-owner-group --build "$root" "$deb" >/dev/null
echo "$deb"
