//! Minimap geometry. Pure maths, no GPUI: every function here is unit-tested.
//!
//! Notation: `R` is the height of the whole minimap content (`lines * LINE_H`),
//! `V` the viewport height shared by the minimap and the editor, and `E` the
//! editor's scrollable content height. The editor scrolls by `-scroll_y` (so
//! `scroll_y <= 0`). When the minimap content is taller than the viewport it
//! scrolls proportionally, as VS Code's does, so the slider always stays inside.

use std::ops::Range;

/// Width of the minimap column in pixels.
pub(super) const WIDTH: f32 = 120.0;
/// Height of one buffer line in the minimap.
pub(super) const LINE_H: f32 = 2.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Layout {
    /// How far the minimap content is scrolled up (`>= 0`).
    pub scroll_top: f32,
    /// Top of the slider, in minimap-local coordinates.
    pub slider_top: f32,
    pub slider_h: f32,
}

fn content_h(lines: usize) -> f32 {
    lines as f32 * LINE_H
}

/// Fraction of the editor's scroll range that `scroll_y` covers, in `0..=1`.
fn scroll_fraction(view_h: f32, editor_h: f32, scroll_y: f32) -> f32 {
    let range = editor_h - view_h;
    if range <= 0.0 {
        0.0
    } else {
        (-scroll_y / range).clamp(0.0, 1.0)
    }
}

/// How far the minimap content is scrolled for a scroll fraction.
fn scroll_top_for(lines: usize, view_h: f32, frac: f32) -> f32 {
    let overflow = content_h(lines) - view_h;
    if overflow > 0.0 { frac * overflow } else { 0.0 }
}

fn slider_height(lines: usize, view_h: f32, editor_h: f32) -> f32 {
    if editor_h <= 0.0 {
        return 0.0;
    }
    (view_h * content_h(lines) / editor_h).clamp(0.0, view_h.max(0.0))
}

pub(super) fn layout(lines: usize, view_h: f32, editor_h: f32, scroll_y: f32) -> Layout {
    let frac = scroll_fraction(view_h, editor_h, scroll_y);
    let scroll_top = scroll_top_for(lines, view_h, frac);
    let slider_h = slider_height(lines, view_h, editor_h);
    let ratio = if editor_h > 0.0 {
        content_h(lines) / editor_h
    } else {
        0.0
    };
    Layout {
        scroll_top,
        slider_top: (-scroll_y * ratio - scroll_top).max(0.0),
        slider_h,
    }
}

/// The buffer lines that intersect the viewport.
pub(super) fn visible_lines(lines: usize, scroll_top: f32, view_h: f32) -> Range<usize> {
    let first = ((scroll_top / LINE_H).floor().max(0.0) as usize).min(lines);
    let last = (((scroll_top + view_h) / LINE_H).ceil().max(0.0) as usize).min(lines);
    first..last.max(first)
}

/// The editor scroll offset that centres the line under a click.
pub(super) fn scroll_for_click(
    lines: usize,
    view_h: f32,
    editor_h: f32,
    scroll_top: f32,
    click_y: f32,
) -> f32 {
    let total = content_h(lines);
    if total <= 0.0 {
        return 0.0;
    }
    let target = (scroll_top + click_y) / total * editor_h - view_h / 2.0;
    -target.clamp(0.0, (editor_h - view_h).max(0.0))
}

/// How far the slider can move on screen: its top at the end of the file.
/// Not `V - slider_h`: when the whole minimap fits in the viewport the slider
/// covers only the part of the panel the file occupies.
fn slider_travel(lines: usize, view_h: f32, editor_h: f32) -> f32 {
    layout(lines, view_h, editor_h, -(editor_h - view_h).max(0.0)).slider_top
}

/// The editor scroll offset after the pointer moved from `start_pointer_y` to
/// `pointer_y` while the editor was at `start_scroll_y` when the drag began.
/// Relative, so the editor never jumps when a drag starts, and the slider
/// follows the pointer pixel for pixel.
pub(super) fn scroll_for_drag(
    lines: usize,
    view_h: f32,
    editor_h: f32,
    start_scroll_y: f32,
    start_pointer_y: f32,
    pointer_y: f32,
) -> f32 {
    let travel = slider_travel(lines, view_h, editor_h);
    let range = (editor_h - view_h).max(0.0);
    if travel <= 0.0 || range <= 0.0 {
        return 0.0;
    }
    let start = scroll_fraction(view_h, editor_h, start_scroll_y);
    let frac = (start + (pointer_y - start_pointer_y) / travel).clamp(0.0, 1.0);
    -frac * range
}

#[cfg(test)]
mod tests {
    use super::*;

    fn finite(l: &Layout) -> bool {
        l.scroll_top.is_finite() && l.slider_top.is_finite() && l.slider_h.is_finite()
    }

    #[test]
    fn short_file_does_not_scroll_the_minimap() {
        let top = layout(100, 800., 2000., 0.);
        assert_eq!(
            (top.scroll_top, top.slider_top, top.slider_h),
            (0., 0., 80.)
        );
        let end = layout(100, 800., 2000., -1200.);
        assert_eq!(end.scroll_top, 0.);
        assert_eq!(end.slider_top, 120.);
        assert_eq!(end.slider_h, 80.);
    }

    #[test]
    fn tall_file_scrolls_proportionally() {
        let start = layout(1000, 800., 20000., 0.);
        assert_eq!(
            (start.scroll_top, start.slider_top, start.slider_h),
            (0., 0., 80.)
        );
        let middle = layout(1000, 800., 20000., -9600.);
        assert_eq!(middle.scroll_top, 600.);
        assert_eq!(middle.slider_top, 360.);
        let end = layout(1000, 800., 20000., -19200.);
        assert_eq!(end.scroll_top, 1200.);
        assert_eq!(end.slider_top, 720.);
    }

    #[test]
    fn content_that_fits_never_scrolls() {
        let l = layout(10, 800., 800., 0.);
        assert!(finite(&l));
        assert_eq!((l.scroll_top, l.slider_top, l.slider_h), (0., 0., 20.));
    }

    #[test]
    fn empty_file_is_finite() {
        assert!(finite(&layout(0, 800., 800., 0.)));
        assert!(finite(&layout(0, 0., 0., 0.)));
    }

    #[test]
    fn visible_lines_follow_scroll_top() {
        assert_eq!(visible_lines(1000, 600., 800.), 300..700);
        assert_eq!(visible_lines(100, 0., 800.), 0..100);
        assert_eq!(visible_lines(0, 0., 800.), 0..0);
    }

    #[test]
    fn click_centres_the_clicked_line() {
        assert_eq!(scroll_for_click(1000, 800., 20000., 0., 400.), -3600.);
        assert_eq!(scroll_for_click(1000, 800., 20000., 0., 0.), 0.);
        assert_eq!(scroll_for_click(1000, 800., 20000., 1200., 800.), -19200.);
    }

    #[test]
    fn dragging_the_full_slider_travel_scrolls_the_whole_file() {
        // Tall file: the slider travels 720 px.
        assert_eq!(scroll_for_drag(1000, 800., 20000., 0., 10., 730.), -19200.);
        assert_eq!(scroll_for_drag(1000, 800., 20000., 0., 10., 10.), 0.);
        assert_eq!(scroll_for_drag(1000, 800., 20000., 0., 10., 5000.), -19200.);
        assert_eq!(
            scroll_for_drag(1000, 800., 20000., -9600., 400., 760.),
            -19200.
        );
        assert_eq!(scroll_for_drag(1000, 800., 20000., -9600., 400., 40.), 0.);
    }

    #[test]
    fn dragging_a_short_file_uses_the_travel_the_slider_really_has() {
        // 100 lines in an 800 px panel: the slider only travels 120 px
        // (not 720), so 120 px of pointer movement must reach the end.
        assert_eq!(scroll_for_drag(100, 800., 2000., 0., 50., 170.), -1200.);
        assert_eq!(scroll_for_drag(100, 800., 2000., 0., 50., 110.), -600.);
        assert_eq!(scroll_for_drag(100, 800., 2000., 0., 50., 50.), 0.);
    }

    #[test]
    fn the_slider_follows_the_pointer_one_to_one() {
        for (lines, editor_h) in [(1000, 20000.), (100, 2000.), (300, 6000.)] {
            let before = layout(lines, 800., editor_h, -300.);
            let after_y = scroll_for_drag(lines, 800., editor_h, -300., 100., 130.);
            let after = layout(lines, 800., editor_h, after_y);
            assert!(
                (after.slider_top - before.slider_top - 30.).abs() < 0.01,
                "{lines} lines: slider moved {}",
                after.slider_top - before.slider_top
            );
        }
    }

    #[test]
    fn dragging_never_produces_nan() {
        for (lines, editor_h) in [(0, 800.), (10, 800.), (10, 0.)] {
            let y = scroll_for_drag(lines, 800., editor_h, 0., 0., 300.);
            assert!(y.is_finite());
            assert_eq!(y, 0.);
        }
    }

    #[test]
    fn huge_file_stays_finite() {
        let l = layout(1_000_000, 800., 20_000_000., -5_000_000.);
        assert!(finite(&l));
        assert!(l.slider_top + l.slider_h <= 800.);
    }
}
