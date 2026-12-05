SUMMARY = "Updates Wavelet from its releases or from a developer's computer"
LICENSE = "MIT"
LIC_FILES_CHKSUM = "file://${COMMON_LICENSE_DIR}/MIT;md5=0835ade698e0bcf8506ecda2f7b4f302"

# The public half of the release signing key. Without it the device refuses
# updates from GitHub (deploying still works).
WAVELET_KEY = "${THISDIR}/../../../update-key.pub"

FILESEXTRAPATHS:prepend := "${THISDIR}/../../..:"
SRC_URI = "file://wavelet-update file://wavelet-update.socket file://wavelet-update@.service \
    file://wavelet-deploy.path file://wavelet-deploy.service \
    ${@'file://update-key.pub' if os.path.exists(d.getVar('WAVELET_KEY')) else ''}"

S = "${UNPACKDIR}"
PACKAGE_ARCH = "${MACHINE_ARCH}"
WAVELET_VERSION ?= "unknown"

inherit systemd

do_install() {
    install -D -m 0755 ${S}/wavelet-update ${D}${libexecdir}/wavelet-update
    for unit in wavelet-update.socket wavelet-update@.service wavelet-deploy.path wavelet-deploy.service; do
        install -D -m 0644 ${S}/$unit ${D}${systemd_system_unitdir}/$unit
    done
    install -d ${D}${datadir}/wavelet-update
    echo "${MACHINE}" > ${D}${datadir}/wavelet-update/machine
    echo "${WAVELET_VERSION}" > ${D}${datadir}/wavelet-update/version
    if [ -f ${S}/update-key.pub ]; then
        install -m 0644 ${S}/update-key.pub ${D}${datadir}/wavelet-update/key.pub
    fi
}

RDEPENDS:${PN} = "curl openssl-bin ca-certificates util-linux-flock coreutils"
SYSTEMD_SERVICE:${PN} = "wavelet-update.socket wavelet-deploy.path"
FILES:${PN} += "${libexecdir} ${systemd_system_unitdir} ${datadir}/wavelet-update"
