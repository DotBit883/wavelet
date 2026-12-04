# Wavelet

## What is Wavelet?

Wavelet is a touchscreen music player — for the Raspberry Pi, built in Rust with Slint.

## Deployment

| I want to... | Do this...|
|---|---|
| Try the UI on a PC, without building an image | `cargo run -p wavelet` |
| Build and flash the image | [os/README.md](os/README.md) |

## Repository layout

| Path | What it holds |
|---|---|
| `hmi/` | The head unit UI (Slint), plus its desktop simulator |
| `os/` | The AGL build |
| `apps/` | What the head unit provides: music services, radio and settings |
| `CAD/` | LCD design as STL exports. Designed for [Hosyond 5 Inch Touchscreen](https://www.amazon.com/dp/B0CXTFN8K9) and [Amplifier Audio Module](https://www.amazon.com/dp/B07CZZ95B9) |
| `PENPOT/` | The UI design mockups the HMI is built from |

## Disclaimer

The code here was written by AI.
