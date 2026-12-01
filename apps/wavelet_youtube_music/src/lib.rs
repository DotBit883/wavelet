use slint::Image;
use wavelet_core::app::{App, CardStyle, rgb, svg_icon};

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
        "Youtube Music".to_owned()
    }

    fn card_style(&self) -> CardStyle {
        CardStyle::gradient(180.0, rgb(0xFF4D63), rgb(0xE0002A), rgb(0xFFFFFF)).with_icon_size(77.0)
    }
}
