//! Pure text helpers for select-next-occurrence.

use std::ops::Range;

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
}
