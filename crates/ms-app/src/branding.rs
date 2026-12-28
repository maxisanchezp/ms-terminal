use std::sync::{Arc, OnceLock};

use gpui_kit::component::h_flex;
use gpui_kit::*;

const NATIVE_ICON: &[u8] = include_bytes!("../../../assets/branding/png/ms-terminal-128.png");
/// The name in a wide tile, at twice the size the title bar shows it.
const TITLE_MARK: &[u8] = include_bytes!("../../../assets/branding/png/ms-terminal-header.png");

pub fn window_icon() -> Option<Arc<image::RgbaImage>> {
    static ICON: OnceLock<Option<Arc<image::RgbaImage>>> = OnceLock::new();
    ICON.get_or_init(|| {
        image::load_from_memory_with_format(NATIVE_ICON, image::ImageFormat::Png)
            .ok()
            .map(|icon| Arc::new(icon.into_rgba8()))
    })
    .clone()
}

pub fn title(label: &'static str) -> impl IntoElement {
    static MARK: OnceLock<Arc<Image>> = OnceLock::new();
    let mark =
        MARK.get_or_init(|| Arc::new(Image::from_bytes(ImageFormat::Png, TITLE_MARK.to_vec())));
    h_flex()
        .gap_2()
        .text_sm()
        .font_weight(FontWeight::SEMIBOLD)
        .child(img(mark.clone()).w(px(44.)).h(px(18.)).flex_shrink_0())
        .child(label)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;

    #[test]
    fn embedded_window_icon_decodes_at_its_native_size() {
        assert_eq!(window_icon().unwrap().dimensions(), (128, 128));
    }
}
