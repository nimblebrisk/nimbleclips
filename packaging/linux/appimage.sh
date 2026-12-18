#!/bin/sh
# Wrap the release binary in an AppImage: one file that runs on any distro.
#   sh packaging/linux/appimage.sh [binary] [output]
# The program only links against the C library, so nothing needs bundling.
# ffmpeg and gpu-screen-recorder still come from the system.
set -eu

here=$(cd "$(dirname "$0")" && pwd)
bin=${1:-$here/../../target/release/nimbleclips}
out=${2:-nimbleclips-x86_64.AppImage}
APP_ID=io.github.nimblebrisk.nimbleclips

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

# Pinned versions of the official tools, checked before they are run.
fetch() {
    curl -sSfL -o "$2" "$1"
    echo "$3  $2" | sha256sum -c - >/dev/null
}
fetch https://github.com/AppImage/appimagetool/releases/download/1.9.1/appimagetool-x86_64.AppImage \
    "$work/appimagetool" ed4ce84f0d9caff66f50bcca6ff6f35aae54ce8135408b3fa33abfc3cb384eb0
fetch https://github.com/AppImage/type2-runtime/releases/download/20251108/runtime-x86_64 \
    "$work/runtime" 2fca8b443c92510f1483a883f60061ad09b46b978b2631c807cd873a47ec260d
chmod +x "$work/appimagetool"

app=$work/NimbleClips.AppDir
install -Dm755 "$bin" "$app/usr/bin/nimbleclips"
ln -s usr/bin/nimbleclips "$app/AppRun"
install -Dm644 "$here/$APP_ID.desktop" "$app/$APP_ID.desktop"
install -Dm644 "$here/$APP_ID.desktop" "$app/usr/share/applications/$APP_ID.desktop"
install -Dm644 "$here/../../assets/icon.png" "$app/$APP_ID.png"
install -Dm644 "$here/../../assets/icon.png" "$app/usr/share/icons/hicolor/256x256/apps/$APP_ID.png"

# Extract-and-run: build machines and containers often lack FUSE.
ARCH=x86_64 APPIMAGE_EXTRACT_AND_RUN=1 "$work/appimagetool" --no-appstream \
    --runtime-file "$work/runtime" "$app" "$out"
