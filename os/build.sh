#!/usr/bin/env bash
# Builds the Wavelet image for a Raspberry Pi on Automotive Grade Linux.
#
#   os/build.sh [raspberrypi4|raspberrypi5]
#
# Needs a Linux host that the Yocto Project supports, `repo`, about 150 GB of
# free disk and several hours the first time. What is built is the last commit
# on WAVELET_BRANCH (default: the current branch), not uncommitted changes.
set -eo pipefail

machine=${1:-raspberrypi4}
case $machine in
    raspberrypi4 | raspberrypi5) ;;
    *) echo "usage: $0 [raspberrypi4|raspberrypi5]" >&2; exit 2 ;;
esac

os_dir=$(cd "$(dirname "$0")" && pwd)
repo_root=$(dirname "$os_dir")
agl=${AGL_DIR:-$HOME/agl-vimba}
tag=${AGL_TAG:-vimba_22.0.1}
branch=${WAVELET_BRANCH:-$(git -C "$repo_root" symbolic-ref --short HEAD)}

# SSH access for debugging: root can log in with this key. "none" turns it off.
ssh_key=${WAVELET_SSH_KEY:-$HOME/.ssh/id_ed25519.pub}
if [ "$ssh_key" = none ]; then
    ssh_key=
elif [ ! -f "$ssh_key" ]; then
    echo "No public key at $ssh_key. Set WAVELET_SSH_KEY to one, or to 'none'." >&2
    exit 1
else
    ssh_key=$(realpath "$ssh_key")
fi

command -v repo >/dev/null || { echo "Install Google's 'repo' tool first." >&2; exit 1; }
if [ -n "$(git -C "$repo_root" status --porcelain)" ]; then
    echo "Note: uncommitted changes will NOT be in the image." >&2
fi

mkdir -p "$agl"
cd "$agl"
if [ ! -d .repo ]; then
    repo init -m "$tag.xml" -b vimba -u https://gerrit.automotivelinux.org/gerrit/AGL/AGL-repo
fi
repo sync

# aglsetup.sh changes into the build folder.
source meta-agl/scripts/aglsetup.sh -m "$machine" -b "build-$machine"

for layer in \
    "$agl/external/meta-openembedded/meta-python" \
    "$agl/external/meta-openembedded/meta-networking" \
    "$agl/external/meta-openembedded/meta-multimedia" \
    "$os_dir/meta-wavelet"; do
    grep -qF "$(basename "$layer")" <(bitbake-layers show-layers) || bitbake-layers add-layer "$layer"
done

cat > conf/wavelet.conf <<EOF
WAVELET_SRC = "$repo_root"
WAVELET_BRANCH = "$branch"
WAVELET_SSH_KEY = "$ssh_key"
VIRTUAL-RUNTIME_net_manager = "networkmanager"
DISTRO_FEATURES:append = " polkit wifi"
# Hosyond 5" DSI touchscreen (800x480): driven like the official 7" display.
RPI_EXTRA_CONFIG:append = "\\ndtoverlay=vc4-kms-dsi-7inch\\n"
# InnoMaker TAS5713 amplifier HAT: the same circuit as the HiFiBerry Amp.
RPI_EXTRA_CONFIG:append = "dtoverlay=hifiberry-amp\\n"
# Nothing but the boot screen while starting: no rainbow square, logo, kernel
# messages, service status or cursor. Kernel messages go to an unseen console.
DISABLE_SPLASH = "1"
DISABLE_RPI_BOOT_LOGO = "1"
CMDLINE:append = " console=tty3 quiet splash loglevel=0 vt.global_cursor_default=0 systemd.show_status=false rd.systemd.show_status=false udev.log_level=3 plymouth.ignore-serial-consoles"
# No login prompt over the boot screen. Plymouth's own quit services would take
# the picture away early; agl-compositor.service dismisses it instead.
CMDLINE:append = " systemd.mask=getty@tty1.service systemd.mask=plymouth-quit.service systemd.mask=plymouth-quit-wait.service"
# ffmpeg is under licence terms that must be accepted explicitly.
LICENSE_FLAGS_ACCEPTED:append = " commercial"
EOF
grep -qF 'require conf/wavelet.conf' conf/local.conf || echo 'require conf/wavelet.conf' >> conf/local.conf

bitbake wavelet-image

# The folder is named after MACHINE, which can differ from the argument
# (raspberrypi4 builds raspberrypi4-64), so ask bitbake.
images=$(bitbake-getvar --value -r wavelet-image DEPLOY_DIR_IMAGE | tail -n 1)
echo
echo "Image:"
ls "$images"/wavelet-image*.rootfs.wic.zst
