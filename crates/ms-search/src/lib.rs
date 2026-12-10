//! UI-free workspace search: file index, path ranking and text search.

mod files;
mod rank;
mod text;

pub use files::{FileList, MAX_FILES, list_files};
pub use rank::{rank_paths, rank_paths_cancellable};
pub use text::{Hit, MAX_HITS, MatchFingerprint, SearchQuery, SearchSummary, search};
