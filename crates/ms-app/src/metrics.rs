//! Terminal cell metrics and grid sizing.

use gpui_kit::{Pixels, SharedString, Size, Window, font, px};

/// Size of one terminal cell in logical pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CellMetrics {
    pub width: Pixels,
    pub height: Pixels,
    pub ascent: Pixels,
}

const MONO_FALLBACKS: [&str; 5] = [
    "JetBrains Mono",
    "DejaVu Sans Mono",
    "Liberation Mono",
    "Noto Sans Mono",
    "Lilex",
];

/// Candidate family names in priority order, without duplicates.
///
/// The literal "monospace" is skipped: GPUI's Linux backend matches
/// names literally and never consults fontconfig aliases.
fn mono_candidates(requested: &str, fontconfig: Option<String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let all = std::iter::once(requested.to_string())
        .chain(fontconfig)
        .chain(MONO_FALLBACKS.iter().map(|s| s.to_string()))
        .chain(std::iter::once(".ZedMono".to_string()));
    for name in all {
        let name = name.trim().to_string();
        if name.is_empty() || name == "monospace" || out.contains(&name) {
            continue;
        }
        out.push(name);
    }
    out
}

/// The family fontconfig picks for `pattern`, if `fc-match` works.
fn fontconfig_family(pattern: &str) -> Option<String> {
    let out = std::process::Command::new("fc-match")
        .arg("-f")
        .arg("%{family[0]}")
        .arg(pattern)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8(out.stdout).ok()?;
    // `family[0]` may still hold a comma-separated list; take the first.
    let first = text.split(',').next()?.trim().to_string();
    (!first.is_empty()).then_some(first)
}

/// Resolve a concrete monospace family name.
///
/// Use the returned name for both measuring and painting.
/// Order:
/// 1. `requested`, if it resolves directly.
/// 2. The family `fc-match` picks for `requested`
///    (or "monospace"), if it resolves directly.
/// 3. JetBrains Mono, DejaVu Sans Mono, Liberation Mono,
///    Noto Sans Mono, Lilex, then ".ZedMono".
/// 4. GPUI's own fallback for `requested` (starts with .ZedMono).
///
/// A family counts only if `get_font_for_id` reports that family,
/// because GPUI silently substitutes a fallback font otherwise.
pub fn resolve_mono_family(requested: &str, window: &Window) -> SharedString {
    let ts = window.text_system();
    let is_direct = |name: &str| {
        let id = ts.resolve_font(&font(name.to_string()));
        ts.get_font_for_id(id)
            .is_some_and(|f| f.family.as_ref() == name)
    };
    // Cheap path first: skip `fc-match` when the request resolves.
    if requested != "monospace"
        && std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| is_direct(requested)))
            .unwrap_or(false)
    {
        return requested.to_string().into();
    }
    let pattern = if requested.is_empty() {
        "monospace"
    } else {
        requested
    };
    for name in mono_candidates(requested, fontconfig_family(pattern)) {
        if is_direct(&name) {
            return name.into();
        }
    }
    // Last resort: GPUI's own fallback stack. `resolve_font` panics only
    // if the whole stack is missing, so the catch is reachable only then.
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let id = ts.resolve_font(&font(requested.to_string()));
        ts.get_font_for_id(id)
            .map(|f| f.family)
            .unwrap_or_else(|| requested.to_string().into())
    }))
    .unwrap_or_else(|_| ".ZedMono".into())
}

/// Measure the cell for `font_family` at `font_size`.
///
/// Measures the family from [`resolve_mono_family`].
/// Painting code must call that function too and use the same name.
/// If measuring fails, the cell is approximated. Never panics.
pub fn measure_cell(font_family: &str, font_size: f32, window: &Window) -> CellMetrics {
    let size = px(font_size);
    let family = resolve_mono_family(font_family, window);
    let ts = window.text_system();
    let measured = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let id = ts.resolve_font(&font(family.clone()));
        let width = ts.advance(id, size, 'm').ok()?.width;
        Some((width, ts.ascent(id, size)))
    }));
    if let Ok(Some((width, ascent))) = measured {
        return CellMetrics {
            width,
            height: px((font_size * 1.3).round()),
            ascent,
        };
    }
    // Last resort: approximate a monospace cell from the font size.
    CellMetrics {
        width: px((font_size * 0.6).round().max(1.0)),
        height: px((font_size * 1.3).round()),
        ascent: px((font_size * 0.8).round()),
    }
}

/// Columns (at least 2, alacritty's minimum) and rows (at least 1) that fit in `bounds`.
pub fn grid_for(bounds: Size<Pixels>, cell: &CellMetrics) -> (u16, u16) {
    let fit = |extent: Pixels, step: Pixels, min: u16| -> u16 {
        let n = (f32::from(extent) / f32::from(step)).floor();
        if n.is_finite() {
            (n as u16).max(min)
        } else {
            min
        }
    };
    (
        fit(bounds.width, cell.width, 2),
        fit(bounds.height, cell.height, 1),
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
    fn candidates_put_request_then_fontconfig_first() {
        let c = mono_candidates("Fira Code", Some("Iosevka".into()));
        assert_eq!(&c[..3], ["Fira Code", "Iosevka", "JetBrains Mono"]);
        assert_eq!(c.last().map(String::as_str), Some(".ZedMono"));
    }

    #[test]
    fn candidates_skip_literal_monospace() {
        let c = mono_candidates("monospace", Some("JetBrainsMono Nerd Font".into()));
        assert_eq!(c[0], "JetBrainsMono Nerd Font");
        assert!(!c.iter().any(|n| n == "monospace"));
    }

    #[test]
    fn candidates_dedupe_and_ignore_empty_fontconfig() {
        let c = mono_candidates("DejaVu Sans Mono", Some("DejaVu Sans Mono".into()));
        assert_eq!(c.iter().filter(|n| *n == "DejaVu Sans Mono").count(), 1);
        assert_eq!(c[0], "DejaVu Sans Mono");
        let d = mono_candidates("monospace", Some("  ".into()));
        assert_eq!(d[0], "JetBrains Mono");
    }

    #[test]
    fn grid_floors() {
        assert_eq!(grid_for(size(px(905.0), px(370.0)), &cell()), (100, 20));
    }

    #[test]
    fn grid_never_zero() {
        assert_eq!(grid_for(size(px(3.0), px(0.0)), &cell()), (2, 1));
    }
}
