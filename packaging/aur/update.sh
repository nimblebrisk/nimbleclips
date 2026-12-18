#!/bin/sh
# Point the AUR package at a published release:  sh packaging/aur/update.sh 0.7.0
set -eu
cd "$(dirname "$0")"
version=${1:?usage: update.sh VERSION}
url=https://github.com/nimblebrisk/nimbleclips/releases/download/v$version/nimbleclips-linux-x86_64.tar.gz
tmp=$(mktemp)
trap 'rm -f "$tmp"' EXIT
curl -sSfL -o "$tmp" "$url"
sum=$(sha256sum "$tmp" | cut -d' ' -f1)
sed -i "s/^pkgver=.*/pkgver=$version/; s/^pkgrel=.*/pkgrel=1/; s/^sha256sums=.*/sha256sums=('$sum')/" PKGBUILD
makepkg --printsrcinfo > .SRCINFO
echo "PKGBUILD and .SRCINFO now point at $version"
