//! Terminal cell metrics and grid sizing.

use gpui_kit::{Pixels, Size, Window, font, px};

/// Size of one terminal cell in logical pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CellMetrics {
    pub width: Pixels,
    pub height: Pixels,
    pub ascent: Pixels,
}

/// Measure the cell for `font_family` at `font_size`.
///
/// Falls back to "monospace", then to GPUI's default UI font stack (no `App` is available here for the theme mono font), if the family
/// cannot be resolved. Never panics.
pub fn measure_cell(font_family: &str, font_size: f32, window: &Window) -> CellMetrics {
    let size = px(font_size);
    let ts = window.text_system();
    let candidates = [font_family, "monospace", ".SystemUIFont"];
    for family in candidates {
        let resolved = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let id = ts.resolve_font(&font(family.to_string()));
            let width = ts.advance(id, size, 'm').ok()?.width;
            Some((width, ts.ascent(id, size)))
        }));
        if let Ok(Some((width, ascent))) = resolved {
            return CellMetrics {
                width,
                height: px((font_size * 1.3).round()),
                ascent,
            };
        }
    }
    // Last resort: approximate a monospace cell from the font size.
    CellMetrics {
        width: px((font_size * 0.6).round().max(1.0)),
        height: px((font_size * 1.3).round()),
        ascent: px((font_size * 0.8).round()),
    }
}

/// Columns and rows that fit in `bounds`, each at least 1.
pub fn grid_for(bounds: Size<Pixels>, cell: &CellMetrics) -> (u16, u16) {
    let fit = |extent: Pixels, step: Pixels| -> u16 {
        let n = (f32::from(extent) / f32::from(step)).floor();
        if n.is_finite() { (n as u16).max(1) } else { 1 }
    };
    (
        fit(bounds.width, cell.width),
        fit(bounds.height, cell.height),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::size;

    fn cell() -> CellMetrics {
        CellMetrics {
            width: px(9.0),
            height: px(18.0),
            ascent: px(14.0),
        }
    }

    #[test]
    fn grid_floors() {
        assert_eq!(grid_for(size(px(905.0), px(370.0)), &cell()), (100, 20));
    }

    #[test]
    fn grid_never_zero() {
        assert_eq!(grid_for(size(px(3.0), px(0.0)), &cell()), (1, 1));
    }
}
