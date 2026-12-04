FILESEXTRAPATHS:prepend := "${THISDIR}/../../../boot-screen:${THISDIR}/files:"

SRC_URI += " \
    file://wavelet.plymouth file://wavelet.script file://plymouthd.conf \
    file://symbol.png \
"

# Needed to draw on the Raspberry Pi's screen; off by default on Arm.
PACKAGECONFIG:append = " drm"
# No initial ramdisk here, and its tool (dracut) is not in these layers.
PACKAGECONFIG:remove = "initrd"

do_install:append() {
    theme=${D}${datadir}/plymouth/themes/wavelet
    install -d $theme ${D}${sysconfdir}/plymouth
    install -m 0644 ${UNPACKDIR}/wavelet.plymouth ${UNPACKDIR}/wavelet.script \
        ${UNPACKDIR}/symbol.png $theme/
    install -m 0644 ${UNPACKDIR}/plymouthd.conf ${D}${sysconfdir}/plymouth/plymouthd.conf
}

FILES:${PN} += "${datadir}/plymouth/themes/wavelet"
