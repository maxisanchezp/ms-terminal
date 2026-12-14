//! Finder Trash: entries go where Finder puts them, so "Put Back" works.
//!
//! The freedesktop trash in `trash.rs` (topdirs, `.trashinfo`) is not what
//! macOS users see; `NSFileManager` picks the right Trash for each volume.

use std::io;
use std::path::{Path, PathBuf};

use objc2_foundation::{NSFileManager, NSString, NSURL};

/// The Finder Trash. It has no location to configure: the system picks the
/// Trash of the volume the entry lives on.
#[derive(Debug, Clone)]
pub struct TrashDir {
    _private: (),
}

#[derive(Debug)]
pub enum TrashError {
    /// Kept for API parity with Linux; every volume has its own Trash.
    CrossDevice,
    Io(io::Error),
}

impl TrashDir {
    /// The Finder Trash, for any `path`.
    pub fn for_path(_path: &Path) -> Result<TrashDir, TrashError> {
        Ok(TrashDir { _private: () })
    }
}

/// Moves `path` (a file or directory) to the Trash
/// and returns its new location.
pub fn move_to_trash(path: &Path, _trash: &TrashDir) -> Result<PathBuf, TrashError> {
    let absolute = std::path::absolute(path).map_err(TrashError::Io)?;
    // Report a missing entry uniformly instead of relaying a Cocoa error.
    std::fs::symlink_metadata(&absolute).map_err(TrashError::Io)?;
    let text = absolute.to_str().ok_or_else(|| {
        TrashError::Io(io::Error::new(
            io::ErrorKind::InvalidData,
            "path is not valid UTF-8",
        ))
    })?;
    let url = NSURL::fileURLWithPath(&NSString::from_str(text));
    let mut resulting = None;
    NSFileManager::defaultManager()
        .trashItemAtURL_resultingItemURL_error(&url, Some(&mut resulting))
        .map_err(|error| {
            TrashError::Io(io::Error::other(error.localizedDescription().to_string()))
        })?;
    Ok(resulting
        .and_then(|url| url.path())
        .map(|path| PathBuf::from(path.to_string()))
        .unwrap_or(absolute))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn trash_moves_file_out_of_its_folder() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("trash-me.txt");
        fs::write(&file, "x").unwrap();
        let trash = TrashDir::for_path(&file).unwrap();
        let moved = move_to_trash(&file, &trash).unwrap();
        assert!(fs::symlink_metadata(&file).is_err());
        assert!(fs::symlink_metadata(&moved).is_ok(), "{moved:?}");
        let _ = fs::remove_file(&moved);
    }

    #[test]
    fn trash_moves_directory() {
        let dir = tempfile::tempdir().unwrap();
        let sub = dir.path().join("trash-me");
        fs::create_dir(&sub).unwrap();
        fs::write(sub.join("inner.txt"), "x").unwrap();
        let moved = move_to_trash(&sub, &TrashDir::for_path(&sub).unwrap()).unwrap();
        assert!(fs::symlink_metadata(&sub).is_err());
        let _ = fs::remove_dir_all(&moved);
    }

    #[test]
    fn missing_entry_is_not_found() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("missing");
        let err = move_to_trash(&missing, &TrashDir::for_path(&missing).unwrap()).unwrap_err();
        assert!(matches!(err, TrashError::Io(e) if e.kind() == io::ErrorKind::NotFound));
    }
}
