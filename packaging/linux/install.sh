#!/bin/sh
# Install NimbleClips system-wide. The desktop entry is what lets the desktop portal
# give NimbleClips global hotkeys on Wayland.
#   sudo sh install.sh              install
#   sudo sh install.sh --uninstall  remove
set -eu

PREFIX="${PREFIX:-/usr/local}"
APP_ID=io.github.nimblebrisk.nimbleclips
here=$(cd "$(dirname "$0")" && pwd)

if [ "${1:-}" = "--uninstall" ]; then
    rm -f "$PREFIX/bin/nimbleclips" "$PREFIX/share/applications/$APP_ID.desktop"
    echo "NimbleClips removed from $PREFIX"
    exit 0
fi

# Release archive: binary next to this script. Source checkout: the release build.
for bin in "$here/nimbleclips" "$here/../../target/release/nimbleclips"; do
    if [ -f "$bin" ]; then
        install -Dm755 "$bin" "$PREFIX/bin/nimbleclips"
        install -Dm644 "$here/$APP_ID.desktop" "$PREFIX/share/applications/$APP_ID.desktop"
        echo "NimbleClips installed to $PREFIX"
        exit 0
    fi
done
echo "nimbleclips binary not found; build it first with: cargo build --release" >&2
exit 1
