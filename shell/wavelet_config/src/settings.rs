//! The user's preferences, shared by the shell and the apps.

use std::sync::{
    Mutex, OnceLock,
    atomic::{AtomicBool, Ordering},
};

use serde::{Deserialize, Serialize};

const FILE: &str = "settings.toml";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Theme {
    /// ("automatic" was a choice in an earlier version.)
    #[default]
    #[serde(alias = "automatic")]
    Light,
    Dark,
}

/// The tone presets; `Custom` once a slider has been moved.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Preset {
    #[default]
    Flat,
    BassBoost,
    Vocal,
    Custom,
}

impl Preset {
    /// (bass, treble) in decibels; `None` for `Custom`.
    pub fn tone(self) -> Option<(f32, f32)> {
        match self {
            Preset::Flat => Some((0.0, 0.0)),
            Preset::BassBoost => Some((6.0, 0.0)),
            Preset::Vocal => Some((-3.0, 3.0)),
            Preset::Custom => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub theme: Theme,
    /// 0.1..1
    pub brightness: f32,
    /// Idle minutes before the screensaver; 0 = never.
    pub screensaver_minutes: u32,
    /// Idle minutes before the screen turns off; 0 = never.
    pub screen_off_minutes: u32,
    pub clock_24h: bool,
    /// Playback volume, 0..1, within `max_volume`.
    pub volume: f32,
    pub max_volume: f32,
    pub preset: Preset,
    /// Decibels, -12..12.
    pub bass: f32,
    pub treble: f32,
    /// IANA name such as "Europe/Paris"; empty follows the system.
    pub timezone: String,
    pub device_name: String,
    /// The MPD server for Home Assistant.
    pub remote_enabled: bool,
    pub remote_password_required: bool,
    pub remote_password: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            theme: Theme::Light,
            brightness: 1.0,
            screensaver_minutes: 5,
            screen_off_minutes: 30,
            clock_24h: false,
            volume: 1.0,
            max_volume: 1.0,
            preset: Preset::Flat,
            bass: 0.0,
            treble: 0.0,
            timezone: String::new(),
            device_name: "Wavelet".into(),
            remote_enabled: false,
            remote_password_required: false,
            remote_password: String::new(),
        }
    }
}

fn current() -> &'static Mutex<Settings> {
    static CURRENT: OnceLock<Mutex<Settings>> = OnceLock::new();
    CURRENT.get_or_init(|| Mutex::new(crate::load(FILE).unwrap_or_default()))
}

/// Changed since it was last written.
static DIRTY: AtomicBool = AtomicBool::new(false);

pub fn settings() -> Settings {
    current().lock().unwrap().clone()
}

/// Changes the settings. They reach the disk at the next [`flush`], so that
/// dragging a slider does not write the file on every step.
pub fn update(change: impl FnOnce(&mut Settings)) -> Settings {
    let mut settings = current().lock().unwrap();
    let before = settings.clone();
    change(&mut settings);
    if *settings != before {
        DIRTY.store(true, Ordering::SeqCst);
    }
    settings.clone()
}

/// Writes the settings if they changed. The shell calls this every second and
/// on exit.
pub fn flush() {
    if DIRTY.swap(false, Ordering::SeqCst) {
        if let Err(error) = crate::save(FILE, &settings()) {
            tracing::warn!("couldn't save the settings: {error}");
            DIRTY.store(true, Ordering::SeqCst);
        }
    }
}

/// Back to the defaults, written at the next [`flush`].
pub fn reset() {
    update(|settings| *settings = Settings::default());
}
