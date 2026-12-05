SUMMARY = "AGL with agl-compositor, running Wavelet"
LICENSE = "MIT"

require recipes-platform/images/agl-image-compositor.bb

IMAGE_INSTALL += " \
    wavelet wavelet-shell wavelet-ssh plymouth \
    networkmanager networkmanager-nmcli networkmanager-wifi wpa-supplicant \
    yt-dlp ffmpeg nodejs \
    alsa-utils alsa-utils-amixer avahi-daemon polkit \
"

# The SSH server, off until turned on in Wavelet's settings.
IMAGE_FEATURES += "ssh-server-openssh"
