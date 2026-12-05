SUMMARY = "Touchscreen music player"
LICENSE = "MIT"
LIC_FILES_CHKSUM = "file://LICENSE;md5=${WAVELET_LICENSE_MD5}"
WAVELET_LICENSE_MD5 = "aaa3ac55e3b0e9e940bbf23bbfe0fa0f"

inherit cargo pkgconfig systemd

# Builds what is committed on WAVELET_BRANCH of the local checkout.
SRC_URI = " \
    git://${WAVELET_SRC};protocol=file;${WAVELET_REF} \
    file://wavelet.service \
    file://50-wavelet.rules \
    file://90-wavelet-backlight.rules \
"
# os/deploy.sh points this at a commit that is on no branch.
WAVELET_REF ?= "branch=${WAVELET_BRANCH}"
SRCREV = "${AUTOREV}"

# Shown as the software version.
WAVELET_VERSION ?= "unknown"
export WAVELET_VERSION
PV = "0.1.0+git"

require wavelet-crates.inc

DEPENDS = "alsa-lib fontconfig wayland libxkbcommon xz cmake-native"

# Loaded when the program runs, so not found by the packager.
RDEPENDS:${PN} = "agl-users libxkbcommon wayland fontconfig tzdata ca-certificates"

do_install:append() {
    install -D -m 0644 ${UNPACKDIR}/wavelet.service ${D}${systemd_system_unitdir}/wavelet.service
    install -D -m 0644 ${UNPACKDIR}/50-wavelet.rules ${D}${datadir}/polkit-1/rules.d/50-wavelet.rules
    install -D -m 0644 ${UNPACKDIR}/90-wavelet-backlight.rules ${D}${nonarch_base_libdir}/udev/rules.d/90-wavelet-backlight.rules
}

SYSTEMD_SERVICE:${PN} = "wavelet.service"

FILES:${PN} += "${datadir}/polkit-1 ${nonarch_base_libdir}/udev"
