//! Pure helpers for mouse handling in the terminal view.

use ms_term_core::{GridPoint, SelectionKind};

/// Largest number of lines one wheel event may scroll.
pub const MAX_WHEEL_LINES: i32 = 50;

/// The cell under a point given relative to the grid origin, clamped to the grid.
pub fn cell_at(x: f32, y: f32, cell_w: f32, cell_h: f32, cols: u16, rows: u16) -> GridPoint {
    let index = |offset: f32, step: f32, count: u16| -> u16 {
        let n = (offset / step).floor();
        if n.is_finite() && n > 0.0 {
            (n as u16).min(count.saturating_sub(1))
        } else {
            0
        }
    };
    GridPoint {
        row: index(y, cell_h, rows),
        col: index(x, cell_w, cols),
    }
}

/// Add `delta` (in lines, positive = up) to the carried fraction and return
/// the whole lines to scroll, clamped to `MAX_WHEEL_LINES` either way. The
/// fractional remainder stays in `carry`.
pub fn take_wheel_lines(carry: &mut f32, delta: f32) -> i32 {
    let total = *carry + delta;
    let whole = (total.trunc() as i32).clamp(-MAX_WHEEL_LINES, MAX_WHEEL_LINES);
    *carry = total - whole as f32;
    whole
}

/// The absolute grid line (negative = scrollback) of a viewport row.
pub fn absolute_line(row: u16, display_offset: usize) -> i32 {
    i32::from(row) - i32::try_from(display_offset).unwrap_or(i32::MAX)
}

/// Lines to autoscroll while selecting: `+1` toward history when the pointer
/// is above `top`, `-1` when below `bottom`, `0` inside.
pub fn autoscroll_lines(y: f32, top: f32, bottom: f32) -> i32 {
    if y < top {
        1
    } else if y > bottom {
        -1
    } else {
        0
    }
}

/// What a click with this click count selects.
pub fn selection_kind(click_count: usize) -> SelectionKind {
    match click_count {
        0 | 1 => SelectionKind::Simple,
        2 => SelectionKind::Word,
        _ => SelectionKind::Line,
    }
}

/// Only web and file links are ever handed to `xdg-open`.
pub fn is_openable_url(url: &str) -> bool {
    url.split_once("://").is_some_and(|(scheme, _)| {
        ["http", "https", "file"]
            .iter()
            .any(|ok| scheme.eq_ignore_ascii_case(ok))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;

    #[test]
    fn cell_at_floors_into_the_grid() {
        assert_eq!(
            cell_at(25.0, 40.0, 10.0, 20.0, 80, 24),
            GridPoint { row: 2, col: 2 }
        );
    }

    #[test]
    fn cell_at_clamps_outside_the_grid() {
        assert_eq!(
            cell_at(-5.0, -1.0, 10.0, 20.0, 80, 24),
            GridPoint { row: 0, col: 0 }
        );
        assert_eq!(
            cell_at(9999.0, 9999.0, 10.0, 20.0, 80, 24),
            GridPoint { row: 23, col: 79 }
        );
    }

    #[test]
    fn cell_at_tolerates_degenerate_input() {
        assert_eq!(
            cell_at(5.0, 5.0, 0.0, 0.0, 80, 24),
            GridPoint { row: 0, col: 0 }
        );
        assert_eq!(
            cell_at(5.0, 5.0, 10.0, 10.0, 0, 0),
            GridPoint { row: 0, col: 0 }
        );
    }

    #[test]
    fn wheel_lines_truncate_and_carry_the_fraction() {
        let mut carry = 0.0;
        assert_eq!(take_wheel_lines(&mut carry, 0.6), 0);
        assert_eq!(take_wheel_lines(&mut carry, 0.6), 1);
        assert!((carry - 0.2).abs() < 1e-5);
        assert_eq!(take_wheel_lines(&mut carry, -2.4), -2);
    }

    #[test]
    fn wheel_lines_are_clamped_to_fifty() {
        let mut carry = 0.0;
        assert_eq!(take_wheel_lines(&mut carry, 400.0), 50);
        assert_eq!(take_wheel_lines(&mut carry, -400.0), -50);
        assert_eq!(take_wheel_lines(&mut carry, 3.0), 3);
    }

    #[test]
    fn absolute_line_cases() {
        assert_eq!(absolute_line(3, 0), 3);
        assert_eq!(absolute_line(0, 5), -5);
        assert_eq!(absolute_line(4, 2), 2);
    }

    #[test]
    fn autoscroll_lines_cases() {
        assert_eq!(autoscroll_lines(-1.0, 0.0, 100.0), 1);
        assert_eq!(autoscroll_lines(101.0, 0.0, 100.0), -1);
        assert_eq!(autoscroll_lines(0.0, 0.0, 100.0), 0);
        assert_eq!(autoscroll_lines(50.0, 0.0, 100.0), 0);
        assert_eq!(autoscroll_lines(100.0, 0.0, 100.0), 0);
    }

    #[test]
    fn click_count_picks_the_selection_kind() {
        assert_eq!(selection_kind(1), SelectionKind::Simple);
        assert_eq!(selection_kind(2), SelectionKind::Word);
        assert_eq!(selection_kind(3), SelectionKind::Line);
        assert_eq!(selection_kind(0), SelectionKind::Simple);
    }

    #[test]
    fn only_web_and_file_urls_open() {
        assert!(is_openable_url("http://example.com"));
        assert!(is_openable_url("https://example.com/a?b=c"));
        assert!(is_openable_url("HTTPS://example.com"));
        assert!(is_openable_url("file:///home/me/a.txt"));
        assert!(!is_openable_url("javascript:alert(1)"));
        assert!(!is_openable_url("ssh://host"));
        assert!(!is_openable_url("-oProxyCommand=x"));
        assert!(!is_openable_url("example.com"));
        assert!(!is_openable_url(""));
    }
}
