//! Merge a snapshot row into style runs for shaping and painting.

use ms_term_core::{CellView, Rgb8};
use unicode_width::UnicodeWidthChar;

/// A run of consecutive cells that share one style.
#[derive(Clone, Debug, PartialEq)]
pub struct StyleRun {
    pub col: u16,
    pub text: String,
    pub fg: Rgb8,
    pub bg: Rgb8,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    /// Part of the current search match. Part of the style so a match never
    /// merges with its neighbours, whatever colours they happen to have.
    pub search_match: bool,
}

/// Colours of the current search match.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SearchColors {
    pub bg: Rgb8,
    pub fg: Rgb8,
}

/// Whichever of `light` and `dark` contrasts more with `bg` (WCAG contrast ratio).
pub fn readable_on(bg: Rgb8, light: Rgb8, dark: Rgb8) -> Rgb8 {
    fn luminance(c: Rgb8) -> f32 {
        let lin = |v: u8| {
            let v = f32::from(v) / 255.;
            if v <= 0.03928 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * lin(c.r) + 0.7152 * lin(c.g) + 0.0722 * lin(c.b)
    }
    let contrast = |a: Rgb8| {
        let (x, y) = (luminance(a), luminance(bg));
        (x.max(y) + 0.05) / (x.min(y) + 0.05)
    };
    if contrast(light) >= contrast(dark) {
        light
    } else {
        dark
    }
}

/// Number of columns a run covers: each char is 2 columns when wide, else 1.
pub fn run_end_col(run: &StyleRun) -> u16 {
    let width: usize = run
        .text
        .chars()
        .map(|c| UnicodeWidthChar::width(c).unwrap_or(1).max(1))
        .sum();
    run.col + width as u16
}

/// Split a run into pieces that can be shaped separately: each wide char
/// alone (it spans two columns), narrow chars grouped. Returns `(col, text)`.
pub fn run_segments(run: &StyleRun) -> Vec<(u16, String)> {
    let mut out: Vec<(u16, String)> = Vec::new();
    let mut col = run.col;
    let mut narrow: Option<(u16, String)> = None;
    for c in run.text.chars() {
        let w = UnicodeWidthChar::width(c).unwrap_or(1).max(1) as u16;
        if w > 1 {
            out.extend(narrow.take());
            out.push((col, c.to_string()));
        } else {
            narrow.get_or_insert_with(|| (col, String::new())).1.push(c);
        }
        col += w;
    }
    out.extend(narrow);
    out
}

/// Merge consecutive cells with identical style. `wide_spacer` cells are
/// skipped (the wide cell before them already covers two columns).
/// `inverse` swaps fg and bg; `selected` replaces bg with `selection`; a
/// search match then overrides both with `search` (also when selected or inverse).
pub fn row_runs(cells: &[CellView], selection: Rgb8, search: SearchColors) -> Vec<StyleRun> {
    let mut runs: Vec<StyleRun> = Vec::new();
    for (i, cell) in cells.iter().enumerate() {
        if cell.wide_spacer {
            continue;
        }
        let (mut fg, mut bg) = if cell.inverse {
            (cell.bg, cell.fg)
        } else {
            (cell.fg, cell.bg)
        };
        if cell.selected {
            bg = selection;
        }
        if cell.search_match {
            (fg, bg) = (search.fg, search.bg);
        }
        match runs.last_mut() {
            Some(r)
                if r.fg == fg
                    && r.bg == bg
                    && r.bold == cell.bold
                    && r.italic == cell.italic
                    && r.underline == cell.underline
                    && r.search_match == cell.search_match =>
            {
                r.text.push(cell.ch);
            }
            _ => runs.push(StyleRun {
                col: i as u16,
                text: cell.ch.to_string(),
                fg,
                bg,
                bold: cell.bold,
                italic: cell.italic,
                underline: cell.underline,
                search_match: cell.search_match,
            }),
        }
    }
    runs
}

#[cfg(test)]
mod tests {
    use super::*;

    const RED: Rgb8 = Rgb8 { r: 255, g: 0, b: 0 };
    const BLUE: Rgb8 = Rgb8 { r: 0, g: 0, b: 255 };
    const BLACK: Rgb8 = Rgb8 { r: 0, g: 0, b: 0 };
    const WHITE: Rgb8 = Rgb8 {
        r: 255,
        g: 255,
        b: 255,
    };
    const SEL: Rgb8 = Rgb8 { r: 9, g: 9, b: 9 };
    const ACCENT: Rgb8 = Rgb8 {
        r: 10,
        g: 120,
        b: 200,
    };
    const SEARCH: SearchColors = SearchColors {
        bg: ACCENT,
        fg: WHITE,
    };

    fn cell(ch: char, fg: Rgb8) -> CellView {
        CellView {
            ch,
            fg,
            bg: BLACK,
            bold: false,
            italic: false,
            underline: false,
            inverse: false,
            wide: false,
            wide_spacer: false,
            hyperlink: None,
            selected: false,
            search_match: false,
        }
    }

    #[test]
    fn merges_same_style() {
        let runs = row_runs(&[cell('a', WHITE), cell('b', WHITE)], SEL, SEARCH);
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].text, "ab");
        assert_eq!(runs[0].col, 0);
    }

    #[test]
    fn splits_on_colour_change() {
        let runs = row_runs(&[cell('a', RED), cell('b', BLUE)], SEL, SEARCH);
        assert_eq!(runs.len(), 2);
        assert_eq!((runs[0].col, runs[1].col), (0, 1));
    }

    #[test]
    fn wide_char_skips_spacer() {
        let mut wide = cell('日', WHITE);
        wide.wide = true;
        let mut spacer = cell(' ', WHITE);
        spacer.wide_spacer = true;
        let runs = row_runs(&[wide, spacer, cell('x', WHITE)], SEL, SEARCH);
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].text, "日x");
        assert_eq!(runs[0].col, 0);
        assert_eq!(run_end_col(&runs[0]), 3);
    }

    #[test]
    fn segments_isolate_wide_chars() {
        let run = StyleRun {
            col: 2,
            text: "a日bc".into(),
            fg: WHITE,
            bg: BLACK,
            bold: false,
            italic: false,
            underline: false,
            search_match: false,
        };
        assert_eq!(
            run_segments(&run),
            vec![
                (2, "a".to_string()),
                (3, "日".to_string()),
                (5, "bc".to_string())
            ]
        );
    }

    #[test]
    fn inverse_swaps_colours() {
        let mut c = cell('a', RED);
        c.inverse = true;
        let runs = row_runs(&[c], SEL, SEARCH);
        assert_eq!(runs[0].fg, BLACK);
        assert_eq!(runs[0].bg, RED);
    }

    #[test]
    fn selected_uses_selection_bg() {
        let mut c = cell('a', RED);
        c.selected = true;
        let runs = row_runs(&[c], SEL, SEARCH);
        assert_eq!(runs[0].bg, SEL);
        assert_eq!(runs[0].fg, RED);
    }

    #[test]
    fn search_match_uses_search_colours() {
        let mut c = cell('a', RED);
        c.search_match = true;
        let runs = row_runs(&[c], SEL, SEARCH);
        assert_eq!((runs[0].fg, runs[0].bg), (WHITE, ACCENT));
        assert!(runs[0].search_match);
    }

    #[test]
    fn search_match_wins_over_selected_and_inverse() {
        let mut c = cell('a', RED);
        c.search_match = true;
        c.selected = true;
        c.inverse = true;
        let runs = row_runs(&[c], SEL, SEARCH);
        assert_eq!((runs[0].fg, runs[0].bg), (WHITE, ACCENT));
    }

    #[test]
    fn search_match_is_a_style_change_even_with_identical_colours() {
        // The neighbours already look exactly like a match; they must still
        // be separate runs so the match boundary is explicit.
        let mut plain = cell('a', WHITE);
        plain.bg = ACCENT;
        let mut hit = cell('b', RED);
        hit.search_match = true;
        let runs = row_runs(&[plain.clone(), hit, plain], SEL, SEARCH);
        assert_eq!(runs.len(), 3);
        assert_eq!(
            runs.iter().map(|r| r.search_match).collect::<Vec<_>>(),
            [false, true, false]
        );
    }

    #[test]
    fn adjacent_match_cells_merge() {
        let mut a = cell('a', RED);
        a.search_match = true;
        let mut b = cell('b', BLUE);
        b.search_match = true;
        let runs = row_runs(&[a, b], SEL, SEARCH);
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].text, "ab");
    }

    #[test]
    fn readable_on_picks_the_higher_contrast() {
        assert_eq!(readable_on(BLACK, WHITE, BLACK), WHITE);
        assert_eq!(readable_on(WHITE, WHITE, BLACK), BLACK);
        let bright_yellow = Rgb8 {
            r: 250,
            g: 220,
            b: 40,
        };
        assert_eq!(readable_on(bright_yellow, WHITE, BLACK), BLACK);
        assert_eq!(readable_on(ACCENT, WHITE, BLACK), WHITE);
    }

    #[test]
    fn empty_row_has_no_runs_beyond_blank() {
        let row = vec![cell(' ', WHITE); 10];
        let runs = row_runs(&row, SEL, SEARCH);
        assert!(runs.iter().all(|r| r.text.trim().is_empty()));
        assert_eq!(runs.len(), 1);
    }
}
