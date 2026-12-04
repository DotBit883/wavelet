//! Everything Wavelet remembers, as TOML files in the user's config folder
//! (`~/.config/wavelet/` on Linux; `WAVELET_CONFIG_DIR` overrides it).
//!
//! Files are replaced atomically (written to a temporary file, then renamed),
//! so a power cut leaves the old version or the new one, never half of one.
//! They are readable by their owner only: one of them holds a sign-in.

mod settings;
mod store;

pub use settings::{Preset, Settings, Theme, flush, reset, settings, update};
pub use store::{config_dir, load, remove, save};
