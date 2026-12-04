use slint::Image;
use wavelet_core::app::{App, CardStyle, rgb, svg_icon};
use wavelet_ui::MainWindow;

/// YouTube Music. The library, album, search and playback screens are shared
/// with the other services (`wavelet_music`). There are no accounts: it opens straight to the library.

#[derive(Default)]
pub struct YoutubeMusicApp;

impl App for YoutubeMusicApp {
    fn id(&self) -> &'static str {
        "youtube-music"
    }

    fn icon(&self) -> Image {
        svg_icon(include_bytes!("../assets/icon.svg"))
    }

    fn title(&self) -> String {
        "YouTube Music".to_owned()
    }

    fn card_style(&self) -> CardStyle {
        CardStyle::gradient(180.0, rgb(0xFF4D63), rgb(0xE0002A), rgb(0xFFFFFF)).with_icon_size(77.0)
    }

    fn attach(&self, ui: &MainWindow) {
        wavelet_music::install(ui);
    }
}
