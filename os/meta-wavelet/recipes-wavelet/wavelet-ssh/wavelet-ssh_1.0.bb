SUMMARY = "SSH access that is turned on from Wavelet's settings"
LICENSE = "MIT"
LIC_FILES_CHKSUM = "file://${COMMON_LICENSE_DIR}/MIT;md5=0835ade698e0bcf8506ecda2f7b4f302"

SRC_URI = "file://wavelet-ssh file://wavelet-ssh.socket file://wavelet-ssh@.service \
    file://sshd-socket.conf file://10-wavelet.conf"

S = "${UNPACKDIR}"

inherit systemd useradd

# The systemd-journal group is created by systemd, so it must come first.
DEPENDS = "systemd"

# Starts with a locked password. It may read the system's logs, nothing more.
USERADD_PACKAGES = "${PN}"
USERADD_PARAM:${PN} = "--create-home --shell /bin/sh --groups systemd-journal wavelet"

do_install() {
    install -D -m 0755 ${S}/wavelet-ssh ${D}${libexecdir}/wavelet-ssh
    install -D -m 0644 ${S}/wavelet-ssh.socket ${D}${systemd_system_unitdir}/wavelet-ssh.socket
    install -D -m 0644 ${S}/wavelet-ssh@.service ${D}${systemd_system_unitdir}/wavelet-ssh@.service
    install -D -m 0644 ${S}/sshd-socket.conf \
        ${D}${systemd_system_unitdir}/sshd.socket.d/10-wavelet.conf
    install -D -m 0644 ${S}/10-wavelet.conf ${D}${sysconfdir}/ssh/sshd_config.d/10-wavelet.conf
}

RDEPENDS:${PN} = "openssh-sshd shadow procps"
SYSTEMD_SERVICE:${PN} = "wavelet-ssh.socket"
FILES:${PN} += "${libexecdir} ${systemd_system_unitdir}"
