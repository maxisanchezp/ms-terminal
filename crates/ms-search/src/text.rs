//! Project text search over an explicit list of files.

use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

pub const MAX_HITS: usize = 10_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchQuery {
    pub text: String,
    /// `None` means smart case.
    pub case_sensitive: Option<bool>,
    pub regex: bool,
}

/// Identifies the full match without storing an unbounded string per result.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MatchFingerprint {
    bytes: usize,
    hash: u64,
}

impl MatchFingerprint {
    pub fn new(text: &str) -> Self {
        Self {
            bytes: text.len(),
            hash: ms_files::hash_bytes(text.as_bytes()),
        }
    }

    /// Byte length of the matching prefix, if it still exists on this line.
    pub fn matching_prefix_len(self, line: &str) -> Option<usize> {
        let candidate = line.get(..self.bytes)?;
        (!candidate.is_empty() && ms_files::hash_bytes(candidate.as_bytes()) == self.hash)
            .then_some(self.bytes)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hit {
    pub path: PathBuf,
    pub line: u32,
    pub col: u32,
    pub line_text: String,
    pub match_range: Range<usize>,
    pub matched: MatchFingerprint,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SearchSummary {
    pub files_searched: usize,
    pub hits: usize,
    pub truncated: bool,
    pub error: Option<String>,
}

pub fn search(
    root: &Path,
    files: &[PathBuf],
    q: &SearchQuery,
    cancel: &AtomicBool,
    on_hit: impl FnMut(Hit) -> bool,
) -> SearchSummary {
    search_capped(root, files, q, MAX_HITS, cancel, on_hit)
}

/// Bytes of a line kept in `Hit::line_text`.
const MAX_LINE_BYTES: usize = 300;
/// Leading context kept before a match when a line is clipped.
const CONTEXT_BYTES: usize = 60;
/// How often (in matches) the cancel flag is polled inside a line.
const CANCEL_MATCH_STRIDE: usize = 64;
/// How often (in lines) the cancel flag is polled inside a file.
const CANCEL_LINE_STRIDE: usize = 1024;

/// Smart case: sensitive when the query has an uppercase char. In regex mode,
/// letters that belong to an escape (`\W`, `\p{Lu}`, `\x{4F}`, `(?P<Name>`)
/// don't count.
fn smart_sensitive(text: &str, regex: bool) -> bool {
    if !regex {
        return text.chars().any(char::is_uppercase);
    }
    let mut it = text.chars().peekable();
    while let Some(c) = it.next() {
        match c {
            '\\' => match it.next() {
                Some('p' | 'P') => {
                    if it.peek() == Some(&'{') {
                        skip_past(&mut it, '}');
                    } else {
                        it.next();
                    }
                }
                Some(k @ ('x' | 'u' | 'U')) => {
                    if it.peek() == Some(&'{') {
                        skip_past(&mut it, '}');
                    } else {
                        let digits = match k {
                            'x' => 2,
                            'u' => 4,
                            _ => 8,
                        };
                        for _ in 0..digits {
                            if it.next_if(char::is_ascii_hexdigit).is_none() {
                                break;
                            }
                        }
                    }
                }
                _ => {}
            },
            '(' if it.peek() == Some(&'?') => {
                it.next();
                match it.peek() {
                    Some('P') => {
                        it.next();
                        if it.peek() == Some(&'<') {
                            skip_past(&mut it, '>');
                        }
                    }
                    Some('<') => {
                        it.next();
                        if it.peek().is_some_and(|c| *c != '=' && *c != '!') {
                            skip_past(&mut it, '>');
                        }
                    }
                    // Inline flags: `(?Ui)`, `(?i-U:`.
                    _ => {
                        while it
                            .next_if(|c| c.is_ascii_alphabetic() || *c == '-')
                            .is_some()
                        {}
                    }
                }
            }
            c if c.is_uppercase() => return true,
            _ => {}
        }
    }
    false
}

fn skip_past(it: &mut impl Iterator<Item = char>, end: char) {
    for c in it {
        if c == end {
            break;
        }
    }
}

fn build_regex(q: &SearchQuery) -> Result<regex::Regex, String> {
    let sensitive = q
        .case_sensitive
        .unwrap_or_else(|| smart_sensitive(&q.text, q.regex));
    let pattern = if q.regex {
        std::borrow::Cow::Borrowed(q.text.as_str())
    } else {
        std::borrow::Cow::Owned(regex::escape(&q.text))
    };
    regex::RegexBuilder::new(&pattern)
        .case_insensitive(!sensitive)
        .multi_line(true)
        .build()
        .map_err(|e| one_line(&e.to_string()))
}

fn one_line(msg: &str) -> String {
    let last = msg
        .lines()
        .map(str::trim)
        .rfind(|l| !l.is_empty())
        .unwrap_or("invalid regex");
    last.strip_prefix("error: ").unwrap_or(last).to_owned()
}

/// Whether a miss on the whole file text proves there is no per-line match.
/// Not so for patterns whose anchors depend on the haystack (`\A`, `\z`, or an
/// inline flag that may turn multi-line off).
fn can_fast_reject(q: &SearchQuery) -> bool {
    !(q.regex
        && (q.text.contains("\\A")
            || q.text.contains("\\z")
            || (q.text.contains("(?") && q.text.contains('-'))))
}

/// The part of `line` stored in a hit: the whole line when it fits, else a
/// window of at most [`MAX_LINE_BYTES`] bytes with up to [`CONTEXT_BYTES`] of
/// leading context before the match (shrunk first if the match would not fit).
/// Returns the text and the match range inside it.
fn clip(line: &str, m: Range<usize>) -> (&str, Range<usize>) {
    if line.len() <= MAX_LINE_BYTES {
        return (line, m);
    }
    let mut start = m
        .start
        .saturating_sub(CONTEXT_BYTES)
        .max(m.end.saturating_sub(MAX_LINE_BYTES))
        .min(m.start);
    while !line.is_char_boundary(start) {
        start += 1;
    }
    let mut end = (start + MAX_LINE_BYTES).min(line.len());
    while !line.is_char_boundary(end) {
        end -= 1;
    }
    (&line[start..end], m.start - start..m.end.min(end) - start)
}

pub(crate) fn search_capped(
    root: &Path,
    files: &[PathBuf],
    q: &SearchQuery,
    cap: usize,
    cancel: &AtomicBool,
    mut on_hit: impl FnMut(Hit) -> bool,
) -> SearchSummary {
    let mut sum = SearchSummary::default();
    if q.text.is_empty() {
        return sum;
    }
    let re = match build_regex(q) {
        Ok(re) => re,
        Err(e) => {
            sum.error = Some(e);
            return sum;
        }
    };
    let reject = can_fast_reject(q);
    for rel in files {
        if cancel.load(Ordering::Relaxed) {
            return sum;
        }
        let Ok((ms_files::Loaded::Text { text, .. }, _)) = ms_files::load_file(&root.join(rel))
        else {
            continue;
        };
        sum.files_searched += 1;
        if reject && !re.is_match(&text) {
            continue;
        }
        for (i, line) in text.split('\n').enumerate() {
            if i % CANCEL_LINE_STRIDE == 0 && cancel.load(Ordering::Relaxed) {
                return sum;
            }
            let (mut last_byte, mut last_col, mut seen) = (0, 1usize, 0usize);
            for m in re.find_iter(line) {
                if m.is_empty() {
                    continue;
                }
                seen += 1;
                if seen % CANCEL_MATCH_STRIDE == 0 && cancel.load(Ordering::Relaxed) {
                    return sum;
                }
                if sum.hits >= cap {
                    sum.truncated = true;
                    return sum;
                }
                let (line_text, match_range) = clip(line, m.range());
                last_col += line[last_byte..m.start()].chars().count();
                last_byte = m.start();
                let hit = Hit {
                    path: rel.clone(),
                    line: u32::try_from(i + 1).unwrap_or(u32::MAX),
                    col: u32::try_from(last_col).unwrap_or(u32::MAX),
                    line_text: line_text.to_owned(),
                    match_range,
                    matched: MatchFingerprint::new(m.as_str()),
                };
                sum.hits += 1;
                if !on_hit(hit) {
                    return sum;
                }
            }
        }
    }
    sum
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn q(text: &str) -> SearchQuery {
        SearchQuery {
            text: text.into(),
            case_sensitive: None,
            regex: false,
        }
    }

    fn rx(text: &str) -> SearchQuery {
        SearchQuery {
            regex: true,
            ..q(text)
        }
    }

    fn write(root: &Path, rel: &str, bytes: &[u8]) -> PathBuf {
        let p = root.join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, bytes).unwrap();
        PathBuf::from(rel)
    }

    fn run(root: &Path, files: &[PathBuf], q: &SearchQuery) -> (Vec<Hit>, SearchSummary) {
        let mut hits = Vec::new();
        let s = search(root, files, q, &AtomicBool::new(false), |h| {
            hits.push(h);
            true
        });
        (hits, s)
    }

    fn one(content: &str, q: &SearchQuery) -> (Vec<Hit>, SearchSummary) {
        let d = tempfile::tempdir().unwrap();
        let f = write(d.path(), "a.txt", content.as_bytes());
        run(d.path(), &[f], q)
    }

    fn pos(hits: &[Hit]) -> Vec<(u32, u32)> {
        hits.iter().map(|h| (h.line, h.col)).collect()
    }

    #[test]
    fn literal_finds_with_positions() {
        let (h, s) = one("fn main() {}\nlet x = main;\n", &q("main"));
        assert_eq!(pos(&h), [(1, 4), (2, 9)]);
        assert_eq!(h[0].path, PathBuf::from("a.txt"));
        assert_eq!(h[0].line_text, "fn main() {}");
        assert_eq!(h[0].match_range, 3..7);
        assert_eq!((s.files_searched, s.hits, s.truncated), (1, 2, false));
        assert_eq!(s.error, None);
    }

    #[test]
    fn literal_escapes_regex_chars() {
        let (h, _) = one("axb\na.b\n", &q("a.b"));
        assert_eq!(pos(&h), [(2, 1)]);
    }

    #[test]
    fn smart_case() {
        let (h, _) = one("main\n", &q("Main"));
        assert!(h.is_empty());
        let (h, _) = one("Main\n", &q("main"));
        assert_eq!(h.len(), 1);
    }

    #[test]
    fn explicit_case_overrides_smart_case() {
        let mut query = q("main");
        query.case_sensitive = Some(true);
        assert!(one("Main\n", &query).0.is_empty());
        let mut query = q("Main");
        query.case_sensitive = Some(false);
        assert_eq!(one("main\n", &query).0.len(), 1);
    }

    #[test]
    fn smart_case_ignores_escape_letters_in_regex() {
        for pat in [r"\Wmain", r"\Smain", r"\Dmain", r"\p{Lu}", r"\P{Lu}x"] {
            assert!(!super::smart_sensitive(pat, true), "{pat}");
        }
        assert!(super::smart_sensitive(r"\WMain", true));
        assert!(super::smart_sensitive("Main", false));
        assert!(super::smart_sensitive(r"\\Main", true));
        let (h, _) = one("-MAIN\n", &rx(r"\Wmain"));
        assert_eq!(h.len(), 1);
    }

    #[test]
    fn regex_mode() {
        let (h, _) = one("main\n", &rx("ma.n"));
        assert_eq!(h.len(), 1);
    }

    #[test]
    fn regex_anchors_work_per_line() {
        let (h, _) = one("foo\nbar\nfoo bar\n", &rx("^foo"));
        assert_eq!(pos(&h), [(1, 1), (3, 1)]);
        let (h, _) = one("foo\nbar\nbar foo\n", &rx(r"\Afoo"));
        assert_eq!(pos(&h), [(1, 1)]);
    }

    #[test]
    fn invalid_regex_reports_error() {
        let (h, s) = one("(\n", &rx("("));
        assert!(h.is_empty());
        assert_eq!(s.hits, 0);
        let e = s.error.unwrap();
        assert!(!e.is_empty() && !e.contains('\n'), "{e:?}");
    }

    #[test]
    fn empty_query_returns_nothing() {
        let (h, s) = one("abc\n", &q(""));
        assert!(h.is_empty());
        assert_eq!((s.hits, s.error), (0, None));
        let (h, s) = one("abc\n", &rx(""));
        assert!(h.is_empty());
        assert_eq!(s.error, None);
    }

    #[test]
    fn skips_binary_large_and_non_utf8() {
        let d = tempfile::tempdir().unwrap();
        let bin = write(d.path(), "bin", b"needle\0needle");
        let big = write(
            d.path(),
            "big",
            &vec![b'n'; ms_files::MAX_EDIT_BYTES as usize + 1],
        );
        let bad = write(d.path(), "bad", b"needle \xff\xfe");
        let ok = write(d.path(), "ok", b"needle");
        let (h, s) = run(d.path(), &[bin, big, bad, ok], &q("needle"));
        assert_eq!(h.len(), 1);
        assert_eq!(s.files_searched, 1);
    }

    #[test]
    fn unreadable_or_missing_files_are_skipped() {
        let d = tempfile::tempdir().unwrap();
        fs::create_dir(d.path().join("dir")).unwrap();
        let ok = write(d.path(), "ok", b"needle");
        let files = [PathBuf::from("missing"), PathBuf::from("dir"), ok];
        let (h, s) = run(d.path(), &files, &q("needle"));
        assert_eq!(h.len(), 1);
        assert_eq!(s.files_searched, 1);
        assert_eq!(s.error, None);
    }

    #[test]
    fn caps_hits_and_reports_truncated() {
        let d = tempfile::tempdir().unwrap();
        let f = write(d.path(), "a", b"x\nx\nx\nx\nx\n");
        let mut n = 0;
        let s = search_capped(d.path(), &[f], &q("x"), 3, &AtomicBool::new(false), |_| {
            n += 1;
            true
        });
        assert_eq!((n, s.hits, s.truncated), (3, 3, true));
    }

    #[test]
    fn exactly_cap_hits_is_not_truncated() {
        let d = tempfile::tempdir().unwrap();
        let f = write(d.path(), "a", b"x\nx\nx\n");
        let s = search_capped(d.path(), &[f], &q("x"), 3, &AtomicBool::new(false), |_| {
            true
        });
        assert_eq!((s.hits, s.truncated), (3, false));
    }

    #[test]
    fn long_lines_are_trimmed_around_match() {
        let line = format!("{}needle{}", "a".repeat(1000), "b".repeat(1000));
        let (h, _) = one(&line, &q("needle"));
        assert_eq!(h.len(), 1);
        assert!(h[0].line_text.len() <= 300);
        assert_eq!(h[0].col, 1001);
        assert_eq!(&h[0].line_text[h[0].match_range.clone()], "needle");
    }

    #[test]
    fn short_lines_keep_leading_whitespace() {
        let (h, _) = one("    \tx = 1\n", &q("x"));
        assert_eq!(h[0].line_text, "    \tx = 1");
        assert_eq!(h[0].match_range, 5..6);
        assert_eq!(h[0].col, 6);
    }

    #[test]
    fn multiple_hits_on_one_line() {
        let (h, _) = one("ab ab  ab\n", &q("ab"));
        assert_eq!(pos(&h), [(1, 1), (1, 4), (1, 8)]);
        assert!(h.iter().all(|x| x.line_text == "ab ab  ab"));
    }

    #[test]
    fn multibyte_columns_and_trimming() {
        let (h, _) = one("日本語 needle ü\n", &q("needle"));
        assert_eq!(h[0].col, 5);
        assert_eq!(&h[0].line_text[h[0].match_range.clone()], "needle");
        // Long multibyte line: cut must land on char boundaries.
        let line = format!("{}日{}", "é".repeat(500), "語".repeat(500));
        let (h, _) = one(&line, &q("日"));
        assert_eq!(h[0].col, 501);
        assert!(h[0].line_text.len() <= 300);
        assert_eq!(&h[0].line_text[h[0].match_range.clone()], "日");
        // Match straddling the cut.
        let line = format!("{}{}", "a".repeat(299), "語".repeat(5));
        let (h, _) = one(&line, &rx("a語語"));
        assert!(h[0].line_text.len() <= 300);
        assert!(h[0].line_text.is_char_boundary(h[0].match_range.end));
    }

    #[test]
    fn crlf_positions() {
        let (h, _) = one("one\r\ntwo needle\r\nthree needle\r\n", &q("needle"));
        assert_eq!(pos(&h), [(2, 5), (3, 7)]);
        assert_eq!(h[0].line_text, "two needle");
    }

    #[test]
    fn empty_matches_terminate_and_are_skipped() {
        let (h, s) = one("baab\n", &rx("a*"));
        assert_eq!(pos(&h), [(1, 2)]);
        assert_eq!(h[0].match_range, 1..3);
        assert_eq!(s.error, None);
        let (h, _) = one("xyz\n\n", &rx("^"));
        assert!(h.is_empty());
    }

    #[test]
    fn on_hit_false_stops_without_truncation() {
        let d = tempfile::tempdir().unwrap();
        let f = write(d.path(), "a", b"x\nx\nx\n");
        let g = write(d.path(), "b", b"x\n");
        let mut n = 0;
        let s = search(d.path(), &[f, g], &q("x"), &AtomicBool::new(false), |_| {
            n += 1;
            n < 2
        });
        assert_eq!(n, 2);
        assert_eq!((s.hits, s.truncated, s.files_searched), (2, false, 1));
    }

    #[test]
    fn cancel_before_start_searches_nothing() {
        let d = tempfile::tempdir().unwrap();
        let f = write(d.path(), "a", b"x\n");
        let s = search(d.path(), &[f], &q("x"), &AtomicBool::new(true), |_| true);
        assert_eq!((s.hits, s.files_searched, s.truncated), (0, 0, false));
    }

    #[test]
    fn cancel_mid_file_stops_within_a_stride() {
        let d = tempfile::tempdir().unwrap();
        let f = write(d.path(), "a", "x\n".repeat(5000).as_bytes());
        let cancel = AtomicBool::new(false);
        let mut n = 0;
        let s = search(d.path(), &[f], &q("x"), &cancel, |_| {
            n += 1;
            if n == 10 {
                cancel.store(true, Ordering::Relaxed);
            }
            true
        });
        assert!(s.hits >= 10 && s.hits <= 1100, "hits {}", s.hits);
        assert!(!s.truncated);
    }

    #[test]
    fn fast_reject_does_not_hide_line_anchored_matches() {
        let (h, _) = one("zzz\nfoo\n", &rx(r"(?-m)^foo"));
        assert_eq!(pos(&h), [(2, 1)]);
        let (h, _) = one("zzz\nfoo\n", &rx(r"\Afoo"));
        assert_eq!(pos(&h), [(2, 1)]);
    }

    #[test]
    fn one_huge_line_with_many_matches_is_linear() {
        // ~2 MB, 100k matches on a single line.
        let unit = format!("ab{}", " ".repeat(18));
        let line = unit.repeat(100_000);
        let d = tempfile::tempdir().unwrap();
        let f = write(d.path(), "a", line.as_bytes());
        let mut last = None;
        let t = std::time::Instant::now();
        let s = search_capped(
            d.path(),
            &[f],
            &q("ab"),
            200_000,
            &AtomicBool::new(false),
            |h| {
                last = Some(h.col);
                true
            },
        );
        assert!(t.elapsed().as_secs_f64() < 5.0, "took {:?}", t.elapsed());
        assert_eq!(s.hits, 100_000);
        assert_eq!(last, Some(99_999 * 20 + 1));
    }

    #[test]
    fn cancel_inside_a_single_long_line_stops_early() {
        let line = "ab ".repeat(100_000);
        let d = tempfile::tempdir().unwrap();
        let f = write(d.path(), "a", line.as_bytes());
        let cancel = AtomicBool::new(false);
        let mut n = 0;
        let s = search_capped(d.path(), &[f], &q("ab"), 200_000, &cancel, |_| {
            n += 1;
            if n == 10 {
                cancel.store(true, Ordering::Relaxed);
            }
            true
        });
        assert!(s.hits >= 10 && s.hits < 1000, "hits {}", s.hits);
        assert!(!s.truncated);
    }

    fn long(before: usize, m: &str, after: usize) -> String {
        format!("{}{m}{}", "a".repeat(before), "b".repeat(after))
    }

    #[test]
    fn clip_keeps_leading_context() {
        let (h, _) = one(&long(1000, "needle", 1000), &q("needle"));
        let t = &h[0].line_text;
        assert!(t.len() <= 300);
        assert_eq!(h[0].match_range, 60..66);
        assert_eq!(&t[h[0].match_range.clone()], "needle");
    }

    #[test]
    fn clip_match_at_line_start_and_end() {
        let (h, _) = one(&long(0, "needle", 1000), &q("needle"));
        assert_eq!(h[0].match_range, 0..6);
        assert!(h[0].line_text.len() <= 300);
        let (h, _) = one(&long(1000, "needle", 0), &q("needle"));
        assert_eq!(h[0].match_range, 60..66);
        assert_eq!(h[0].line_text.len(), 66);
        let (h, _) = one(&long(10, "needle", 1000), &q("needle"));
        assert_eq!(h[0].match_range, 10..16);
    }

    #[test]
    fn clip_multibyte_context_stays_on_boundaries() {
        let line = format!("{}needle{}", "é".repeat(500), "語".repeat(300));
        let (h, _) = one(&line, &q("needle"));
        let t = &h[0].line_text;
        assert!(t.len() <= 300);
        assert!(t.starts_with('é'));
        assert_eq!(&t[h[0].match_range.clone()], "needle");
        assert!(h[0].match_range.start >= 58 && h[0].match_range.start <= 60);
    }

    #[test]
    fn clip_oversized_match_shrinks_context_first() {
        let m = "x".repeat(400);
        let (h, _) = one(&long(1000, &m, 1000), &rx("x+"));
        assert_eq!(h[0].line_text.len(), 300);
        assert_eq!(h[0].match_range, 0..300);
        // A 280-byte match leaves room for 20 bytes of context.
        let m = "x".repeat(280);
        let (h, _) = one(&long(1000, &m, 1000), &rx("x+"));
        assert_eq!(h[0].line_text.len(), 300);
        assert_eq!(h[0].match_range, 20..300);
    }

    #[test]
    fn smart_case_ignores_flag_letters_and_hex_digits() {
        for pat in [
            "(?U)main",
            "(?R)x",
            "(?Ui)x",
            "(?i-U:x)",
            r"\x4F",
            r"\x{4F}",
            r"ÿ",
            r"\U000000FF",
            r"\u{1F600}",
        ] {
            assert!(!super::smart_sensitive(pat, true), "{pat}");
        }
        assert!(super::smart_sensitive("(?i)Main", true));
        assert!(super::smart_sensitive(r"\x4FA", true));
    }

    #[test]
    fn z_anchor_matches_per_line() {
        let (h, _) = one("ab\ncab\nabc\n", &rx(r"b\z"));
        assert_eq!(pos(&h), [(1, 2), (2, 3)]);
    }

    #[test]
    fn newline_in_query_matches_nothing_without_error() {
        for query in [q("a\nb"), rx("a\nb"), rx(r"a\nb")] {
            let (h, s) = one("a\nb\n", &query);
            assert!(h.is_empty());
            assert_eq!(s.error, None);
        }
    }
}
