#!/usr/bin/env bash
# Collects a release's files for one board after os/build.sh has built it:
# the SD card image, and the program with its signed description for updates.
#
#   WAVELET_SIGNING_KEY_FILE=key.pem os/release-assets.sh raspberrypi5 <folder>
set -eo pipefail

board=${1:?board}
out=$(realpath -m "${2:?output folder}")
key=$(realpath "${WAVELET_SIGNING_KEY_FILE:?the private signing key}")
agl=${AGL_DIR:-$HOME/agl-vimba}
mkdir -p "$out"

cd "$agl"
source "build-$board/agl-init-build-env" >/dev/null
value() { bitbake-getvar -q -r "$1" --value "$2" | tail -n 1; }
machine=$(value wavelet-image MACHINE)
images=$(value wavelet-image DEPLOY_DIR_IMAGE)
program=$(value wavelet PKGDEST)/wavelet/usr/bin/wavelet
version=$(value wavelet WAVELET_VERSION)

cp -L "$images/wavelet-image-$machine.rootfs.wic.zst" "$out/wavelet-$version-$machine.wic.zst"
cp -L "$images/wavelet-image-$machine.rootfs.wic.bmap" "$out/wavelet-$version-$machine.wic.bmap"
cp "$program" "$out/wavelet-$machine"
printf 'version %s\nmachine %s\nsha256 %s\n' "$version" "$machine" \
    "$(sha256sum "$out/wavelet-$machine" | cut -d' ' -f1)" > "$out/wavelet-$machine.manifest"
openssl pkeyutl -sign -inkey "$key" -rawin -in "$out/wavelet-$machine.manifest" \
    -out "$out/wavelet-$machine.manifest.sig"
