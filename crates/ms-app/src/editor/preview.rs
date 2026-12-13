use std::fmt::Write as _;
use std::path::Path;
use std::sync::Arc;

use gpui_kit::component::{ActiveTheme as _, h_flex, v_flex};
use gpui_kit::*;
use ms_files::{DiskState, LineEnding, Loaded, load_file_hashed, read_file_prefix};

const IMAGE_LIMIT: u64 = 16 * 1024 * 1024;
const FILE_PREFIX: u64 = 4096;

pub(super) enum Opened {
    Text {
        text: String,
        line_ending: LineEnding,
        trailing_newline: bool,
        disk: DiskState,
        hash: Option<u64>,
    },
    Preview(Preview),
}

pub(super) enum Preview {
    Message(SharedString),
    Image(Arc<Image>),
    File {
        title: &'static str,
        detail: SharedString,
        contents: SharedString,
    },
}

pub(super) fn open(path: &Path) -> std::io::Result<Opened> {
    let extension = path.extension().and_then(|ext| ext.to_str()).unwrap_or("");
    let format = match extension.to_ascii_lowercase().as_str() {
        "png" => Some(ImageFormat::Png),
        "jpg" | "jpeg" => Some(ImageFormat::Jpeg),
        "webp" => Some(ImageFormat::Webp),
        "gif" => Some(ImageFormat::Gif),
        "svg" => Some(ImageFormat::Svg),
        "bmp" => Some(ImageFormat::Bmp),
        "tif" | "tiff" => Some(ImageFormat::Tiff),
        "ico" => Some(ImageFormat::Ico),
        _ => None,
    };
    if let Some(format) = format {
        let (bytes, len) = read_file_prefix(path, IMAGE_LIMIT + 1)?;
        if len <= IMAGE_LIMIT && bytes.len() as u64 <= IMAGE_LIMIT {
            return Ok(Opened::Preview(Preview::Image(Arc::new(
                Image::from_bytes(format, bytes),
            ))));
        }
        return Ok(Opened::Preview(Preview::Message(
            "Image exceeds the 16 MiB preview limit.".into(),
        )));
    }

    open_file(path)
}

pub(super) fn open_file(path: &Path) -> std::io::Result<Opened> {
    let (loaded, disk, hash) = load_file_hashed(path)?;
    if let Loaded::Text {
        text,
        line_ending,
        trailing_newline,
    } = loaded
    {
        return Ok(Opened::Text {
            text,
            line_ending,
            trailing_newline,
            disk,
            hash,
        });
    }
    let (bytes, len) = read_file_prefix(path, FILE_PREFIX)?;
    let truncated = len > bytes.len() as u64;
    let text = match std::str::from_utf8(&bytes) {
        Ok(text) => Some(text),
        Err(error) if truncated && error.error_len().is_none() => {
            std::str::from_utf8(&bytes[..error.valid_up_to()]).ok()
        }
        Err(_) => None,
    };
    let (title, contents) = match text.filter(|text| !text.contains('\0')) {
        Some(text) => ("Text preview", text.to_owned()),
        None => ("Hex preview", hex_dump(&bytes)),
    };
    let detail = if truncated {
        format!("First {} of {len} bytes", bytes.len())
    } else {
        format!("{len} bytes")
    };
    Ok(Opened::Preview(Preview::File {
        title,
        detail: detail.into(),
        contents: contents.into(),
    }))
}

fn hex_dump(bytes: &[u8]) -> String {
    let mut text = String::new();
    for (index, row) in bytes.chunks(16).enumerate() {
        let _ = write!(text, "{:08x}  ", index * 16);
        for byte in row {
            let _ = write!(text, "{byte:02x} ");
        }
        text.extend(std::iter::repeat_n(' ', 3 * (16 - row.len()) + 2));
        for &byte in row {
            text.push(if byte.is_ascii_graphic() || byte == b' ' {
                char::from(byte)
            } else {
                '.'
            });
        }
        text.push('\n');
    }
    text
}

impl Preview {
    pub(super) fn render(&self, cx: &App) -> AnyElement {
        let theme = cx.theme();
        match self {
            Self::Message(message) => div()
                .flex()
                .size_full()
                .items_center()
                .justify_center()
                .text_color(theme.muted_foreground)
                .child(message.clone())
                .into_any_element(),
            Self::Image(image) => div()
                .size_full()
                .overflow_hidden()
                .child(
                    img(image.clone())
                        .id("image-preview")
                        .size_full()
                        .object_fit(ObjectFit::Contain),
                )
                .into_any_element(),
            Self::File {
                title,
                detail,
                contents,
            } => v_flex()
                .size_full()
                .child(
                    h_flex()
                        .px_4()
                        .py_2()
                        .gap_3()
                        .border_b_1()
                        .border_color(theme.border)
                        .text_sm()
                        .child(*title)
                        .child(
                            div()
                                .text_color(theme.muted_foreground)
                                .child(detail.clone()),
                        ),
                )
                .child(
                    div()
                        .id("file-preview")
                        .flex_1()
                        .min_h_0()
                        .overflow_scroll()
                        .p_4()
                        .font_family(theme.mono_font_family.clone())
                        .text_sm()
                        .whitespace_nowrap()
                        .child(contents.clone()),
                )
                .into_any_element(),
        }
    }
}
