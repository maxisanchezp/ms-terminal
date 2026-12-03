//! UI-free workspace search: file index and path ranking.

mod files;
mod rank;

pub use files::{FileList, MAX_FILES, list_files};
pub use rank::{rank_paths, rank_paths_cancellable};
