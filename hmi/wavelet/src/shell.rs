use std::cell::Cell;
use std::time::{Duration, Instant};

use jiff::{Timestamp, ZonedDateTime, tz::TimeZone};
use wavelet_config::{Settings, Theme, settings};
use slint::{ComponentHandle, ModelRc, VecModel};
use wavelet_core::app::App;
use wavelet_ui::{AppEntry, Clock, HomeStyle, MainWindow, Screen, ScreensaverStyle};

use crate::backlight::Backlight;

const APPS_PER_PAGE: usize = 4;

/// The screensaver clock turns dim red from 22:00 until 07:00.
const NIGHT_STARTS_AT_HOUR: i8 = 22;
const NIGHT_ENDS_AT_HOUR: i8 = 7;

/// Application state and navigation logic. The UI itself lives in `ui/*.slint`;
/// after every change, `sync` pushes the relevant state into it.
pub struct Shell {
    apps: Vec<Box<dyn App>>,
    screen: Screen,
    page: usize,
    open_app: Option<usize>,
    last_activity: Instant,
    /// The page whose tiles are currently in the UI. The tile model is only
    /// rebuilt when the page changes, so unrelated updates (opening an app)
    /// do not replay the tiles' entrance animation.
    synced_apps: Cell<bool>,
    screen_off: bool,
}

impl Shell {
    pub fn new(apps: Vec<Box<dyn App>>) -> Self {
        Self {
            apps,
            screen: Screen::Home,
            page: 0,
            open_app: None,
            last_activity: Instant::now(),
            synced_apps: Cell::new(false),
            screen_off: false,
        }
    }

    fn page_count(&self) -> usize {
        self.apps.len().div_ceil(APPS_PER_PAGE).max(1)
    }

    // --- events -----------------------------------------------------------

    /// The screensaver is up or the screen is off: the next touch only wakes.
    pub fn asleep(&self) -> bool {
        self.screen_off || self.screen == Screen::Screensaver
    }

    /// Any touch, pointer or key input.
    pub fn activity(&mut self) -> bool {
        self.last_activity = Instant::now();

        if self.asleep() {
            self.screen_off = false;
            if self.screen == Screen::Screensaver {
                self.screen = Screen::Home;
            }
            return true
        }

        false
    }

    /// Called once per second.
    pub fn tick(&mut self) -> bool {
        self.idle(self.last_activity.elapsed(), &settings())
    }

    fn idle(&mut self, idle: Duration, settings: &Settings) -> bool {
        let due = |minutes: u32| minutes > 0 && idle >= Duration::from_secs(u64::from(minutes) * 60);
        let mut changed = false;

        // Only the home screen gives way to the screensaver; an open app stays.
        if self.screen == Screen::Home && due(settings.screensaver_minutes) {
            self.screen = Screen::Screensaver;
            tracing::info!("screensaver started");
            changed = true;
        }
        // Turning the screen off applies everywhere.
        if !self.screen_off && due(settings.screen_off_minutes) {
            self.screen_off = true;
            tracing::info!("screen off");
            changed = true;
        }

        changed
    }

    pub fn go_to_page(&mut self, page: usize) -> bool {
        let new = page.min(self.page_count() - 1);
        std::mem::replace(&mut self.page, new) != new
    }

    pub fn open_app(&mut self, index: usize) -> bool {
        // Ignore stale indices rather than panicking later.
        if index < self.apps.len() {
            self.open_app = Some(index);
            self.screen = Screen::App;
            return true
        }

        false
    }

    pub fn back(&mut self) -> bool {
        self.open_app = None;
        self.screen = Screen::Home;
        true
    }

    // --- pushing state into the UI ----------------------------------------

    pub fn sync(&self, ui: &MainWindow) {
        if !self.synced_apps.get() {
            let apps: Vec<AppEntry> = self
                .apps
                .iter()
                .enumerate()
                .map(|(index, app)| {
                    let style = app.card_style();

                    AppEntry {
                        index: index as i32,
                        title: app.title().into(),
                        icon: app.icon(),
                        gradient_angle: style.angle,
                        start: style.start,
                        end: style.end,
                        end_position: style.end_position,
                        foreground: style.foreground,
                        icon_size: style.icon_size,
                    }
                })
                .collect();

            ui.set_apps(ModelRc::new(VecModel::from(apps)));
            self.synced_apps.set(true);
        }
        ui.set_page(self.page as i32);
        ui.set_page_count(self.page_count() as i32);
        ui.set_screen(self.screen);
        ui.set_screen_off(self.screen_off);

        let open_app_id = self
            .open_app
            .and_then(|index| self.apps.get(index))
            .map(|app| app.id())
            .unwrap_or_default();
        ui.set_open_app_id(open_app_id.into());
    }

    /// Whatever follows the time of day or the settings.
    pub fn sync_clock(ui: &MainWindow) {
        let clock = ui.global::<Clock>();
        let settings = settings();
        // The chosen time zone, else the system's.
        let now = match TimeZone::get(&settings.timezone) {
            Ok(zone) if !settings.timezone.is_empty() => Timestamp::now().to_zoned_datetime(zone),
            _ => ZonedDateTime::now(),
        };

        clock.set_date(now.strftime("%A, %B %-d").to_string().into());
        let format = if settings.clock_24h { "%H:%M" } else { "%-I:%M" };
        clock.set_time(now.strftime(format).to_string().into());

        let hour = now.hour();
        let night = hour >= NIGHT_STARTS_AT_HOUR || hour < NIGHT_ENDS_AT_HOUR;
        ui.global::<ScreensaverStyle>().set_night(night);
        ui.global::<HomeStyle>().set_dark(settings.theme == Theme::Dark);
    }

    /// Sets the panel's backlight, or dims the picture when there is none.
    pub fn sync_backlight(&self, ui: &MainWindow, backlight: &mut Backlight) {
        let brightness = if self.screen_off { 0.0 } else { settings().brightness.clamp(0.1, 1.0) };
        let dim = if backlight.set(brightness) || self.screen_off { 0.0 } else { (1.0 - brightness) * 0.85 };
        ui.global::<wavelet_ui::Preferences>().set_dim(dim);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sleeps_after_the_chosen_times_and_wakes_on_input() {
        let settings = Settings { screensaver_minutes: 5, screen_off_minutes: 30, ..Settings::default() };
        let mut shell = Shell::new(Vec::new());
        let minutes = |m: u64| Duration::from_secs(m * 60);

        assert!(!shell.idle(minutes(4), &settings));
        assert!(shell.idle(minutes(5), &settings));
        assert!(shell.screen == Screen::Screensaver && !shell.screen_off);
        assert!(shell.idle(minutes(30), &settings));
        assert!(shell.screen_off);
        assert!(shell.activity());
        assert!(!shell.asleep());

        let never = Settings { screensaver_minutes: 0, screen_off_minutes: 0, ..settings };
        assert!(!shell.idle(minutes(1000), &never));
    }
}
