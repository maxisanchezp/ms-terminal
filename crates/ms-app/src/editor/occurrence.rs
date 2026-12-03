//! Pure text helpers for select-next-occurrence.

use std::ops::Range;

/// Selections added by Ctrl+D. The kit only exposes the primary selection, so
/// the extra ones are remembered here and trusted only while the primary
/// selection and the text length still match.
#[derive(Clone, Debug, PartialEq)]
pub struct Occurrences {
    pub primary: Range<usize>,
    pub text_len: usize,
    pub selected: Vec<Range<usize>>,
}

#[derive(Default)]
pub struct OccurrenceTracker(Option<Occurrences>);

impl OccurrenceTracker {
    /// Take the tracked selections if they still describe the editor.
    pub fn take_valid(&mut self, primary: &Range<usize>, text_len: usize) -> Option<Occurrences> {
        self.0
            .take()
            .filter(|o| o.primary == *primary && o.text_len == text_len)
    }

    pub fn set(&mut self, o: Option<Occurrences>) {
        self.0 = o;
    }

    /// Forget everything (Escape, any edit).
    pub fn reset(&mut self) {
        self.0 = None;
    }
}

/// First match of `needle` at or after byte offset `after`, wrapping to the
/// start of `text`. Case-sensitive and literal. `after` may sit inside a
/// multibyte char (it moves forward to the next boundary); an empty needle
/// matches nothing.
pub fn next_occurrence(text: &str, needle: &str, after: usize) -> Option<Range<usize>> {
    if needle.is_empty() {
        return None;
    }
    let mut after = after.min(text.len());
    while !text.is_char_boundary(after) {
        after += 1;
    }
    let found = text[after..]
        .find(needle)
        .map(|i| after + i)
        .or_else(|| text.find(needle))?;
    Some(found..found + needle.len())
}

/// The next match of `needle` after the newest selection (the last of
/// `selected`) that neither overlaps nor touches an already selected range,
/// wrapping around. The kit merges touching selections, so adjacent matches
/// are skipped. `None` when nothing is selectable.
pub fn next_selectable(
    text: &str,
    needle: &str,
    selected: &[Range<usize>],
) -> Option<Range<usize>> {
    if needle.is_empty() {
        return None;
    }
    let mut after = selected.last()?.end;
    // One lap visits at most this many non-overlapping matches.
    for _ in 0..=text.len() / needle.len() + 1 {
        let found = next_occurrence(text, needle, after)?;
        if !selected
            .iter()
            .any(|r| found.start <= r.end && r.start <= found.end)
        {
            return Some(found);
        }
        after = found.end;
    }
    None
}

/// The word (alphanumeric or `_`) containing byte `offset`, where `offset`
/// may also sit at the end of the word. `None` on whitespace or punctuation.
pub fn word_range_at(text: &str, offset: usize) -> Option<Range<usize>> {
    let is_word = |c: char| c.is_alphanumeric() || c == '_';
    let mut offset = offset.min(text.len());
    while !text.is_char_boundary(offset) {
        offset -= 1;
    }
    let start = offset
        - text[..offset]
            .chars()
            .rev()
            .take_while(|&c| is_word(c))
            .map(char::len_utf8)
            .sum::<usize>();
    let end = offset
        + text[offset..]
            .chars()
            .take_while(|&c| is_word(c))
            .map(char::len_utf8)
            .sum::<usize>();
    (start < end).then_some(start..end)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::single_range_in_vec_init)]
    use super::*;

    #[test]
    fn next_occurrence_after_offset() {
        assert_eq!(next_occurrence("ab ab ab", "ab", 1), Some(3..5));
    }

    #[test]
    fn next_occurrence_wraps() {
        assert_eq!(next_occurrence("ab ab", "ab", 4), Some(0..2));
    }

    #[test]
    fn next_occurrence_none() {
        assert_eq!(next_occurrence("abc", "x", 0), None);
    }

    #[test]
    fn next_occurrence_includes_match_starting_at_after() {
        assert_eq!(next_occurrence("ab ab", "ab", 3), Some(3..5));
    }

    #[test]
    fn next_occurrence_is_case_sensitive_and_literal() {
        assert_eq!(next_occurrence("Ab ab", "ab", 0), Some(3..5));
        assert_eq!(next_occurrence("a.c abc", "a.c", 1), Some(0..3));
        assert_eq!(next_occurrence("abc", "a.c", 0), None);
    }

    #[test]
    fn next_occurrence_empty_needle_is_none() {
        assert_eq!(next_occurrence("abc", "", 0), None);
        assert_eq!(next_occurrence("", "", 0), None);
    }

    #[test]
    fn next_occurrence_survives_non_char_boundary_offset() {
        // "é" is 2 bytes: offset 1 is inside it.
        assert_eq!(next_occurrence("éa éa", "éa", 1), Some(4..7));
        assert_eq!(next_occurrence("éa", "éa", 1), Some(0..3));
    }

    #[test]
    fn next_occurrence_offset_past_end_wraps() {
        assert_eq!(next_occurrence("ab", "ab", 99), Some(0..2));
    }

    #[test]
    fn word_range_at_inside_word() {
        assert_eq!(word_range_at("foo bar_1", 5), Some(4..9));
    }

    #[test]
    fn word_range_at_word_end_and_start() {
        assert_eq!(word_range_at("foo bar", 3), Some(0..3));
        assert_eq!(word_range_at("foo bar", 4), Some(4..7));
        assert_eq!(word_range_at("foo", 3), Some(0..3));
    }

    #[test]
    fn word_range_at_whitespace_is_none() {
        assert_eq!(word_range_at("foo  bar", 4), None);
        assert_eq!(word_range_at("", 0), None);
        assert_eq!(word_range_at("a + b", 2), None);
    }

    #[test]
    fn word_range_at_multibyte() {
        assert_eq!(word_range_at("héllo wörld", 2), Some(0..6));
        assert_eq!(word_range_at("héllo wörld", 6), Some(0..6));
        assert_eq!(word_range_at("héllo wörld", 9), Some(7..13));
        // inside a multibyte char
        assert_eq!(word_range_at("héllo", 2), Some(0..6));
    }

    fn tracked() -> OccurrenceTracker {
        let mut t = OccurrenceTracker::default();
        t.set(Some(Occurrences {
            primary: 0..2,
            text_len: 10,
            selected: vec![0..2, 5..7],
        }));
        t
    }

    #[test]
    fn tracker_returns_state_when_primary_and_length_match() {
        let mut t = tracked();
        assert_eq!(
            t.take_valid(&(0..2), 10).unwrap().selected,
            vec![0..2, 5..7]
        );
    }

    #[test]
    fn tracker_drops_state_when_primary_or_length_differ() {
        assert!(tracked().take_valid(&(1..3), 10).is_none());
        assert!(tracked().take_valid(&(0..2), 11).is_none());
    }

    #[test]
    fn tracker_reset_clears_state() {
        let mut t = tracked();
        t.reset();
        assert!(t.take_valid(&(0..2), 10).is_none());
    }

    #[test]
    fn selectable_skips_adjacent_match() {
        assert_eq!(next_selectable("abab", "ab", &[0..2]), None);
    }

    #[test]
    fn selectable_skips_adjacent_then_finds_next() {
        assert_eq!(next_selectable("abab ab", "ab", &[0..2]), Some(5..7));
    }

    #[test]
    fn selectable_wraps_around() {
        assert_eq!(next_selectable("ab x ab", "ab", &[5..7]), Some(0..2));
    }

    #[test]
    fn selectable_none_when_all_selected() {
        assert_eq!(next_selectable("ab x ab", "ab", &[0..2, 5..7]), None);
        assert_eq!(next_selectable("ab", "ab", &[0..2]), None);
    }

    #[test]
    fn selectable_is_bounded_on_long_repeated_text() {
        let text = "a".repeat(10_000);
        assert_eq!(next_selectable(&text, "a", &[0..1]), Some(2..3));
        assert_eq!(next_selectable(&text, "a", &[0..10_000]), None);
        assert_eq!(next_selectable(&text, "aa", &[0..2]), Some(4..6));
    }
}
