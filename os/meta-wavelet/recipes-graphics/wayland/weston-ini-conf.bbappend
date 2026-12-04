# Wavelet is the only program and there is no desktop shell to bring it to the
# front, so the compositor shows it as soon as it appears.
do_compile:append() {
    sed -i 's/^activate-by-default=false/activate-by-default=true/' ${WORKDIR}/weston.ini.*
}

# AGL's Raspberry Pi default configures rotated HDMI outputs. The DSI panel is
# already landscape (800x480) and needs no output section. (The :rpi override is
# needed to win over AGL's.)
WESTON_DISPLAYS:rpi = ""
