use slint::{ComponentHandle, Image};
use wavelet_core::app::{App, CardStyle, rgb, svg_icon};
use wavelet_ui::{MainWindow, MusicState};

/// Jellyfin. The library, album and playback screens are shared with Navidrome
/// (`wavelet_music`); this app brings its icon and its sign-in (password or
/// Quick Connect).
#[derive(Default)]
pub struct JellyfinApp;

impl App for JellyfinApp {
    fn id(&self) -> &'static str {
        "jellyfin"
    }

    fn icon(&self) -> Image {
        svg_icon(include_bytes!("../assets/icon.svg"))
    }

    fn title(&self) -> String {
        "Jellyfin".to_owned()
    }

    fn card_style(&self) -> CardStyle {
        CardStyle::gradient(140.0, rgb(0xAA5CC3), rgb(0x00A4DC), rgb(0xFFFFFF)).with_icon_size(85.0)
    }

    fn attach(&self, ui: &MainWindow) {
        wavelet_music::install(ui);
        let state = ui.global::<MusicState>();

        state.on_sign_in_jellyfin({
            let ui = ui.as_weak();

            move |server, username, password| {
                let Some(window) = ui.upgrade() else { return };
                let signin = wavelet_music::begin_signin(&window);

                wavelet_music::handle().spawn(signin.jellyfin(
                    server.to_string(),
                    username.to_string(),
                    password.to_string(),
                ));
            }
        });

        state.on_quick_connect_start({
            let ui = ui.as_weak();

            move |server| {
                let Some(window) = ui.upgrade() else { return };
                let signin = wavelet_music::begin_signin(&window);

                wavelet_music::handle().spawn(signin.jellyfin_quick_connect(server.to_string()));
            }
        });

        state.on_quick_connect_cancel({
            let ui = ui.as_weak();

            move || {
                if let Some(window) = ui.upgrade() {
                    wavelet_music::cancel_signin(&window);
                }
            }
        });
    }
}
