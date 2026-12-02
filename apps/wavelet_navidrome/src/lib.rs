use slint::{ComponentHandle, Image};
use wavelet_core::app::{App, CardStyle, rgb, svg_icon};
use wavelet_ui::{MainWindow, MusicState};

/// Navidrome. The library, album and playback screens are shared with Jellyfin
/// (`wavelet_music`); this app brings its icon and its sign-in.
#[derive(Default)]
pub struct NavidromeApp;

impl App for NavidromeApp {
    fn id(&self) -> &'static str {
        "navidrome"
    }

    fn icon(&self) -> Image {
        svg_icon(include_bytes!("../assets/icon.svg"))
    }

    fn title(&self) -> String {
        "Navidrome".to_owned()
    }

    fn card_style(&self) -> CardStyle {
        CardStyle::gradient(180.0, rgb(0x4FB4FF), rgb(0x1459D9), rgb(0xFFFFFF)).with_icon_size(76.0)
    }

    fn attach(&self, ui: &MainWindow) {
        wavelet_music::install(ui);

        ui.global::<MusicState>().on_sign_in_navidrome({
            let ui = ui.as_weak();

            move |server, username, password| {
                let Some(window) = ui.upgrade() else { return };
                let signin = wavelet_music::begin_signin(&window);

                wavelet_music::handle().spawn(signin.navidrome(
                    server.to_string(),
                    username.to_string(),
                    password.to_string(),
                ));
            }
        });
    }
}
