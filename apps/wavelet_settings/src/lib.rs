use slint::Image;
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
}
