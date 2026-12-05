# Wavelet OS

An [Automotive Grade Linux](https://www.automotivelinux.org/) image (Vibrant
Vimba) that boots a Raspberry Pi straight into Wavelet.

**Status: not yet built.** The layer was written against the AGL sources but no
image has been built or booted from it. Expect to fix things on the first try.

## Build

On a Linux distribution the Yocto Project supports (Ubuntu is a safe choice,
also inside a container), with `repo`, about 150 GB free and a few hours:

    os/build.sh raspberrypi4        # or raspberrypi5

Only committed changes are built. AGL is fetched into `~/agl-vimba`
(`AGL_DIR` changes that).

## Flash

Find the card's device with `lsblk`. **Writing erases that device**, so check
it twice. With the image path the build printed:

    sudo bmaptool copy <image>.wic.zst /dev/sdX

## What is in it

| Path | What it does |
|---|---|
| `boot-screen/` | The boot screen's symbol |
| `build.sh` | Fetches AGL, adds the layer and builds `wavelet-image` |
| `update-crates.py` | Regenerates the Rust crate list; run it when `Cargo.lock` changes |
| `meta-wavelet/recipes-wavelet/wavelet/` | Wavelet, its service and permissions |
| `meta-wavelet/recipes-wavelet/yt-dlp/` | `yt-dlp`, for YouTube Music |
| `meta-wavelet/recipes-wavelet/wavelet-shell/` | The small shell AGL's compositor needs before it shows Wavelet |
| `meta-wavelet/recipes-wavelet/images/` | The image |
| `meta-wavelet/recipes-graphics/` | Shows Wavelet at start, in landscape |

## Hardware

Set up for the [Hosyond 5 inch touchscreen](https://www.amazon.com/dp/B0CXTFN8K9),
taken to be an 800x480 DSI panel with capacitive touch that works with the
official 7" display's overlay (`vc4-kms-dsi-7inch`). On a Pi 5, connect it to
the DSI1 port (the overlay's default).

Sound goes through the
[InnoMaker TAS5713 amplifier HAT](https://www.amazon.com/dp/B07CZZ95B9)
(`dtoverlay=hifiberry-amp`), on a Pi 4 or 5. Its hardware level is set to
-10 dB each time Wavelet starts; change that in
`meta-wavelet/recipes-wavelet/wavelet/files/wavelet.service`.

**Power:** follow the amplifier's manual for its supply voltage and how the Pi
is powered alongside it, before connecting anything. Connect speakers directly
to its outputs, never to ground or to each other.

## Likely to need attention

- No sound: run `aplay -l` and check that `sndrpihifiberry` is listed.
- If the screen stays black or touch is mirrored, check the overlay line in
  `build.sh` (it ends up in `config.txt` on the boot partition, where it can be
  edited without rebuilding).

## Boot screen

Plymouth shows the symbol centred on black while the system starts, and
`wavelet-shell` keeps it up until Wavelet appears. The picture is
`boot-screen/symbol.png`, drawn at its own size (it is not resized). Replace it
and rebuild to change it.

To see boot messages again, remove `quiet splash` and `console=tty3` from
`cmdline.txt` on the card's boot partition.

## SSH from the settings

**Settings → Remote Control → SSH** is off until you turn it on and set a
password. Log in as `wavelet` with the command shown there. That user can read
logs (`journalctl -b -u wavelet`) and network status, and cannot become root.

## Debugging over SSH

The image accepts `root` over SSH with the key in `~/.ssh/id_ed25519.pub` of the
computer that built it (`WAVELET_SSH_KEY` picks another). `root` has no password
login. Connect the Pi by Ethernet, then:

    ssh root@raspberrypi4-64.local
    systemctl status agl-compositor wavelet-shell wavelet
    journalctl -b -u agl-compositor -u wavelet-shell -u wavelet

**Before giving the device to anyone, build with `WAVELET_SSH_KEY=none`.**
