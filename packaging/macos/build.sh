#!/bin/sh
# Builds Comet Zero on a Mac and opens it. Tried on Apple silicon only.
#
# Changes nothing outside this folder except Cargo's own download cache.
set -eu
cd "$(dirname "$0")/../.."
[ "$(uname -s)" = Darwin ] || { echo "This script is for macOS."; exit 1; }
missing=
xcode-select -p >/dev/null 2>&1 || missing="$missing
  Apple's command line tools:  xcode-select --install"
command -v cargo >/dev/null 2>&1 || { [ ! -f "$HOME/.cargo/env" ] || . "$HOME/.cargo/env"; }
command -v cargo >/dev/null 2>&1 || missing="$missing
  Rust:                        see https://rustup.rs"
command -v cmake >/dev/null 2>&1 || missing="$missing
  CMake:                       brew install cmake   (or see https://cmake.org/download)"
# Servo's build needs a newer Python than the one that comes with macOS. It
# prefers uv, which fetches a suitable one by itself.
command -v uv >/dev/null 2>&1 ||
    python3 -c 'import sys; sys.exit(sys.version_info < (3, 11))' >/dev/null 2>&1 || missing="$missing
  Python 3.11 or newer:        brew install uv      (or see https://docs.astral.sh/uv)"
if [ -n "$missing" ]; then
    echo "Install these first, then run this script again:$missing"
    exit 1
fi
# Otherwise uv settles for the old Python that comes with macOS.
export UV_PYTHON="${UV_PYTHON:-3.13}"
mkdir -p dist
echo "Building. The first time takes a while; the log is in dist/build.log."
if ! cargo build --release --locked -p comet-zero > dist/build.log 2>&1; then
    tail -n 40 dist/build.log
    echo "The build failed. The full log is in dist/build.log."
    exit 1
fi
packaging/macos/bundle.sh
echo "Done: dist/Comet Zero.app. Drag it into Applications to keep it."
open "dist/Comet Zero.app"
