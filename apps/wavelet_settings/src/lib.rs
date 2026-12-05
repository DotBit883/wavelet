mod network;
mod pages;
mod ssh;
mod system;

use slint::{ComponentHandle, Image};
use wavelet_config::{Preset, Settings, Theme, settings, update};
use wavelet_ui::{HomeStyle, MainWindow, Preferences};
use wavelet_core::app::{App, CardStyle, rgb, svg_icon};

#[derive(Default)]
pub struct SettingsApp;

impl App for SettingsApp {
    fn id(&self) -> &'static str {
        "settings"
    }

    fn icon(&self) -> Image {
        svg_icon(include_bytes!("../assets/icon.svg"))
    }

    fn title(&self) -> String {
        "Settings".to_owned()
    }

    fn card_style(&self) -> CardStyle {
        CardStyle::gradient(180.0, rgb(0xA6A8B0), rgb(0x55575F), rgb(0xFFFFFF)).with_icon_size(93.0)
    }

    fn attach(&self, ui: &MainWindow) {
        // The player, so that tone and volume limit reach it.
        wavelet_music::install(ui);
        show(ui, &settings());
        wire(ui);
        pages::wire(ui);
    }
}

/// Slider range for bass and treble, in decibels either way.
const TONE_RANGE: f32 = 12.0;
const PRESETS: [Preset; 3] = [Preset::Flat, Preset::BassBoost, Preset::Vocal];

/// Puts the settings on the screens.
pub(crate) fn show(ui: &MainWindow, settings: &Settings) {
    let preferences = ui.global::<Preferences>();
    preferences.set_brightness(settings.brightness);
    preferences.set_screensaver_label(after(settings.screensaver_minutes).into());
    preferences.set_screen_off_label(after(settings.screen_off_minutes).into());
    preferences.set_preset(PRESETS.iter().position(|p| *p == settings.preset).map_or(-1, |i| i as i32));
    preferences.set_bass(settings.bass / TONE_RANGE);
    preferences.set_treble(settings.treble / TONE_RANGE);
    preferences.set_max_volume(settings.max_volume);

    ui.global::<HomeStyle>().set_dark(settings.theme == Theme::Dark);
}

/// "After 5 min" or "Never".
fn after(minutes: u32) -> String {
    match minutes {
        0 => "Never".into(),
        minutes => format!("After {minutes} min"),
    }
}

fn wire(ui: &MainWindow) {
    let preferences = ui.global::<Preferences>();

    // Saves a change, shows it, and passes it to the player.
    macro_rules! on {
        ($register:ident, |$settings:ident $(, $arg:ident)*| $change:expr) => {{
            let ui = ui.as_weak();
            preferences.$register(move |$($arg),*| {
                let Some(ui) = ui.upgrade() else { return };
                let new = update(|$settings| $change);
                show(&ui, &new);
                wavelet_music::apply_sound_settings();
            });
        }};
    }

    on!(on_choose_theme, |s, dark| s.theme = if dark { Theme::Dark } else { Theme::Light });
    on!(on_brightness_changed, |s, value| s.brightness = value.clamp(0.1, 1.0));
    on!(on_bass_changed, |s, value| {
        s.bass = value * TONE_RANGE;
        s.preset = Preset::Custom;
    });
    on!(on_treble_changed, |s, value| {
        s.treble = value * TONE_RANGE;
        s.preset = Preset::Custom;
    });
    on!(on_max_volume_changed, |s, value| s.max_volume = value.clamp(0.1, 1.0));
    on!(on_choose_preset, |s, index| {
        if let Some(preset) = PRESETS.get(index as usize) {
            s.preset = *preset;
            (s.bass, s.treble) = preset.tone().unwrap_or((s.bass, s.treble));
        }
    });
}
