//! Path ranking for the file picker.
//!
//! A path matches when the (space-stripped, case-folded) query is a subsequence
//! of it. Matching paths are scored by the best alignment found with a small DP.
//!
//! Scoring, per matched character:
//! - `BASE` (16) for any match;
//! - `+BOUNDARY` (8) when it starts a segment (path start, or after `/ _ - .`,
//!   or a lower-to-upper camelCase boundary);
//! - `+CONSECUTIVE` (12) when it directly follows the previous matched char;
//! - the whole per-character gain is multiplied by `NAME_MULT` (2) when the
//!   char lies in the final path component.
//!
//! Ordering: score desc, then shorter path (bytes), then lower index.

use std::borrow::Cow;
use std::cmp::Reverse;
use std::collections::BinaryHeap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};

const BASE: i32 = 16;
const BOUNDARY: i32 = 8;
const CONSECUTIVE: i32 = 12;
const NAME_MULT: i32 = 2;
/// Paths with more chars than this skip the DP and get a flat score.
const MAX_DP_CHARS: usize = 1024;
/// How often (in paths) the cancel flag is polled.
const CANCEL_STRIDE: usize = 1024;
const NEG: i32 = i32::MIN / 2;
/// Only this many chars of the (space-stripped) query are used.
const MAX_QUERY_CHARS: usize = 64;

#[inline]
fn fold(c: char) -> char {
    if c.is_ascii() {
        c.to_ascii_lowercase()
    } else {
        c.to_lowercase().next().unwrap_or(c)
    }
}

/// Better candidates compare greater.
#[derive(PartialEq, Eq)]
struct Cand {
    score: u32,
    len: usize,
    idx: usize,
}

impl Ord for Cand {
    fn cmp(&self, o: &Self) -> std::cmp::Ordering {
        self.score
            .cmp(&o.score)
            .then_with(|| o.len.cmp(&self.len))
            .then_with(|| o.idx.cmp(&self.idx))
    }
}
impl PartialOrd for Cand {
    fn partial_cmp(&self, o: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(o))
    }
}

struct Scratch {
    chars: Vec<char>,
    prev: Vec<i32>,
    cur: Vec<i32>,
}

fn is_boundary(prev: Option<char>, c: char) -> bool {
    match prev {
        None => true,
        Some(p) => matches!(p, '/' | '_' | '-' | '.') || (p.is_lowercase() && c.is_uppercase()),
    }
}

/// Cheap reject: allocation-free subsequence test.
fn is_subsequence(q: &[char], path: &str) -> bool {
    let mut qi = 0;
    for c in path.chars() {
        if fold(c) == q[qi] {
            qi += 1;
            if qi == q.len() {
                return true;
            }
        }
    }
    false
}

/// Best-alignment score of `q` in `path` (already known to be a subsequence).
fn score(q: &[char], path: &str, sc: &mut Scratch) -> u32 {
    sc.chars.clear();
    sc.chars.extend(path.chars());
    let n = sc.chars.len();
    if n > MAX_DP_CHARS {
        return (q.len() as i32 * BASE) as u32;
    }
    let name_start = sc
        .chars
        .iter()
        .rposition(|&c| c == '/')
        .map_or(0, |p| p + 1);
    sc.prev.clear();
    sc.prev.resize(n, NEG);
    sc.cur.clear();
    sc.cur.resize(n, NEG);
    for (i, &qc) in q.iter().enumerate() {
        // Best of prev[0..j-1) as j advances.
        let mut best_before = NEG;
        for j in 0..n {
            if j >= 2 {
                best_before = best_before.max(sc.prev[j - 2]);
            }
            let c = sc.chars[j];
            sc.cur[j] = NEG;
            if fold(c) != qc {
                continue;
            }
            let mult = if j >= name_start { NAME_MULT } else { 1 };
            let b = if is_boundary(j.checked_sub(1).map(|k| sc.chars[k]), c) {
                BOUNDARY
            } else {
                0
            };
            let gain = (BASE + b) * mult;
            let v = if i == 0 {
                gain
            } else {
                let mut best = NEG;
                if j >= 1 && sc.prev[j - 1] > NEG {
                    best = sc.prev[j - 1] + gain + CONSECUTIVE * mult;
                }
                if best_before > NEG {
                    best = best.max(best_before + gain);
                }
                best
            };
            sc.cur[j] = v;
        }
        std::mem::swap(&mut sc.prev, &mut sc.cur);
    }
    sc.prev.iter().copied().max().unwrap_or(0).max(0) as u32
}

/// Ranks `files` against `query`; returns `(index, score)` best first, at most
/// `limit`. An empty (or all-space) query returns the first `limit` files.
pub fn rank_paths(query: &str, files: &[PathBuf], limit: usize) -> Vec<(usize, u32)> {
    rank_paths_cancellable(query, files, limit, &AtomicBool::new(false)).unwrap_or_default()
}

/// Like [`rank_paths`], but returns `None` if `cancel` is set (polled every
/// [`CANCEL_STRIDE`] paths, relaxed).
pub fn rank_paths_cancellable(
    query: &str,
    files: &[PathBuf],
    limit: usize,
    cancel: &AtomicBool,
) -> Option<Vec<(usize, u32)>> {
    rank_inner(query, files, limit, cancel, &mut |_| {})
}

/// `on_poll(idx)` runs at every cancel poll point, just before the flag is read.
fn rank_inner(
    query: &str,
    files: &[PathBuf],
    limit: usize,
    cancel: &AtomicBool,
    on_poll: &mut dyn FnMut(usize),
) -> Option<Vec<(usize, u32)>> {
    if cancel.load(Ordering::Relaxed) {
        return None;
    }
    if limit == 0 {
        return Some(Vec::new());
    }
    let q: Vec<char> = query
        .chars()
        .filter(|c| !c.is_whitespace())
        .take(MAX_QUERY_CHARS)
        .map(fold)
        .collect();
    if q.is_empty() {
        return Some((0..files.len().min(limit)).map(|i| (i, 0)).collect());
    }
    let mut sc = Scratch {
        chars: Vec::new(),
        prev: Vec::new(),
        cur: Vec::new(),
    };
    let mut heap: BinaryHeap<Reverse<Cand>> = BinaryHeap::with_capacity(limit.min(1024) + 1);
    for (idx, f) in files.iter().enumerate() {
        if idx % CANCEL_STRIDE == 0 {
            on_poll(idx);
            if cancel.load(Ordering::Relaxed) {
                return None;
            }
        }
        let s: Cow<str> = f.to_string_lossy();
        if !is_subsequence(&q, &s) {
            continue;
        }
        let cand = Cand {
            score: score(&q, &s, &mut sc),
            len: f.as_os_str().len(),
            idx,
        };
        if heap.len() < limit {
            heap.push(Reverse(cand));
        } else if heap.peek().is_some_and(|w| cand > w.0) {
            heap.pop();
            heap.push(Reverse(cand));
        }
    }
    let mut out: Vec<Cand> = heap.into_iter().map(|r| r.0).collect();
    out.sort_by(|a, b| b.cmp(a));
    Some(out.into_iter().map(|c| (c.idx, c.score)).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::Ordering;
    use std::time::Instant;

    fn p(v: &[&str]) -> Vec<PathBuf> {
        v.iter().map(PathBuf::from).collect()
    }

    fn idx(r: &[(usize, u32)]) -> Vec<usize> {
        r.iter().map(|x| x.0).collect()
    }

    #[test]
    fn filename_match_beats_dir_match() {
        let f = p(&["src/main/view.rs", "src/view/main.rs"]);
        assert_eq!(rank_paths("main", &f, 10)[0].0, 1);
    }

    #[test]
    fn filename_match_found_even_if_query_also_matches_dirs_earlier() {
        let f = p(&["m/a/i/n/zzz.rs", "x/main.rs"]);
        assert_eq!(rank_paths("main", &f, 10)[0].0, 1);
        // Greedy-first would pick the dir letters; best alignment must use the name.
        let f = p(&["mod/api/index/node.rs", "mod/api/index/zmain.rs"]);
        let r = rank_paths("main", &f, 10);
        assert_eq!(r[0].0, 1);
    }

    #[test]
    fn segment_starts_win() {
        let f = p(&["src/awesome.rs", "src/workspace_model.rs"]);
        assert_eq!(rank_paths("wsm", &f, 10)[0].0, 1);
    }

    #[test]
    fn camel_case_boundary_counts() {
        let f = p(&["src/awesome.rs", "src/WorkspaceModel.rs"]);
        assert_eq!(rank_paths("wm", &f, 10)[0].0, 1);
    }

    #[test]
    fn non_subsequence_excluded() {
        let f = p(&["src/main.rs"]);
        assert!(rank_paths("zzz", &f, 10).is_empty());
    }

    #[test]
    fn empty_query_returns_first_n() {
        let f = p(&["a", "b", "c"]);
        assert_eq!(idx(&rank_paths("", &f, 2)), [0, 1]);
    }

    #[test]
    fn limit_zero_is_empty() {
        let f = p(&["a"]);
        assert!(rank_paths("a", &f, 0).is_empty());
        assert!(rank_paths("", &f, 0).is_empty());
    }

    #[test]
    fn case_insensitive() {
        let f = p(&["src/Main.rs"]);
        assert_eq!(idx(&rank_paths("MAIN", &f, 5)), [0]);
        assert_eq!(idx(&rank_paths("main", &f, 5)), [0]);
    }

    #[test]
    fn spaces_in_query_are_ignored() {
        let f = p(&["src/main.rs", "src/other.rs"]);
        assert_eq!(rank_paths("ma in", &f, 5), rank_paths("main", &f, 5));
        assert_eq!(idx(&rank_paths("  ", &f, 5)), [0, 1]);
    }

    #[test]
    fn multibyte_does_not_panic() {
        let f = p(&[
            "src/日本語/ファイル.rs",
            "src/straße.rs",
            "src/ÉCOLE.rs",
            "src/a.rs",
        ]);
        assert_eq!(idx(&rank_paths("ファ", &f, 5)), [0]);
        assert_eq!(idx(&rank_paths("école", &f, 5)), [2]);
        assert_eq!(idx(&rank_paths("日語", &f, 5)), [0]);
        assert_eq!(idx(&rank_paths("ß", &f, 5)), [1]);
        let _ = rank_paths("😀", &f, 5);
    }

    #[test]
    fn ties_are_deterministic_shorter_then_index() {
        // Equal-score matches: shorter path first, then lower index.
        let f = p(&["b/ab", "a/ab", "ab"]);
        let r = rank_paths("ab", &f, 10);
        let again = rank_paths("ab", &f, 10);
        assert_eq!(r, again);
        assert_eq!(r[0].0, 2, "shortest path wins ties");
        // Identical paths: lower index first.
        let f = p(&["x/ab", "x/ab", "x/ab"]);
        assert_eq!(idx(&rank_paths("ab", &f, 10)), [0, 1, 2]);
        // Truncation by limit keeps the best deterministically.
        assert_eq!(idx(&rank_paths("ab", &f, 2)), [0, 1]);
    }

    #[test]
    fn scores_descend() {
        let f = p(&["a/b/c/xmainx.rs", "main.rs", "m_a_i_n.rs"]);
        let r = rank_paths("main", &f, 10);
        assert_eq!(r.len(), 3);
        assert!(r.windows(2).all(|w| w[0].1 >= w[1].1));
        assert_eq!(r[0].0, 1);
    }

    #[test]
    fn cancellable_returns_none_when_cancelled() {
        let f = p(&["a", "b"]);
        let c = AtomicBool::new(true);
        assert_eq!(rank_paths_cancellable("a", &f, 5, &c), None);
        c.store(false, Ordering::Relaxed);
        assert_eq!(
            rank_paths_cancellable("a", &f, 5, &c),
            Some(rank_paths("a", &f, 5))
        );
    }

    #[test]
    fn cancellable_notices_cancel_mid_scan() {
        let f: Vec<PathBuf> = (0..50_000)
            .map(|i| PathBuf::from(format!("d/f{i}.rs")))
            .collect();
        let c = AtomicBool::new(false);
        let mut polls = Vec::new();
        let r = rank_inner("f1", &f, 10, &c, &mut |idx| {
            polls.push(idx);
            if idx == 2 * CANCEL_STRIDE {
                c.store(true, Ordering::Relaxed);
            }
        });
        assert!(r.is_none());
        assert_eq!(polls, [0, CANCEL_STRIDE, 2 * CANCEL_STRIDE]);
    }

    #[test]
    fn only_first_64_query_chars_are_used() {
        let long = "a".repeat(64);
        let f = p(&[&format!("{long}.rs"), "short.rs"]);
        let q = format!("{long}zzzz");
        assert_eq!(idx(&rank_paths(&q, &f, 5)), [0]);
        // Spaces don't count toward the 64.
        let spaced = format!("{} zzzz", "a ".repeat(64));
        assert_eq!(idx(&rank_paths(&spaced, &f, 5)), [0]);
    }

    #[test]
    fn perf_guard_200k_paths() {
        let f: Vec<PathBuf> = (0..200_000)
            .map(|i| {
                PathBuf::from(format!(
                    "crates/c{}/src/module_{}/file_{i}.rs",
                    i % 97,
                    i % 13
                ))
            })
            .collect();
        let t = Instant::now();
        let r = rank_paths("modfile12", &f, 50);
        let el = t.elapsed();
        assert!(!r.is_empty());
        assert!(r.len() <= 50);
        assert!(el.as_secs_f64() < 5.0, "took {el:?}");
    }
}
