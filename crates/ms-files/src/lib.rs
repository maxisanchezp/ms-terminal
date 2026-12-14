//! UI-free file handling for the editor: load, classify, save, language and
//! disk-change state.

mod dir;
mod disk;
mod language;
mod load;
mod ops;
mod recovery;
mod save;
mod transfer;
/// The freedesktop trash on Linux and other Unix desktops.
#[cfg(all(unix, not(target_os = "macos")))]
mod trash;
#[cfg(target_os = "macos")]
#[path = "trash_macos.rs"]
mod trash;
#[cfg(windows)]
#[path = "trash_windows.rs"]
mod trash;

pub use dir::{DirEntryInfo, EntryKind, list_dir};
pub use disk::{DiskState, hash_bytes};
pub use language::language_for;
pub use load::{
    LineEnding, Loaded, MAX_EDIT_BYTES, Observed, classify, load_file, load_file_hashed, observe,
    read_file_prefix, to_disk_text,
};
pub use ops::{NameError, create_dir, create_file, rename_no_replace, validate_name};
pub use recovery::{RecoveryEntry, RecoveryStore};
pub use save::{atomic_write, atomic_write_checked};
pub use transfer::transfer_to;
#[cfg(all(unix, not(target_os = "macos")))]
pub use trash::{TopTrash, TrashDir, TrashError, find_topdir, move_to_trash, top_trash};
#[cfg(any(target_os = "macos", windows))]
pub use trash::{TrashDir, TrashError, move_to_trash};
