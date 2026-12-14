//! Recycle Bin: send entries to the Windows Recycle Bin, never delete them.
//!
//! The freedesktop trash in `trash.rs` (topdirs, `.trashinfo`, sticky bit,
//! uid) has no Windows counterpart; the shell owns the Recycle Bin.

use std::io;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use windows_sys::Win32::UI::Shell::{
    FO_DELETE, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT, FOF_WANTNUKEWARNING,
    SHFILEOPSTRUCTW, SHFileOperationW,
};

/// The Recycle Bin. It has no location to configure: the shell picks the bin
/// of the volume the entry lives on.
#[derive(Debug, Clone)]
pub struct TrashDir {
    _private: (),
}

#[derive(Debug)]
pub enum TrashError {
    /// Kept for API parity with Unix; the Recycle Bin works across volumes.
    CrossDevice,
    Io(io::Error),
}

impl TrashDir {
    /// The Recycle Bin, for any `path`.
    pub fn for_path(_path: &Path) -> Result<TrashDir, TrashError> {
        Ok(TrashDir { _private: () })
    }
}

/// Sends `path` (a file, directory or symlink) to the Recycle Bin and returns
/// the original absolute path: the shell does not report where the entry
/// went, so there is no trash location to return as on Unix.
///
/// If the volume cannot recycle (network share, removable drive, entry too
/// large), Windows is asked to warn (`FOF_WANTNUKEWARNING`) rather than delete
/// permanently without notice; with the confirmation UI suppressed that
/// refusal comes back as an error.
pub fn move_to_trash(path: &Path, _trash: &TrashDir) -> Result<PathBuf, TrashError> {
    let absolute = std::path::absolute(path).map_err(TrashError::Io)?;
    // The shell's answer for a missing path varies; report it uniformly.
    std::fs::symlink_metadata(&absolute).map_err(TrashError::Io)?;
    recycle(&absolute).map_err(TrashError::Io)?;
    Ok(absolute)
}

fn recycle(absolute: &Path) -> io::Result<()> {
    // `pFrom` is a list of paths, each NUL-terminated, ended by an extra NUL.
    let mut from: Vec<u16> = absolute.as_os_str().encode_wide().collect();
    if from.is_empty() || from.contains(&0) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "path is empty or contains a NUL",
        ));
    }
    from.extend([0, 0]);
    let flags =
        FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_NOERRORUI | FOF_SILENT | FOF_WANTNUKEWARNING;
    let mut op = SHFILEOPSTRUCTW {
        hwnd: std::ptr::null_mut(),
        wFunc: FO_DELETE,
        pFrom: from.as_ptr(),
        pTo: std::ptr::null(),
        fFlags: flags as u16,
        fAnyOperationsAborted: 0,
        hNameMappings: std::ptr::null_mut(),
        lpszProgressTitle: std::ptr::null(),
    };
    // SAFETY: `op` is fully initialised and `from` is double-NUL-terminated
    // UTF-16 that outlives the call.
    let code = unsafe { SHFileOperationW(&mut op) };
    // Copied out by value: the struct is packed on 32-bit x86.
    let aborted = op.fAnyOperationsAborted;
    if code != 0 {
        return Err(io::Error::other(format!(
            "the Recycle Bin refused {} (shell error {code:#x})",
            absolute.display()
        )));
    }
    if aborted != 0 {
        return Err(io::Error::other(format!(
            "moving {} to the Recycle Bin was aborted",
            absolute.display()
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn move_to_trash_removes_the_file_from_its_folder() {
        let d = tempfile::tempdir().unwrap();
        let file = d.path().join("réquiem ñandú.txt");
        fs::write(&file, "bye").unwrap();
        let trash = TrashDir::for_path(&file).unwrap();
        let returned = move_to_trash(&file, &trash).unwrap();
        assert!(!file.exists());
        assert_eq!(returned, file);
    }

    #[test]
    fn move_to_trash_sends_a_directory_with_its_contents() {
        let d = tempfile::tempdir().unwrap();
        let dir = d.path().join("sub");
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("a.txt"), "x").unwrap();
        let trash = TrashDir::for_path(&dir).unwrap();
        move_to_trash(&dir, &trash).unwrap();
        assert!(!dir.exists());
    }

    #[test]
    fn move_to_trash_reports_a_missing_entry() {
        let d = tempfile::tempdir().unwrap();
        let missing = d.path().join("nope.txt");
        let trash = TrashDir::for_path(&missing).unwrap();
        assert!(matches!(
            move_to_trash(&missing, &trash),
            Err(TrashError::Io(_))
        ));
    }
}
