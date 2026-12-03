//! UI-free file handling for the editor: load, classify, save, language and
//! disk-change state.

mod disk;
mod language;
mod load;
mod save;

pub use disk::{DiskState, hash_bytes};
pub use language::language_for;
pub use load::{
    LineEnding, Loaded, MAX_EDIT_BYTES, Observed, classify, load_file, load_file_hashed, observe,
    to_disk_text,
};
pub use save::atomic_write;
