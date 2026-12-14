use std::io::Cursor;
use std::sync::{Arc, OnceLock};

use gpui_kit::*;
use image::{AnimationDecoder, ImageDecoder, ImageReader};
use resvg::{tiny_skia, usvg};
use smallvec::SmallVec;

const MAX_IMAGE_SIDE: u32 = 8192;
const MAX_FRAMES: usize = 512;
const MAX_DECODED_BYTES: u64 = 64 * 1024 * 1024;

pub(super) struct ViewerAsset;

impl Asset for ViewerAsset {
    type Source = Arc<Image>;
    type Output = Result<Arc<RenderImage>, SharedString>;

    fn load(
        source: Self::Source,
        cx: &mut App,
    ) -> impl Future<Output = Self::Output> + Send + 'static {
        let renderer = cx.svg_renderer();
        async move { decode_image(&source, renderer).map_err(SharedString::from) }
    }
}

fn check_dimensions(width: u32, height: u32) -> Result<(), String> {
    if width == 0
        || height == 0
        || width > MAX_IMAGE_SIDE
        || height > MAX_IMAGE_SIDE
        || u64::from(width) * u64::from(height) * 4 > MAX_DECODED_BYTES
    {
        return Err("Image exceeds the preview pixel budget.".into());
    }
    Ok(())
}

fn decode_image(source: &Image, renderer: SvgRenderer) -> Result<Arc<RenderImage>, String> {
    let bytes = source.bytes();
    let format = source.format();
    let invalid = |error: image::ImageError| error.to_string();
    if format == ImageFormat::Svg {
        return decode_svg(bytes);
    } else if format == ImageFormat::Gif {
        let decoder = image::codecs::gif::GifDecoder::new(Cursor::new(bytes)).map_err(invalid)?;
        let (width, height) = decoder.dimensions();
        check_dimensions(width, height)?;
        return decode_frames(decoder);
    } else if format == ImageFormat::Webp {
        let decoder = image::codecs::webp::WebPDecoder::new(Cursor::new(bytes)).map_err(invalid)?;
        let (width, height) = decoder.dimensions();
        check_dimensions(width, height)?;
        if decoder.has_animation() {
            return decode_frames(decoder);
        }
    } else {
        let format = image::ImageFormat::from_extension(format.extension())
            .ok_or("Unsupported image format")?;
        let (width, height) = ImageReader::with_format(Cursor::new(bytes), format)
            .into_dimensions()
            .map_err(invalid)?;
        check_dimensions(width, height)?;
    }
    source
        .to_image_data(renderer)
        .map_err(|error| error.to_string())
}

fn decode_svg(bytes: &[u8]) -> Result<Arc<RenderImage>, String> {
    static FONTS: OnceLock<Arc<usvg::fontdb::Database>> = OnceLock::new();
    let options = usvg::Options {
        fontdb: FONTS
            .get_or_init(|| {
                let mut fonts = usvg::fontdb::Database::new();
                fonts.load_system_fonts();
                Arc::new(fonts)
            })
            .clone(),
        // A preview must not open other files or decode nested image payloads.
        image_href_resolver: usvg::ImageHrefResolver {
            resolve_data: Box::new(|_, _, _| None),
            resolve_string: Box::new(|_, _| None),
        },
        ..Default::default()
    };
    let tree = usvg::Tree::from_data(bytes, &options).map_err(|error| error.to_string())?;
    let size = tree.size().to_int_size();
    let (width, height) = (size.width(), size.height());
    check_dimensions(width, height)?;
    let mut pixels =
        tiny_skia::Pixmap::new(width, height).ok_or("Could not allocate SVG preview")?;
    resvg::render(
        &tree,
        tiny_skia::Transform::identity(),
        &mut pixels.as_mut(),
    );
    let mut bytes = pixels.take();
    for pixel in bytes.as_chunks_mut::<4>().0 {
        swap_rgba_pa_to_bgra(pixel);
    }
    let frame =
        image::RgbaImage::from_raw(width, height, bytes).ok_or("Invalid SVG preview buffer")?;
    Ok(Arc::new(RenderImage::new(SmallVec::from_elem(
        image::Frame::new(frame),
        1,
    ))))
}

fn decode_frames<'a>(decoder: impl AnimationDecoder<'a>) -> Result<Arc<RenderImage>, String> {
    let mut frames = SmallVec::new();
    let mut decoded_bytes = 0;
    for frame in decoder.into_frames() {
        let mut frame = frame.map_err(|error| error.to_string())?;
        let buffer = frame.buffer_mut();
        check_dimensions(buffer.width(), buffer.height())?;
        decoded_bytes += u64::from(buffer.width()) * u64::from(buffer.height()) * 4;
        if decoded_bytes > MAX_DECODED_BYTES || frames.len() == MAX_FRAMES {
            return Err("Animation exceeds the preview memory budget.".into());
        }
        for pixel in buffer.as_chunks_mut::<4>().0 {
            pixel.swap(0, 2);
        }
        frames.push(frame);
    }
    if frames.is_empty() {
        return Err("Image has no displayable frames.".into());
    }
    Ok(Arc::new(RenderImage::new(frames)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;

    #[test]
    fn svg_respects_pixel_budget_before_rasterizing() {
        let bytes = br#"<svg xmlns="http://www.w3.org/2000/svg" width="8192" height="8192"><rect width="1" height="1"/></svg>"#;
        assert!(decode_svg(bytes).is_err());
        let bytes = br#"<svg xmlns="http://www.w3.org/2000/svg" width="10" height="20"><rect width="1" height="1"/></svg>"#;
        let image = decode_svg(bytes).unwrap();
        assert_eq!(image.size(0), size(DevicePixels(10), DevicePixels(20)));
    }

    #[test]
    fn rejects_large_decoded_images_even_with_legal_side_lengths() {
        assert!(check_dimensions(4000, 4000).is_ok());
        assert!(check_dimensions(8192, 8192).is_err());
        assert!(check_dimensions(8193, 1).is_err());
        assert!(check_dimensions(0, 1).is_err());
    }
}
