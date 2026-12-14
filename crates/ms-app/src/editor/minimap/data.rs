//! What the minimap draws besides geometry: coloured runs per line, git change
//! marks and syntax-error marks, all expressed in buffer lines.

use std::ops::Range;

use ms_git::Change;

use super::runs::{Run, line_runs, plain_runs};

/// Above this many bytes the minimap skips tree-sitter and draws one colour.
pub(super) const HIGHLIGHT_MAX_BYTES: usize = 1024 * 1024;

/// A git change over buffer lines `first..=last` (0-based).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::editor) struct LineMark {
    pub first: u32,
    pub last: u32,
    pub change: Change,
}

#[derive(Clone, Debug, Default)]
pub(in crate::editor) struct MinimapData {
    pub runs: Vec<Vec<Run>>,
    pub marks: Vec<LineMark>,
    /// 0-based lines touched by a syntax error, sorted and unique.
    pub errors: Vec<u32>,
}

/// Byte offset of the start of every line, plus one entry for the end.
fn line_starts(text: &str) -> Vec<usize> {
    std::iter::once(0)
        .chain(text.match_indices('\n').map(|(index, _)| index + 1))
        .collect()
}

fn line_of(starts: &[usize], offset: usize) -> u32 {
    (starts
        .partition_point(|&start| start <= offset)
        .saturating_sub(1)) as u32
}

/// The lines a byte range touches. The end is exclusive; an empty range sits
/// on the line of its start.
fn lines_of(starts: &[usize], range: &Range<usize>) -> (u32, u32) {
    let first = line_of(starts, range.start);
    let last = if range.is_empty() {
        first
    } else {
        line_of(starts, range.end - 1)
    };
    (first, last)
}

pub(super) fn line_marks_from_bytes(text: &str, marks: &[(Range<usize>, Change)]) -> Vec<LineMark> {
    let starts = line_starts(text);
    marks
        .iter()
        .map(|(range, change)| {
            let (first, last) = lines_of(&starts, range);
            LineMark {
                first,
                last,
                change: *change,
            }
        })
        .collect()
}

pub(super) fn error_lines(text: &str, errors: &[(Range<usize>, String)]) -> Vec<u32> {
    let starts = line_starts(text);
    let mut lines: Vec<u32> = errors
        .iter()
        .flat_map(|(range, _)| {
            let (first, last) = lines_of(&starts, range);
            first..=last
        })
        .collect();
    lines.sort_unstable();
    lines.dedup();
    lines
}

/// Everything the minimap paints for `text`, from the git marks and syntax
/// errors the gutter already computed.
pub(in crate::editor) fn build(
    language: &str,
    text: &str,
    marks: &[(Range<usize>, Change)],
    errors: &[(Range<usize>, String)],
) -> MinimapData {
    let runs = if text.len() > HIGHLIGHT_MAX_BYTES {
        plain_runs(text)
    } else {
        line_runs(language, text)
    };
    MinimapData {
        runs,
        marks: line_marks_from_bytes(text, marks),
        errors: error_lines(text, errors),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::editor::minimap::runs::Bucket;
    use ms_git::Change;

    const TEXT: &str = "a\nb\nc\n";

    fn mark(first: u32, last: u32, change: Change) -> LineMark {
        LineMark {
            first,
            last,
            change,
        }
    }

    #[test]
    fn marks_cover_the_lines_they_touch() {
        assert_eq!(
            line_marks_from_bytes(TEXT, &[(2..4, Change::Added)]),
            vec![mark(1, 1, Change::Added)]
        );
        assert_eq!(
            line_marks_from_bytes(TEXT, &[(0..4, Change::Modified)]),
            vec![mark(0, 1, Change::Modified)]
        );
        // The end is exclusive: `0..2` is exactly the first line.
        assert_eq!(
            line_marks_from_bytes(TEXT, &[(0..2, Change::Modified)]),
            vec![mark(0, 0, Change::Modified)]
        );
        // An empty range is a deletion boundary on the line it sits on.
        assert_eq!(
            line_marks_from_bytes(TEXT, &[(4..4, Change::Deleted)]),
            vec![mark(2, 2, Change::Deleted)]
        );
    }

    #[test]
    fn error_lines_are_sorted_and_unique() {
        let errors = [
            (4..5, "x".to_string()),
            (0..4, "y".to_string()),
            (0..1, "z".to_string()),
        ];
        assert_eq!(error_lines(TEXT, &errors), vec![0, 1, 2]);
    }

    #[test]
    fn build_uses_highlighting_for_normal_files() {
        let data = build("rust", "fn x() {}\n", &[], &[]);
        assert!(data.runs[0].iter().any(|run| run.bucket == Bucket::Keyword));
    }

    #[test]
    fn build_falls_back_to_plain_runs_over_one_mebibyte() {
        let text = "x\n".repeat(600_000);
        let data = build("rust", &text, &[], &[]);
        assert_eq!(data.runs.len(), 600_000);
        assert!(
            data.runs
                .iter()
                .all(|line| line.iter().all(|run| run.bucket == Bucket::Plain))
        );
    }
}
