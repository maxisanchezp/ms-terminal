//! Scrollback search on top of `alacritty_terminal`'s regex search.
//!
//! Coordinates: the current match is kept in grid coordinates (negative lines
//! are scrollback). New output shifts those coordinates, so every operation
//! that can change the grid is wrapped by `reconcile_search`, which shifts the
//! match by the number of lines that moved into history and re-verifies the
//! text under it, dropping the match on any mismatch.

use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Boundary, Column, Direction, Line, Point, Side};
use alacritty_terminal::term::TermMode;
use alacritty_terminal::term::search::RegexSearch;

use crate::core::TerminalCore;
use crate::selection::GridPoint;

/// A search hit.
///
/// `start`/`end` are viewport-relative (row 0 = top visible row) as of the
/// moment `search` returned, i.e. after the display was scrolled to show the
/// match; rows are clamped to the viewport (a match wrapped across rows may
/// end below it). `line_offset` is the absolute grid line of the match start
/// (negative = scrollback).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SearchMatch {
    pub start: GridPoint,
    pub end: GridPoint,
    pub line_offset: i32,
}

/// Longest match (in bytes of text) that is re-verified after each feed.
/// A longer one is dropped on the next grid change instead of being rebuilt
/// under the reader lock every time.
pub(crate) const MAX_VERIFY_BYTES: usize = 4096;

/// Cells a match may span and still be verified: the text length bound plus
/// room for the blanks that trailing-space trimming removes from each row.
const MAX_VERIFY_CELLS: usize = 4 * MAX_VERIFY_BYTES;

/// Length and hash of the matched text; stands in for the text itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Fingerprint {
    len: usize,
    hash: u64,
}

impl Fingerprint {
    fn of(text: &str) -> Self {
        use std::hash::{DefaultHasher, Hasher};
        let mut h = DefaultHasher::new();
        h.write(text.as_bytes());
        Self {
            len: text.len(),
            hash: h.finish(),
        }
    }
}

/// The current match, in grid coordinates, plus a fingerprint of the text it
/// covered when found.
#[derive(Clone, Debug)]
pub(crate) struct Current {
    start: Point,
    end: Point,
    text: Fingerprint,
}

struct Cached {
    query: String,
    regex_mode: bool,
    regex: RegexSearch,
}

#[derive(Default)]
pub(crate) struct SearchState {
    cache: Option<Cached>,
    pub(crate) current: Option<Current>,
}

impl SearchState {
    /// True when `p` (grid coordinates) is inside the current match.
    pub(crate) fn contains(&self, line: i32, col: usize) -> bool {
        self.current.as_ref().is_some_and(|c| {
            let p = Point::new(Line(line), Column(col));
            p >= c.start && p <= c.end
        })
    }
}

/// Dimensions that invalidate grid coordinates when they change.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct GridShape {
    cols: usize,
    rows: usize,
    history: usize,
    alt: bool,
}

/// Regex source for the query: verbatim in regex mode, escaped otherwise.
/// `None` for an empty query.
fn build_pattern(query: &str, regex: bool) -> Option<String> {
    if query.is_empty() {
        return None;
    }
    if regex {
        return Some(query.to_string());
    }
    let mut out = String::with_capacity(query.len() * 2);
    for c in query.chars() {
        if "\\.+*?()|[]{}^$#&-~".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    Some(out)
}

/// Whether the query compiles (always true for a non-empty literal query).
/// Lets the UI tell "invalid pattern" apart from "no matches".
pub fn pattern_is_valid(query: &str, regex: bool) -> bool {
    build_pattern(query, regex).is_some_and(|p| RegexSearch::new(&p).is_ok())
}

impl TerminalCore {
    /// Find the next match and make it the current one.
    ///
    /// `forward` means toward newer output (bottom); `false` is toward older.
    /// Without a current match the search starts at the bottom of the visible
    /// screen. With one, it advances past it (and wraps over the whole
    /// scrollback + screen, so a lone match is found again). When the query or
    /// mode changed since the last search, it restarts from the current
    /// match's start, including it, instead. An empty or invalid query returns
    /// `None` and only clears the current match. The display is scrolled only
    /// if the match is not already visible.
    pub fn search(&mut self, query: &str, regex: bool, forward: bool) -> Option<SearchMatch> {
        let Some(pattern) = build_pattern(query, regex) else {
            self.search.current = None;
            return None;
        };
        let changed = self
            .search
            .cache
            .as_ref()
            .is_none_or(|c| c.query != query || c.regex_mode != regex);
        if changed {
            match RegexSearch::new(&pattern) {
                Ok(r) => {
                    self.search.cache = Some(Cached {
                        query: query.to_string(),
                        regex_mode: regex,
                        regex: r,
                    });
                }
                Err(_) => {
                    self.search.current = None;
                    return None;
                }
            }
        }

        let term = &self.term;
        let (origin, side) = match &self.search.current {
            Some(c) if changed => (c.start, Side::Left),
            Some(c) if forward => (c.end.add(term, Boundary::None, 1), Side::Left),
            Some(c) => (c.start.sub(term, Boundary::None, 1), Side::Right),
            None => {
                let line =
                    Line(term.screen_lines() as i32 - 1 - term.grid().display_offset() as i32);
                (
                    Point::new(line, term.last_column()),
                    if forward { Side::Left } else { Side::Right },
                )
            }
        };
        let direction = if forward {
            Direction::Right
        } else {
            Direction::Left
        };
        let regex = &mut self.search.cache.as_mut()?.regex;
        let Some(found) = term.search_next(regex, origin, direction, side, None) else {
            self.search.current = None;
            return None;
        };
        let (start, end) = (*found.start(), *found.end());
        let text = Fingerprint::of(&term.bounds_to_string(start, end));
        self.search.current = Some(Current { start, end, text });
        self.term.scroll_to_point(start);

        let offset = self.term.grid().display_offset() as i32;
        let rows = self.term.screen_lines() as i32;
        let to_view = |p: Point| GridPoint {
            row: (p.line.0 + offset).clamp(0, rows - 1) as u16,
            col: p.column.0 as u16,
        };
        Some(SearchMatch {
            start: to_view(start),
            end: to_view(end),
            line_offset: start.line.0,
        })
    }

    /// Remove the highlight and the compiled-regex cache. Does not scroll.
    pub fn clear_search(&mut self) {
        self.search = SearchState::default();
    }

    pub(crate) fn grid_shape(&self) -> GridShape {
        GridShape {
            cols: self.term.columns(),
            rows: self.term.screen_lines(),
            history: self.term.history_size(),
            alt: self.term.mode().contains(TermMode::ALT_SCREEN),
        }
    }

    /// Keep the current match on its text after the grid changed from `before`.
    ///
    /// Dropped on resize/reflow, alt-screen switch and when history shrank
    /// (`CSI 3 J`, RIS). Otherwise shifted by the lines that entered history.
    /// With a full history the shift is unknowable (old lines are discarded),
    /// so the match survives only if the text at its old coordinates is
    /// unchanged. Always re-verified against the grid; never out of range.
    pub(crate) fn reconcile_search(&mut self, before: GridShape) {
        let Some(cur) = self.search.current.take() else {
            return;
        };
        let after = self.grid_shape();
        if after.alt != before.alt
            || after.cols != before.cols
            || after.rows != before.rows
            || after.history < before.history
        {
            return;
        }
        let grew = (after.history - before.history) as i32;
        let shift = |p: Point| Point::new(p.line - grew, p.column);
        let moved = Current {
            start: shift(cur.start),
            end: shift(cur.end),
            text: cur.text,
        };
        if self.match_is_intact(&moved) {
            self.search.current = Some(moved);
        }
    }

    /// A match too long to rebuild cheaply is treated as gone (never marked
    /// unverified).
    fn span_is_verifiable(&self, c: &Current) -> bool {
        let rows = usize::try_from(c.end.line.0 - c.start.line.0).unwrap_or(usize::MAX);
        c.text.len <= MAX_VERIFY_BYTES
            && rows.saturating_add(1).saturating_mul(self.term.columns()) <= MAX_VERIFY_CELLS
    }

    fn match_is_intact(&self, c: &Current) -> bool {
        let top = self.term.topmost_line();
        let bottom = self.term.bottommost_line();
        let cols = self.term.columns();
        let ok = |p: Point| p.line >= top && p.line <= bottom && p.column.0 < cols;
        ok(c.start)
            && ok(c.end)
            && c.start <= c.end
            && self.span_is_verifiable(c)
            && Fingerprint::of(&self.term.bounds_to_string(c.start, c.end)) == c.text
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::palette::Palette;
    use crate::snapshot::ScreenSnapshot;

    fn core() -> TerminalCore {
        TerminalCore::new(20, 5, 100)
    }
    fn snap(t: &TerminalCore) -> ScreenSnapshot {
        t.snapshot(&Palette::default_dark())
    }
    fn lines(t: &mut TerminalCore, n: usize) {
        for i in 0..n {
            t.feed(format!("line {i}\r\n").as_bytes());
        }
    }
    /// Characters of all cells flagged `search_match`, in reading order.
    fn marked(t: &TerminalCore) -> String {
        snap(t)
            .cells
            .iter()
            .flatten()
            .filter(|c| c.search_match && !c.wide_spacer)
            .map(|c| c.ch)
            .collect()
    }
    fn offset(t: &TerminalCore) -> usize {
        snap(t).display_offset
    }

    #[test]
    fn finds_match_in_scrollback() {
        let mut t = core();
        lines(&mut t, 30);
        let m = t.search("line 3", false, false).expect("match");
        assert!(offset(&t) > 0);
        assert!(m.line_offset < 0);
        assert_eq!(marked(&t), "line 3");
    }

    #[test]
    fn next_moves_and_wraps() {
        let mut t = core();
        t.feed(b"foo 1\r\nbar\r\nfoo 2\r\nbar\r\n");
        let a = t.search("foo", false, false).unwrap();
        let b = t.search("foo", false, false).unwrap();
        let c = t.search("foo", false, false).unwrap();
        assert_ne!(a.line_offset, b.line_offset);
        assert_eq!(a.line_offset, c.line_offset, "older search wraps around");
        assert!(a.line_offset > b.line_offset, "first hit is the newest");
        let d = t.search("foo", false, true).unwrap();
        assert_eq!(d.line_offset, b.line_offset, "forward goes back to newer");
        let e = t.search("foo", false, true).unwrap();
        assert_eq!(e.line_offset, a.line_offset);
    }

    #[test]
    fn single_match_is_found_again() {
        let mut t = core();
        t.feed(b"only one here\r\n");
        let a = t.search("only", false, false).unwrap();
        let b = t.search("only", false, false).unwrap();
        assert_eq!(a, b);
        let c = t.search("only", false, true).unwrap();
        assert_eq!(a.line_offset, c.line_offset);
    }

    #[test]
    fn literal_escapes() {
        let mut t = core();
        t.feed(b"abc\r\n");
        assert!(t.search("a.c", false, false).is_none());
        assert!(t.search("a.c", true, false).is_some());
        t.feed(b"a.c (x)\r\n");
        assert!(t.search("a.c", false, false).is_some());
        assert_eq!(marked(&t), "a.c");
        assert!(t.search("(x)", false, false).is_some());
        assert_eq!(marked(&t), "(x)");
    }

    #[test]
    fn smart_case() {
        let mut t = core();
        t.feed(b"Hello\r\nhello\r\n");
        t.search("hello", false, false).unwrap();
        t.search("hello", false, false).unwrap();
        assert!(t.search("HELLO", false, false).is_none());
        let m = t.search("Hello", false, false).unwrap();
        assert_eq!(marked(&t), "Hello");
        let _ = m;
    }

    #[test]
    fn no_match_is_none_and_display_unchanged() {
        let mut t = core();
        lines(&mut t, 30);
        t.scroll_display(3);
        let before = offset(&t);
        assert!(t.search("zzz", false, false).is_none());
        assert_eq!(offset(&t), before);
        assert_eq!(marked(&t), "");
    }

    #[test]
    fn clear_removes_highlight() {
        let mut t = core();
        lines(&mut t, 30);
        t.search("line 3", false, false).unwrap();
        let off = offset(&t);
        t.clear_search();
        assert_eq!(marked(&t), "");
        assert_eq!(offset(&t), off, "clear does not scroll");
    }

    #[test]
    fn empty_and_invalid_query_clear_current_only() {
        let mut t = core();
        lines(&mut t, 30);
        t.search("line 3", false, false).unwrap();
        let off = offset(&t);
        assert!(t.search("", false, false).is_none());
        assert_eq!(marked(&t), "");
        assert_eq!(offset(&t), off);
        t.search("line 3", false, false).unwrap();
        assert!(t.search("(", true, false).is_none());
        assert_eq!(marked(&t), "");
        assert!(!pattern_is_valid("(", true));
        assert!(pattern_is_valid("(", false));
        assert!(!pattern_is_valid("", false));
    }

    #[test]
    fn visible_match_does_not_scroll() {
        let mut t = core();
        t.feed(b"alpha\r\nbeta\r\n");
        t.search("beta", false, false).unwrap();
        assert_eq!(offset(&t), 0);
        assert_eq!(marked(&t), "beta");
    }

    #[test]
    fn query_change_restarts_from_current_match() {
        let mut t = core();
        t.feed(b"aaa\r\nfoo bar\r\nzzz\r\nfoo baz\r\nqqq\r\n");
        let first = t.search("foo", false, false).unwrap(); // newest: "foo baz"
        let second = t.search("foo", false, false).unwrap(); // "foo bar"
        assert!(second.line_offset < first.line_offset);
        // Narrowed query includes the current match instead of jumping on.
        let narrowed = t.search("foo bar", false, false).unwrap();
        assert_eq!(narrowed.line_offset, second.line_offset);
        let widened = t.search("foo", false, false).unwrap();
        assert_eq!(widened.line_offset, second.line_offset);
    }

    #[test]
    fn wrapped_match_highlights_fully() {
        let mut t = TerminalCore::new(10, 5, 100);
        t.feed(b"abcdefghijklmnopqrst");
        let m = t.search("hijklm", false, false).unwrap();
        assert_eq!(marked(&t), "hijklm");
        assert_ne!(m.start.row, m.end.row);
        let s = snap(&t);
        assert!(
            s.cells[0][7].search_match && s.cells[0][9].search_match && !s.cells[0][6].search_match
        );
        assert!(s.cells[1][0].search_match && s.cells[1][2].search_match);
        assert!(!s.cells[1][3].search_match);
    }

    #[test]
    fn match_survives_new_output_while_scrolled_back() {
        let mut t = core();
        lines(&mut t, 30);
        t.search("line 3", false, false).unwrap();
        t.feed(b"new a\r\nnew b\r\nnew c\r\n");
        assert_eq!(marked(&t), "line 3");
        // and a follow-up search still advances from the shifted match
        let again = t.search("line 3", false, false).unwrap();
        assert!(again.line_offset < 0);
        assert_eq!(marked(&t), "line 3");
    }

    #[test]
    fn full_history_never_marks_wrong_text() {
        let mut t = TerminalCore::new(20, 5, 10);
        lines(&mut t, 40);
        t.search("line 3", false, false).unwrap();
        assert_eq!(marked(&t), "line 3");
        for i in 0..40 {
            t.feed(format!("out {i}\r\n").as_bytes());
            let m = marked(&t);
            assert!(m.is_empty() || m == "line 3", "wrong highlight: {m:?}");
        }
        assert_eq!(marked(&t), "", "scrolled out of history");
        assert!(t.search("line 3", false, false).is_none());
    }

    #[test]
    fn clear_scrollback_drops_highlight() {
        let mut t = core();
        lines(&mut t, 30);
        t.search("line 3", false, false).unwrap();
        t.feed(b"\x1b[3J");
        assert_eq!(marked(&t), "");
    }

    #[test]
    fn ris_drops_highlight() {
        let mut t = core();
        lines(&mut t, 30);
        t.search("line 3", false, false).unwrap();
        t.feed(b"\x1bc");
        assert_eq!(marked(&t), "");
    }

    #[test]
    fn resize_drops_highlight_without_panic() {
        let mut t = core();
        lines(&mut t, 30);
        t.search("line 3", false, false).unwrap();
        for (c, r) in [(1, 1), (40, 3), (5, 20), (20, 5)] {
            t.resize(c, r);
            assert_eq!(marked(&t), "");
        }
        let _ = t.search("line 3", false, false);
    }

    #[test]
    fn alt_screen_search_and_switch_back() {
        let mut t = core();
        lines(&mut t, 30);
        t.feed(b"\x1b[?1049h\x1b[Halt screen text");
        let m = t.search("screen", false, false).unwrap();
        assert_eq!(m.line_offset, 0);
        assert_eq!(marked(&t), "screen");
        assert!(
            t.search("line 3", false, false).is_none(),
            "no scrollback in alt"
        );
        t.search("screen", false, false).unwrap();
        t.feed(b"\x1b[?1049l");
        assert_eq!(marked(&t), "");
        assert!(t.search("line 3", false, false).is_some());
    }

    #[test]
    fn overwritten_text_drops_highlight() {
        let mut t = core();
        t.feed(b"hello world");
        t.search("world", false, false).unwrap();
        t.feed(b"\r\x1b[2K");
        assert_eq!(marked(&t), "");
    }

    #[test]
    fn match_is_marked_when_selected_or_inverse() {
        let mut t = core();
        t.feed(b"\x1b[7mhello\x1b[0m");
        t.search("hello", false, false).unwrap();
        t.start_selection(GridPoint { row: 0, col: 0 }, crate::SelectionKind::Simple);
        t.update_selection(GridPoint { row: 0, col: 4 });
        let c = &snap(&t).cells[0][0];
        assert!(c.search_match && c.selected && c.inverse);
    }

    #[test]
    fn empty_matching_regex_terminates() {
        let mut t = core();
        t.feed(b"abc\r\n");
        // Neither hangs: a pattern that only matches empty finds nothing, and
        // `.*` finds the (blank-padded) first row.
        assert!(t.search("x*", true, false).is_none());
        let m = t.search(".*", true, true).expect("`.*` matches a row");
        assert_eq!((m.start.row, m.start.col, m.line_offset), (0, 0, 0));
    }

    #[test]
    fn multi_line_match_survives_feeds_and_drops_when_overwritten() {
        let mut t = TerminalCore::new(20, 12, 100);
        // 45 chars wrap over three rows: one match spanning several lines.
        t.feed("x".repeat(45).as_bytes());
        t.feed(b"\r\n");
        t.search(&"x".repeat(45), false, false)
            .expect("wrapped match");
        assert_eq!(marked(&t).len(), 45);
        t.feed(b"a\r\nb\r\n");
        assert_eq!(marked(&t), "x".repeat(45), "shifted with the scroll");
        // Overwrite the first cell of the match's first row.
        let first = t.search(&"x".repeat(45), false, false);
        assert!(first.is_some());
        t.feed(b"\x1b[H");
        t.feed(b"Z");
        assert_eq!(marked(&t), "", "changed text drops the highlight");
    }

    #[test]
    fn match_over_the_verify_bound_is_not_verifiable() {
        // The regex engine cannot find literals this long, so build the
        // `Current` directly: the bound is on what reconcile re-checks.
        let t = TerminalCore::new(200, 40, 1000);
        let cur = |len: usize, end_line: i32| Current {
            start: Point::new(Line(0), Column(0)),
            end: Point::new(Line(end_line), Column(5)),
            text: Fingerprint { len, hash: 0 },
        };
        assert!(t.span_is_verifiable(&cur(MAX_VERIFY_BYTES, 3)));
        assert!(!t.span_is_verifiable(&cur(MAX_VERIFY_BYTES + 1, 3)));
        // 200 cols x 100 rows exceeds the cell bound even for short text.
        assert!(!t.span_is_verifiable(&cur(10, 100)));
    }

    /// Worst-case timing with 10k lines of scrollback and no match.
    #[test]
    #[ignore = "timing probe: cargo test -p ms-term-core --release -- --ignored --nocapture"]
    fn perf_10k_lines() {
        let mut t = TerminalCore::new(120, 40, 10_000);
        for i in 0..12_000 {
            t.feed(format!("line {i} some filler text to make the row longer abc\r\n").as_bytes());
        }
        for (q, re) in [("zzzz", false), ("l.ne \\d+9999", true), ("line 1", false)] {
            let s = std::time::Instant::now();
            let r = t.search(q, re, false);
            eprintln!("{q:?} regex={re} -> {:?} in {:?}", r.is_some(), s.elapsed());
            let s = std::time::Instant::now();
            let _ = t.search(q, re, false);
            eprintln!("  second call {:?}", s.elapsed());
        }
    }
}
