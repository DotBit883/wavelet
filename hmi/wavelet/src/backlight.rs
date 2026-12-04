//! The panel's backlight (Linux sysfs), such as the Raspberry Pi touch display.

use std::{fs, path::PathBuf};

pub struct Backlight {
    /// `None` when there is no backlight, or it may not be written.
    device: Option<(PathBuf, u32)>,
    last: Option<u32>,
}

impl Backlight {
    pub fn find() -> Self {
        let device = fs::read_dir("/sys/class/backlight").ok().and_then(|entries| {
            entries.flatten().find_map(|entry| {
                let folder = entry.path();
                let max: u32 = fs::read_to_string(folder.join("max_brightness")).ok()?.trim().parse().ok()?;
                let brightness = folder.join("brightness");
                fs::OpenOptions::new().write(true).open(&brightness).ok()?;
                Some((brightness, max))
            })
        });
        Self { device, last: None }
    }

    /// `level` is 0 (off) to 1. False when the caller has to dim by itself.
    pub fn set(&mut self, level: f32) -> bool {
        let Some((path, max)) = &self.device else { return false };
        let value = (level * *max as f32).round() as u32;
        if self.last != Some(value) {
            if fs::write(path, value.to_string()).is_err() {
                return false;
            }
            self.last = Some(value);
        }
        true
    }
}
