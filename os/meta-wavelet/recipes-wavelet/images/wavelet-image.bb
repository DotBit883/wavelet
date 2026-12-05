SUMMARY = "AGL with agl-compositor, running Wavelet"
LICENSE = "MIT"

require recipes-platform/images/agl-image-compositor.bb

IMAGE_INSTALL += " \
    wavelet wavelet-shell wavelet-ssh wavelet-update plymouth \
    networkmanager networkmanager-nmcli networkmanager-wifi wpa-supplicant \
    yt-dlp ffmpeg nodejs \
    alsa-utils alsa-utils-amixer avahi-daemon polkit \
    chrony ttf-dejavu-sans ttf-wqy-zenhei \
"

# The SSH server, off until turned on in Wavelet's settings.
IMAGE_FEATURES += "ssh-server-openssh"

# Why those last ones:
# - chrony sets the clock. AGL drops systemd's own time sync when NetworkManager
#   is used, and with an old clock every HTTPS connection fails.
# - Wavelet brings its own font, but crashes on a letter it lacks when the system
#   has no fonts to fall back on. wqy covers Chinese, Japanese and Korean.
