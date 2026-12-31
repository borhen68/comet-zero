#!/bin/sh
# Installs Comet Zero for the current user, or removes it with --uninstall.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
bin="$HOME/.local/bin"
share="${XDG_DATA_HOME:-$HOME/.local/share}"
if [ "${1:-}" = "--uninstall" ]; then
    rm -f "$bin/comet-zero" "$share/applications/comet-zero.desktop" \
        "$share/icons/hicolor/256x256/apps/comet-zero.png"
    echo "Removed Comet Zero. Your history and settings are still in $share/comet-zero"
    exit
fi
install -Dm755 "$here/comet-zero" "$bin/comet-zero"
install -Dm644 "$here/comet-zero.png" "$share/icons/hicolor/256x256/apps/comet-zero.png"
mkdir -p "$share/applications"
sed "s|^Exec=comet-zero|Exec=$bin/comet-zero|" "$here/comet-zero.desktop" \
    > "$share/applications/comet-zero.desktop"
echo "Installed. Start it from your applications, or run $bin/comet-zero"
