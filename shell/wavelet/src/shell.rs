use std::cell::Cell;
use std::time::{Duration, Instant};

use jiff::ZonedDateTime;
use slint::{ComponentHandle, ModelRc, VecModel};
use wavelet_core::app::App;
use wavelet_ui::{AppEntry, Clock, MainWindow, Screen, ScreensaverStyle};

const APPS_PER_PAGE: usize = 4;

/// How long without input before the home screen gives way to the screensaver.
const IDLE_TIMEOUT: Duration = Duration::from_secs(60);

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
        }
    }

    fn page_count(&self) -> usize {
        self.apps.len().div_ceil(APPS_PER_PAGE).max(1)
    }

    // --- events -----------------------------------------------------------

    /// Any touch, pointer or key input.
    pub fn activity(&mut self) -> bool {
        self.last_activity = Instant::now();

        if self.screen == Screen::Screensaver {
            self.screen = Screen::Home;
            return true
        }

        false
    }

    /// Called once per second.
    pub fn tick(&mut self) -> bool {
        // Only the home screen times out; an open app stays open.
        if self.screen == Screen::Home && self.last_activity.elapsed() >= IDLE_TIMEOUT {
            self.screen = Screen::Screensaver;
            return true
        }

        false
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

        let open_app_id = self
            .open_app
            .and_then(|index| self.apps.get(index))
            .map(|app| app.id())
            .unwrap_or_default();
        ui.set_open_app_id(open_app_id.into());
    }

    pub fn sync_clock(ui: &MainWindow) {
        let now = ZonedDateTime::now();
        let clock = ui.global::<Clock>();

        clock.set_date(now.strftime("%A, %B %-d").to_string().into());
        clock.set_time(now.strftime("%-I:%M").to_string().into());

        let hour = now.hour();
        let night = hour >= NIGHT_STARTS_AT_HOUR || hour < NIGHT_ENDS_AT_HOUR;
        ui.global::<ScreensaverStyle>().set_night(night);
    }
}
