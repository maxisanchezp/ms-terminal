//! The open-file picker (Ctrl+P). This module holds the UI-free parts: how a
//! path is split for display, how long a file list stays fresh, and the
//! bookkeeping that drops out-of-date ranking results.

mod view;

use std::path::Path;
use std::time::{Duration, Instant};

pub use view::{OpenFile, PickerInit, close, is_open, open};

/// A cached file list younger than this is reused when the picker opens again.
pub const CACHE_TTL: Duration = Duration::from_secs(30);

/// At most this many ranked rows are kept per query.
pub const RESULT_LIMIT: usize = 200;

/// File name and parent directory of a workspace-relative path; the directory
/// is empty for a file at the root.
pub fn split_display(rel: &Path) -> (String, String) {
    let name = rel
        .file_name()
        .map_or_else(|| rel.to_string_lossy(), |n| n.to_string_lossy())
        .into_owned();
    let dir = rel
        .parent()
        .map_or_else(String::new, |p| p.to_string_lossy().into_owned());
    (name, dir)
}

/// Whether a list built at `built_at` may still be reused at `now`.
pub fn is_fresh(built_at: Instant, now: Instant) -> bool {
    now.saturating_duration_since(built_at) < CACHE_TTL
}

/// What the list shows when it has no rows.
pub fn empty_message(indexing: bool, file_count: usize) -> &'static str {
    if indexing {
        "Indexing…"
    } else if file_count == 0 {
        "No files found"
    } else {
        "No matching files"
    }
}

/// What the empty list shows. Nothing until the first ranking has come back,
/// so a cached list does not flash "No matching files" while it is ranked.
pub fn empty_text(indexing: bool, ranked_once: bool, file_count: usize) -> &'static str {
    if indexing || ranked_once {
        empty_message(indexing, file_count)
    } else {
        ""
    }
}

/// Footer text for a file list cut off at `max` files.
pub fn truncated_footer(max: usize) -> String {
    let digits = max.to_string();
    let mut grouped = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            grouped.push(',');
        }
        grouped.push(c);
    }
    format!("Showing first {grouped} files")
}

/// Tells fresh ranking results from stale ones. Every query change starts a
/// new generation; only results of the newest generation are accepted, and
/// only those make the displayed rows safe to confirm.
#[derive(Debug, Default)]
pub struct QueryTracker {
    current: u64,
    shown: Option<u64>,
}

impl QueryTracker {
    /// Start a new generation (a query change) and return it.
    pub fn begin(&mut self) -> u64 {
        self.current += 1;
        self.current
    }

    /// Accept results computed for `generation`. False (and nothing changes)
    /// when a newer generation has started since.
    pub fn accept(&mut self, generation: u64) -> bool {
        if generation != self.current {
            return false;
        }
        self.shown = Some(generation);
        true
    }

    /// True when the rows on screen answer the current query.
    pub fn confirmable(&self) -> bool {
        self.shown == Some(self.current)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::prelude::v1::test;

    #[test]
    fn split_display_gives_name_then_directory() {
        assert_eq!(
            split_display(Path::new("src/editor/view.rs")),
            ("view.rs".to_string(), "src/editor".to_string())
        );
        assert_eq!(
            split_display(Path::new("README.md")),
            ("README.md".to_string(), String::new())
        );
        assert_eq!(
            split_display(&PathBuf::from("a/b.txt")),
            ("b.txt".to_string(), "a".to_string())
        );
    }

    #[test]
    fn cache_is_fresh_only_under_thirty_seconds() {
        let built = Instant::now();
        assert!(is_fresh(built, built));
        assert!(is_fresh(built, built + Duration::from_secs(29)));
        assert!(!is_fresh(built, built + Duration::from_secs(30)));
        assert!(!is_fresh(built, built + Duration::from_secs(300)));
    }

    #[test]
    fn a_clock_that_ran_backwards_counts_as_fresh() {
        let now = Instant::now();
        assert!(is_fresh(now + Duration::from_secs(5), now));
    }

    #[test]
    fn empty_messages() {
        assert_eq!(empty_message(true, 0), "Indexing…");
        assert_eq!(empty_message(false, 0), "No files found");
        assert_eq!(empty_message(false, 12), "No matching files");
    }

    #[test]
    fn empty_text_is_blank_until_the_first_ranking_arrives() {
        assert_eq!(empty_text(false, false, 12), "");
        assert_eq!(empty_text(false, true, 12), "No matching files");
        assert_eq!(empty_text(false, true, 0), "No files found");
        assert_eq!(empty_text(true, false, 0), "Indexing…");
    }

    #[test]
    fn truncated_footer_groups_thousands() {
        assert_eq!(truncated_footer(200_000), "Showing first 200,000 files");
        assert_eq!(truncated_footer(1_234_567), "Showing first 1,234,567 files");
        assert_eq!(truncated_footer(999), "Showing first 999 files");
    }

    #[test]
    fn stale_generation_is_dropped() {
        let mut t = QueryTracker::default();
        let first = t.begin();
        let second = t.begin();
        assert_ne!(first, second);
        assert!(!t.accept(first), "older generation must be dropped");
        assert!(!t.confirmable(), "nothing for the current query is shown");
        assert!(t.accept(second));
        assert!(t.confirmable());
    }

    #[test]
    fn a_new_query_makes_the_shown_rows_unconfirmable_until_they_arrive() {
        let mut t = QueryTracker::default();
        let g = t.begin();
        assert!(t.accept(g));
        assert!(t.confirmable());
        let next = t.begin();
        assert!(!t.confirmable(), "rows still belong to the previous query");
        assert!(t.accept(next));
        assert!(t.confirmable());
    }

    #[test]
    fn late_results_of_an_old_generation_do_not_unlock_confirm() {
        let mut t = QueryTracker::default();
        let old = t.begin();
        let _new = t.begin();
        assert!(!t.accept(old));
        assert!(!t.confirmable());
    }
}
