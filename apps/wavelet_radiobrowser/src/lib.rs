use slint::Image;
use wavelet_core::app::{App, CardStyle, rgb, svg_icon};

#[derive(Default)]
pub struct RadioBrowserApp;

impl App for RadioBrowserApp {
    fn id(&self) -> &'static str {
        "radiobrowser"
    }

    fn icon(&self) -> Image {
        svg_icon(include_bytes!("../assets/icon.svg"))
    }

    fn title(&self) -> String {
        "RadioBrowser".to_owned()
    }

    fn card_style(&self) -> CardStyle {
        CardStyle::gradient(180.0, rgb(0xFFAE33), rgb(0xE8590C), rgb(0xFFFFFF)).with_icon_size(90.0)
    }
}
