SUMMARY = "Minimal shell client for agl-compositor libpng"
LICENSE = "MIT"
LIC_FILES_CHKSUM = "file://${COMMON_LICENSE_DIR}/MIT;md5=0835ade698e0bcf8506ecda2f7b4f302"

FILESEXTRAPATHS:prepend := "${THISDIR}/../../../boot-screen:"

SRC_URI = "file://wavelet-shell.c file://wavelet-shell.service \
    file://symbol.png file://10-boot-screen.conf"

S = "${UNPACKDIR}"

inherit pkgconfig systemd

DEPENDS = "wayland wayland-native wayland-protocols agl-compositor"

do_compile() {
    for xml in ${STAGING_DATADIR}/agl-compositor/protocols/agl-shell.xml \
               ${STAGING_DATADIR}/wayland-protocols/stable/xdg-shell/xdg-shell.xml; do
        name=$(basename $xml .xml)
        wayland-scanner client-header $xml ${B}/$name-client-protocol.h
        wayland-scanner private-code $xml ${B}/$name-protocol.c
    done
    ${CC} ${CFLAGS} ${LDFLAGS} -Wall -I${B} -o ${B}/wavelet-shell \
        ${S}/wavelet-shell.c ${B}/agl-shell-protocol.c ${B}/xdg-shell-protocol.c \
        $(pkg-config --cflags --libs wayland-client libpng)
}

do_install() {
    install -D -m 0755 ${B}/wavelet-shell ${D}${bindir}/wavelet-shell
    install -D -m 0644 ${S}/wavelet-shell.service ${D}${systemd_system_unitdir}/wavelet-shell.service
    install -D -m 0644 ${S}/symbol.png ${D}${datadir}/wavelet-shell/symbol.png
    install -D -m 0644 ${S}/10-boot-screen.conf \
        ${D}${systemd_system_unitdir}/agl-compositor.service.d/10-boot-screen.conf
}

RDEPENDS:${PN} = "agl-users"
SYSTEMD_SERVICE:${PN} = "wavelet-shell.service"
FILES:${PN} += "${systemd_system_unitdir}/agl-compositor.service.d ${datadir}/wavelet-shell"
