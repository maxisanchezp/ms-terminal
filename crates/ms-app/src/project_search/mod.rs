//! The search-in-all-files tab (Ctrl+Shift+F). This module holds the UI-free
//! parts: grouping hits by file, the status line, the case mode, and the
//! check that decides whether a hit can still be selected in an editor.

mod stream;
mod view;

use std::collections::HashMap;
use std::ops::Range;
use std::path::PathBuf;

use ms_search::Hit;

pub use view::{ProjectSearchEvent, ProjectSearchView};

/// Hits grouped by file, in order of first appearance of each file. The
/// values index into `hits`. The reference that `Grouped` must agree with
/// (the app itself groups incrementally).
#[cfg(test)]
pub fn group_hits(hits: &[Hit]) -> Vec<(PathBuf, Vec<usize>)> {
    let mut groups = Vec::new();
    let mut by_path = HashMap::new();
    for (index, hit) in hits.iter().enumerate() {
        add_to_group(&mut groups, &mut by_path, &hit.path, index);
    }
    groups
}

fn add_to_group(
    groups: &mut Vec<(PathBuf, Vec<usize>)>,
    by_path: &mut HashMap<PathBuf, usize>,
    path: &PathBuf,
    index: usize,
) {
    match by_path.get(path) {
        Some(&group) => groups[group].1.push(index),
        None => {
            by_path.insert(path.clone(), groups.len());
            groups.push((path.clone(), vec![index]));
        }
    }
}

/// The hits received so far and their grouping, extended batch by batch
/// without regrouping what is already there.
#[derive(Default)]
pub struct Grouped {
    hits: Vec<Hit>,
    groups: Vec<(PathBuf, Vec<usize>)>,
    by_path: HashMap<PathBuf, usize>,
}

impl Grouped {
    pub fn extend(&mut self, batch: Vec<Hit>) {
        for hit in batch {
            let index = self.hits.len();
            add_to_group(&mut self.groups, &mut self.by_path, &hit.path, index);
            self.hits.push(hit);
        }
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }

    #[cfg(test)]
    pub fn hits(&self) -> &[Hit] {
        &self.hits
    }

    pub fn groups(&self) -> &[(PathBuf, Vec<usize>)] {
        &self.groups
    }

    /// The hit at `row` of file group `section`.
    pub fn hit(&self, section: usize, row: usize) -> Option<&Hit> {
        let index = *self.groups.get(section)?.1.get(row)?;
        self.hits.get(index)
    }
}

/// Where a search stands, for the status line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
    /// Nothing has been searched yet (or the query was cleared).
    Idle,
    Running,
    Done {
        hits: usize,
        files: usize,
        truncated: bool,
    },
    /// The query could not be run (a bad regex).
    Failed(String),
}

pub fn status_text(status: &Status) -> String {
    match status {
        Status::Idle => String::new(),
        Status::Running => "Searching…".to_string(),
        Status::Failed(message) => message.clone(),
        Status::Done { hits: 0, .. } => "No results".to_string(),
        Status::Done {
            hits,
            files,
            truncated,
        } => {
            let s = |n: &usize| if *n == 1 { "" } else { "s" };
            let tail = if *truncated { " (truncated)" } else { "" };
            format!("{hits} result{} in {files} file{}{tail}", s(hits), s(files))
        }
    }
}

/// How the case of the query is treated; the toggle cycles through them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CaseMode {
    /// Case-sensitive only when the query has an uppercase letter.
    #[default]
    Smart,
    On,
    Off,
}

impl CaseMode {
    pub fn next(self) -> Self {
        match self {
            Self::Smart => Self::On,
            Self::On => Self::Off,
            Self::Off => Self::Smart,
        }
    }

    /// The `case_sensitive` field of `ms_search::SearchQuery`.
    pub fn case_sensitive(self) -> Option<bool> {
        match self {
            Self::Smart => None,
            Self::On => Some(true),
            Self::Off => Some(false),
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Smart => "Aa smart",
            Self::On => "Aa match",
            Self::Off => "aa ignore",
        }
    }

    pub fn tooltip(self) -> &'static str {
        match self {
            Self::Smart => {
                "Case: smart (an uppercase letter makes it sensitive). Click: match case"
            }
            Self::On => "Case: match case. Click: ignore case",
            Self::Off => "Case: ignore case. Click: smart case",
        }
    }
}

/// Byte range, in `text` (the whole file), of the match a hit described, or
/// `None` if the text at `line` (1-based) and `col` (1-based, in Unicode
/// scalars) is no longer `matched`.
pub fn match_span(
    text: &str,
    line: u32,
    col: u32,
    matched: ms_search::MatchFingerprint,
) -> Option<Range<usize>> {
    if line == 0 || col == 0 {
        return None;
    }
    let wanted = usize::try_from(line - 1).ok()?;
    let mut offset = 0;
    let mut raw = None;
    for (i, candidate) in text.split_inclusive('\n').enumerate() {
        if i == wanted {
            raw = Some(candidate);
            break;
        }
        offset += candidate.len();
    }
    let raw = raw?;
    let content = raw.strip_suffix('\n').unwrap_or(raw);
    let content = content.strip_suffix('\r').unwrap_or(content);
    let (start, _) = content.char_indices().nth(usize::try_from(col - 1).ok()?)?;
    let len = matched.matching_prefix_len(&content[start..])?;
    Some(offset + start..offset + start + len)
}

/// `s` made harmless to draw on one row: tabs become spaces, other control
/// characters a visible dot.
pub fn sanitize(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\t' => out.push_str("    "),
            c if c.is_control() => out.push('·'),
            c => out.push(c),
        }
    }
    out
}

/// A hit's line split around its match, ready to draw: the text before
/// (leading whitespace dropped), the match, and the text after. A range that
/// does not fit the line gives the whole line, unhighlighted.
pub fn split_for_display(line_text: &str, range: &Range<usize>) -> (String, String, String) {
    match (line_text.get(..range.start), line_text.get(range.clone())) {
        (Some(before), Some(matched)) => (
            sanitize(before.trim_start()),
            sanitize(matched),
            sanitize(&line_text[range.end..]),
        ),
        _ => (
            sanitize(line_text.trim_start()),
            String::new(),
            String::new(),
        ),
    }
}

/// The editor selection to seed the query with: non-empty and one line.
pub fn usable_selection(selected: &str) -> Option<String> {
    let one_line = !selected.contains(['\n', '\r']);
    (one_line && !selected.trim().is_empty()).then(|| selected.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;

    fn match_span(text: &str, line: u32, col: u32, matched: &str) -> Option<Range<usize>> {
        super::match_span(text, line, col, ms_search::MatchFingerprint::new(matched))
    }

    fn hit(path: &str, line: u32) -> Hit {
        Hit {
            path: PathBuf::from(path),
            line,
            col: 1,
            line_text: format!("line {line}"),
            match_range: 0..4,
            matched: ms_search::MatchFingerprint::new("line"),
        }
    }

    fn paths(groups: &[(PathBuf, Vec<usize>)]) -> Vec<(&str, Vec<usize>)> {
        groups
            .iter()
            .map(|(p, ix)| (p.to_str().unwrap(), ix.clone()))
            .collect()
    }

    #[test]
    fn group_hits_keeps_order_of_first_appearance() {
        let hits = [
            hit("b.rs", 1),
            hit("a.rs", 1),
            hit("b.rs", 2),
            hit("c.rs", 9),
            hit("a.rs", 7),
        ];
        assert_eq!(
            paths(&group_hits(&hits)),
            vec![
                ("b.rs", vec![0, 2]),
                ("a.rs", vec![1, 4]),
                ("c.rs", vec![3])
            ]
        );
    }

    #[test]
    fn group_hits_of_nothing_is_empty() {
        assert!(group_hits(&[]).is_empty());
    }

    #[test]
    fn incremental_grouping_equals_group_hits_for_any_split() {
        let all: Vec<Hit> = (0..40)
            .map(|i| hit(&format!("f{}.rs", (i * 7) % 5), i))
            .collect();
        // Every way of cutting the list into two or three batches.
        for a in 0..=all.len() {
            for b in a..=all.len() {
                let mut g = Grouped::default();
                for batch in [&all[..a], &all[a..b], &all[b..]] {
                    g.extend(batch.to_vec());
                }
                assert_eq!(g.hits(), &all[..], "split {a},{b}");
                assert_eq!(g.groups(), &group_hits(&all)[..], "split {a},{b}");
            }
        }
    }

    #[test]
    fn grouped_hit_lookup_and_clear() {
        let mut g = Grouped::default();
        g.extend(vec![hit("a.rs", 1), hit("b.rs", 2), hit("a.rs", 3)]);
        assert_eq!(g.hit(0, 1).map(|h| h.line), Some(3));
        assert_eq!(g.hit(1, 0).map(|h| h.line), Some(2));
        assert!(g.hit(1, 1).is_none());
        assert!(g.hit(2, 0).is_none());
        g.clear();
        assert!(g.hits().is_empty() && g.groups().is_empty());
        g.extend(vec![hit("z.rs", 4)]);
        assert_eq!(paths(g.groups()), vec![("z.rs", vec![0])]);
    }

    #[test]
    fn status_texts() {
        let done = |hits, files, truncated| Status::Done {
            hits,
            files,
            truncated,
        };
        assert_eq!(status_text(&Status::Idle), "");
        assert_eq!(status_text(&Status::Running), "Searching…");
        assert_eq!(status_text(&done(1, 1, false)), "1 result in 1 file");
        assert_eq!(status_text(&done(2, 1, false)), "2 results in 1 file");
        assert_eq!(status_text(&done(5, 3, false)), "5 results in 3 files");
        assert_eq!(
            status_text(&done(10_000, 40, true)),
            "10000 results in 40 files (truncated)"
        );
        assert_eq!(status_text(&done(0, 0, false)), "No results");
        assert_eq!(
            status_text(&Status::Failed("regex parse error".into())),
            "regex parse error"
        );
    }

    #[test]
    fn case_mode_cycles_smart_on_off() {
        assert_eq!(CaseMode::Smart.next(), CaseMode::On);
        assert_eq!(CaseMode::On.next(), CaseMode::Off);
        assert_eq!(CaseMode::Off.next(), CaseMode::Smart);
        assert_eq!(CaseMode::Smart.case_sensitive(), None);
        assert_eq!(CaseMode::On.case_sensitive(), Some(true));
        assert_eq!(CaseMode::Off.case_sensitive(), Some(false));
        let labels = [CaseMode::Smart, CaseMode::On, CaseMode::Off].map(CaseMode::label);
        assert_eq!(labels[0], "Aa smart");
        assert_ne!(labels[0], labels[1]);
        assert_ne!(labels[1], labels[2]);
        assert_ne!(labels[0], labels[2]);
    }

    #[test]
    fn match_span_finds_the_matched_text() {
        let text = "fn main() {\n    let x = 1;\n}\n";
        let r = match_span(text, 2, 9, "x").unwrap();
        assert_eq!(&text[r], "x");
        assert_eq!(match_span(text, 1, 1, "fn main"), Some(0..7));
    }

    #[test]
    fn match_span_counts_columns_in_scalars_not_bytes() {
        let text = "a\nñandú = 中文 ok\n";
        // col 9 is the `中` (1-based scalar column: ñ a n d ú ␠ = ␠ 中).
        let r = match_span(text, 2, 9, "中文").unwrap();
        assert_eq!(&text[r], "中文");
        assert_eq!(match_span(text, 2, 1, "ñandú").map(|r| r.len()), Some(7));
        // The byte column of the same spot is different: not a match.
        assert_eq!(match_span(text, 2, 13, "中文"), None);
    }

    #[test]
    fn match_span_rejects_changed_or_out_of_range_targets() {
        let text = "one\ntwo\n";
        assert_eq!(match_span(text, 2, 1, "TWO"), None, "text changed");
        assert_eq!(match_span(text, 3, 1, "two"), None, "line past the end");
        assert_eq!(match_span(text, 0, 1, "one"), None, "line 0");
        assert_eq!(match_span(text, 1, 0, "one"), None, "col 0");
        assert_eq!(match_span(text, 1, 3, "ee"), None, "runs past the line");
        assert_eq!(match_span(text, 1, 99, "o"), None, "col past the end");
        assert_eq!(match_span(text, 1, 1, ""), None, "empty match");
        // A match never spans a line break.
        assert_eq!(match_span(text, 1, 3, "e\ntwo"), None);
    }

    #[test]
    fn match_span_with_crlf_offsets_stay_byte_exact() {
        let text = "ab\r\ncd needle\r\nz";
        let r = match_span(text, 2, 4, "needle").unwrap();
        assert_eq!(&text[r], "needle");
        assert_eq!(match_span(text, 3, 1, "z").map(|r| r.start), Some(15));
        // The carriage return is not part of the line.
        assert_eq!(match_span(text, 1, 2, "b\r"), None);
    }

    #[test]
    fn match_span_on_the_last_line_without_newline() {
        let text = "a\nlast";
        assert_eq!(match_span(text, 2, 2, "ast"), Some(3..6));
    }

    #[test]
    fn clipped_search_hits_select_the_full_match_and_reject_changes_beyond_the_preview() {
        use ms_search::{SearchQuery, search};
        let dir = tempfile::tempdir().unwrap();
        let path = PathBuf::from("long.txt");
        let query = SearchQuery {
            text: "語+".into(),
            regex: true,
            case_sensitive: None,
        };
        for count in [99, 100, 150] {
            let matched = "語".repeat(count);
            let original = format!("first\nπ {matched} suffix");
            std::fs::write(dir.path().join(&path), &original).unwrap();
            let mut hits = Vec::new();
            search(
                dir.path(),
                std::slice::from_ref(&path),
                &query,
                &Default::default(),
                |hit| {
                    hits.push(hit);
                    true
                },
            );
            let [hit] = hits.as_slice() else {
                panic!("expected one hit")
            };
            assert!(hit.line_text.len() <= 300);
            let range = super::match_span(&original, hit.line, hit.col, hit.matched).unwrap();
            assert_eq!(&original[range], matched);
            let edited = original.replacen("語 suffix", "字 suffix", 1);
            assert_eq!(
                super::match_span(&edited, hit.line, hit.col, hit.matched),
                None
            );
        }
    }

    #[test]
    fn sanitize_makes_text_harmless() {
        assert_eq!(sanitize("a\tb"), "a    b");
        assert_eq!(sanitize("x\u{1b}[0m\u{7}"), "x·[0m·");
        assert_eq!(sanitize("a\rb\u{0}"), "a·b·");
        assert_eq!(sanitize("ñ中 ok"), "ñ中 ok");
        assert_eq!(sanitize(""), "");
    }

    #[test]
    fn split_for_display_highlights_the_match() {
        let (b, m, a) = split_for_display("    let x	= 1;", &(8..9));
        assert_eq!(
            (b.as_str(), m.as_str(), a.as_str()),
            ("let ", "x", "    = 1;")
        );
        let (b, m, a) = split_for_display("ñandú fn", &(8..10));
        assert_eq!((b.as_str(), m.as_str(), a.as_str()), ("ñandú ", "fn", ""));
    }

    #[test]
    fn split_for_display_survives_a_bad_range() {
        for range in [0..99, 1..2] {
            // 1..2 cuts the two-byte `ñ`.
            let (b, m, a) = split_for_display("ñab", &range);
            assert_eq!((b.as_str(), m.as_str(), a.as_str()), ("ñab", "", ""));
        }
    }

    #[test]
    fn selection_seed_must_be_one_non_empty_line() {
        assert_eq!(usable_selection("fn main"), Some("fn main".to_string()));
        assert_eq!(usable_selection(""), None);
        assert_eq!(usable_selection("a\nb"), None);
        assert_eq!(usable_selection("a\r\nb"), None);
        assert_eq!(usable_selection("   "), None);
    }
}
