//! UI-free file handling for the editor: load, classify, save, language and
//! disk-change state.

mod disk;
mod language;
mod load;
mod save;

pub use disk::DiskState;
pub use language::language_for;
pub use load::{LineEnding, Loaded, MAX_EDIT_BYTES, classify, load_file, to_disk_text};
pub use save::atomic_write;
