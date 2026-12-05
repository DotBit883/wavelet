SUMMARY = "AGL with agl-compositor, running Wavelet"
LICENSE = "MIT"

require recipes-platform/images/agl-image-compositor.bb

IMAGE_INSTALL += " \
    wavelet wavelet-shell wavelet-ssh plymouth \
    networkmanager networkmanager-nmcli networkmanager-wifi wpa-supplicant \
    yt-dlp ffmpeg nodejs \
    alsa-utils alsa-utils-amixer avahi-daemon polkit \
"

# SSH for debugging, only when build.sh is given a public key: root can then log
# in with that key, never with a password.
WAVELET_SSH_KEY ??= ""
IMAGE_FEATURES += "${@'ssh-server-openssh' if d.getVar('WAVELET_SSH_KEY') else ''}"

wavelet_ssh_key() {
    if [ -n "${WAVELET_SSH_KEY}" ]; then
        install -d -m 0700 ${IMAGE_ROOTFS}${ROOT_HOME}/.ssh
        install -m 0600 "${WAVELET_SSH_KEY}" ${IMAGE_ROOTFS}${ROOT_HOME}/.ssh/authorized_keys
    fi
}
ROOTFS_POSTPROCESS_COMMAND += "wavelet_ssh_key"
do_rootfs[file-checksums] += "${@d.getVar('WAVELET_SSH_KEY') + ':True' if d.getVar('WAVELET_SSH_KEY') else ''}"
