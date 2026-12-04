SUMMARY = "Media downloader used for YouTube Music"
LICENSE = "Unlicense"
LIC_FILES_CHKSUM = "file://${COMMON_LICENSE_DIR}/Unlicense;md5=7246f848faa4e9c9fc0ea91122d6e680"

# The published wheel is pure Python: it only needs unpacking into place.
SRC_URI = "https://files.pythonhosted.org/packages/30/1e/f4bf64ca733135e609696c6df77a6c22c6d4909b6e293e4563ae51ea335c/yt_dlp-2026.11.23-py3-none-any.whl;downloadfilename=${BPN}-${PV}.zip;subdir=wheel"
SRC_URI[sha256sum] = "e9188e0c559905f7ee05acc1ba0b6fb3f310e7565bf6dea5f62b5300e0775e35"

S = "${UNPACKDIR}/wheel"

inherit python3-dir allarch

do_configure[noexec] = "1"
do_compile[noexec] = "1"

do_install() {
    install -d ${D}${PYTHON_SITEPACKAGES_DIR}
    cp -r --no-preserve=ownership ${S}/yt_dlp* ${D}${PYTHON_SITEPACKAGES_DIR}/
    install -d ${D}${bindir} ${D}${sysconfdir}
    printf '#!/bin/sh\nexec python3 -m yt_dlp "$@"\n' > ${D}${bindir}/yt-dlp
    chmod 0755 ${D}${bindir}/yt-dlp
    # yt-dlp only looks for deno unless told; the image has Node.js.
    echo "--js-runtimes node" > ${D}${sysconfdir}/yt-dlp.conf
}

RDEPENDS:${PN} = "python3 yt-dlp-ejs nodejs"

FILES:${PN} += "${PYTHON_SITEPACKAGES_DIR}"
