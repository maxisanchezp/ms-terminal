//! Terminal cell metrics and grid sizing.

use gpui_kit::{App, Bounds, Pixels, SharedString, Size, Window, font, point, px, size};

use crate::app_state::AppState;

/// Size of one terminal cell in logical pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CellMetrics {
    pub width: Pixels,
    pub height: Pixels,
    pub ascent: Pixels,
}

/// Linux families first, then the system monospace fonts of Windows
/// (Cascadia Mono since Windows 11, Consolas since Vista) and macOS (Menlo
/// since 10.6, SF Mono since 10.15). Only fontconfig knows the generic
/// "monospace", so on Windows and macOS this list is what finds a font.
const MONO_FALLBACKS: [&str; 9] = [
    "JetBrains Mono",
    "DejaVu Sans Mono",
    "Liberation Mono",
    "Noto Sans Mono",
    "Cascadia Mono",
    "Consolas",
    "Menlo",
    "SF Mono",
    "Lilex",
];

/// Resolved mono families by requested name, so `fc-match` runs at most once
/// per name until the cache is cleared (on a settings reload).
#[derive(Default)]
pub struct FamilyCache(std::collections::HashMap<String, SharedString>);

impl FamilyCache {
    pub fn get(&self, requested: &str) -> Option<SharedString> {
        self.0.get(requested).cloned()
    }

    pub fn insert(&mut self, requested: &str, resolved: SharedString) {
        self.0.insert(requested.to_string(), resolved);
    }

    pub fn clear(&mut self) {
        self.0.clear();
    }
}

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
    if cfg!(any(windows, target_os = "macos")) {
        return None;
    }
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

/// [`resolve_mono_family`] through the cache in `AppState`: `fc-match` runs
/// only on the first request for a name (until a settings reload clears it).
/// Use this on the render path.
pub fn cached_mono_family(requested: &str, window: &Window, cx: &App) -> SharedString {
    let state = cx.global::<AppState>();
    if let Some(hit) = state.family_cache.borrow().get(requested) {
        return hit;
    }
    // Not borrowed while resolving: nothing below touches the cache.
    let resolved = resolve_mono_family(requested, window);
    state
        .family_cache
        .borrow_mut()
        .insert(requested, resolved.clone());
    resolved
}

/// Measure the cell for a family that [`resolve_mono_family`] already returned
/// (use [`cached_mono_family`] to get it; painting must use the same name).
/// If measuring fails, the cell is approximated. Never panics.
pub fn measure_resolved(family: &SharedString, font_size: f32, window: &Window) -> CellMetrics {
    let size = px(font_size);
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

/// Fit whole cells inside the pane, leaving equal gutters on opposite sides.
pub fn centered_grid(pane: Bounds<Pixels>, cell: &CellMetrics) -> (Bounds<Pixels>, u16, u16) {
    let available = size(pane.size.width - px(24.), pane.size.height - px(16.));
    let (cols, rows) = grid_for(available, cell);
    let extent = size(cell.width * f32::from(cols), cell.height * f32::from(rows));
    let offset = point(
        ((pane.size.width - extent.width) / 2.).max(px(0.)),
        ((pane.size.height - extent.height) / 2.).max(px(0.)),
    );
    (Bounds::new(pane.origin + offset, extent), cols, rows)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn pane_centers_whole_cells_with_space_on_all_sides() {
        let pane = Bounds::new(point(px(100.), px(30.)), size(px(937.), px(387.)));
        let (grid, cols, rows) = centered_grid(pane, &cell());
        assert_eq!((cols, rows), (101, 20));
        assert_eq!(grid.size, size(px(909.), px(360.)));
        assert_eq!(grid.origin, point(px(114.), px(43.5)));
    }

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
    fn candidates_include_the_windows_and_macos_system_monospace_fonts() {
        // Without fontconfig the request falls through to these: the
        // monospace fonts every Windows and macOS install ships.
        let c = mono_candidates("monospace", None);
        let at = |name: &str| c.iter().position(|n| n == name).unwrap();
        for system in ["Cascadia Mono", "Consolas", "Menlo", "SF Mono"] {
            assert!(at(system) < at(".ZedMono"), "{system} missing or late");
        }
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
    fn family_cache_returns_what_was_inserted_per_request() {
        let mut c = FamilyCache::default();
        assert_eq!(c.get("Fira Code"), None);
        c.insert("Fira Code", "Fira Code".into());
        c.insert("monospace", "JetBrains Mono".into());
        assert_eq!(c.get("Fira Code").as_deref(), Some("Fira Code"));
        assert_eq!(c.get("monospace").as_deref(), Some("JetBrains Mono"));
        assert_eq!(c.get("Other"), None);
    }

    #[test]
    fn family_cache_insert_replaces_and_clear_empties() {
        let mut c = FamilyCache::default();
        c.insert("a", "x".into());
        c.insert("a", "y".into());
        assert_eq!(c.get("a").as_deref(), Some("y"));
        c.clear();
        assert_eq!(c.get("a"), None);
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
