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

/// The size of the frame in `ms-terminal.ico` drawn for an icon that Windows
/// shows at `base` pixels on an unscaled display, if there is one.
#[cfg(any(windows, test))]
fn icon_frame(base: u32, dpi: u32) -> Option<i32> {
    let size = base * dpi / 96;
    [16, 24, 32, 48, 64].contains(&size).then_some(size as i32)
}

/// GPUI gives a window only the 32 px icon, which the taskbar shrinks to 24 px
/// until the letters run together. This hands Windows the frames drawn for the
/// sizes it shows. At other scalings Windows keeps doing the resizing.
#[cfg(windows)]
pub fn set_taskbar_icon(window: &Window) {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        ICON_BIG, ICON_SMALL, SendMessageW, WM_SETICON,
    };

    let Ok(handle) = HasWindowHandle::window_handle(window) else {
        return;
    };
    let RawWindowHandle::Win32(handle) = handle.as_raw() else {
        return;
    };
    let hwnd = handle.hwnd.get() as windows_sys::Win32::Foundation::HWND;
    // SAFETY: the handle belongs to the window borrowed for this call.
    let dpi = unsafe { GetDpiForWindow(hwnd) };
    for (kind, base) in [(ICON_BIG, 24), (ICON_SMALL, 16)] {
        let Some(icon) = icon_frame(base, dpi).and_then(resource_icon) else {
            continue;
        };
        // SAFETY: the icon stays loaded for as long as the process runs.
        unsafe { SendMessageW(hwnd, WM_SETICON, kind as usize, icon) };
    }
}

/// Icon number 1 of the executable at `size` pixels, loaded once per size.
#[cfg(windows)]
fn resource_icon(size: i32) -> Option<isize> {
    use std::sync::Mutex;
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::WindowsAndMessaging::{IMAGE_ICON, LoadImageW};

    static LOADED: Mutex<Vec<(i32, isize)>> = Mutex::new(Vec::new());
    let mut loaded = LOADED.lock().ok()?;
    if let Some((_, icon)) = loaded.iter().find(|(loaded, _)| *loaded == size) {
        return Some(*icon);
    }
    // No LR_SHARED: it would return the size GPUI already loaded.
    // SAFETY: a resource number in place of a name is how Windows names it.
    let icon = unsafe {
        LoadImageW(
            GetModuleHandleW(std::ptr::null()),
            1 as *const u16,
            IMAGE_ICON,
            size,
            size,
            0,
        )
    } as isize;
    (icon != 0).then(|| {
        loaded.push((size, icon));
        icon
    })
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

    #[test]
    fn taskbar_icon_uses_only_sizes_that_were_drawn() {
        assert_eq!(icon_frame(24, 96), Some(24));
        assert_eq!(icon_frame(24, 192), Some(48));
        assert_eq!(icon_frame(24, 144), None);
        assert_eq!(icon_frame(16, 96), Some(16));
    }
}
