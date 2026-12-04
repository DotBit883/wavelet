SUMMARY = "JavaScript challenge solver for yt-dlp"
LICENSE = "Unlicense & MIT & ISC"
LIC_FILES_CHKSUM = "file://${COMMON_LICENSE_DIR}/MIT;md5=0835ade698e0bcf8506ecda2f7b4f302"

# The published wheel is pure Python: it only needs unpacking into place.
SRC_URI = "https://files.pythonhosted.org/packages/e3/bd/520769863744b669440a924271a6159ddd82ad5ae26b4ac4d4b69e9f8d44/yt_dlp_ejs-0.8.0-py3-none-any.whl;downloadfilename=${BPN}-${PV}.zip;subdir=wheel"
SRC_URI[sha256sum] = "79300e5fca7f937a1eeede11f0456862c1b41107ce1d726871e0207424f4bdb4"

S = "${UNPACKDIR}/wheel"

inherit python3-dir allarch

do_configure[noexec] = "1"
do_compile[noexec] = "1"

do_install() {
    install -d ${D}${PYTHON_SITEPACKAGES_DIR}
    cp -r --no-preserve=ownership ${S}/yt_dlp_ejs* ${D}${PYTHON_SITEPACKAGES_DIR}/
}

RDEPENDS:${PN} = "python3"

FILES:${PN} += "${PYTHON_SITEPACKAGES_DIR}"
