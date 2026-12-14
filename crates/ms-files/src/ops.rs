//! Create and rename operations that never overwrite.

use std::ffi::CString;
use std::fs::OpenOptions;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NameError {
    Empty,
    HasSlash,
    /// "." or "..".
    Reserved,
    HasNul,
    Exists,
}

/// Checks a new entry name against `parent`. Trims nothing: leading and
/// trailing spaces are legal names.
pub fn validate_name(parent: &Path, name: &str) -> Result<(), NameError> {
    if name.is_empty() {
        return Err(NameError::Empty);
    }
    if name.contains('/') {
        return Err(NameError::HasSlash);
    }
    if name == "." || name == ".." {
        return Err(NameError::Reserved);
    }
    if name.contains('\0') {
        return Err(NameError::HasNul);
    }
    if std::fs::symlink_metadata(parent.join(name)).is_ok() {
        return Err(NameError::Exists);
    }
    Ok(())
}

/// Creates an empty file; fails with `AlreadyExists` rather than truncating.
pub fn create_file(path: &Path) -> io::Result<()> {
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map(drop)
}

pub fn create_dir(path: &Path) -> io::Result<()> {
    std::fs::create_dir(path)
}

/// Renames `from` to `to` atomically, failing with `AlreadyExists` when `to`
/// exists. The platform operation performs the existence check and rename together.
pub fn rename_no_replace(from: &Path, to: &Path) -> io::Result<()> {
    let from = CString::new(from.as_os_str().as_bytes())
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
    let to = CString::new(to.as_os_str().as_bytes())
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
    // SAFETY: both pointers are valid NUL-terminated strings that outlive the call.
    #[cfg(target_os = "linux")]
    let rc = unsafe {
        libc::renameat2(
            libc::AT_FDCWD,
            from.as_ptr(),
            libc::AT_FDCWD,
            to.as_ptr(),
            libc::RENAME_NOREPLACE,
        )
    };
    // SAFETY: both pointers are valid NUL-terminated strings that outlive the call.
    #[cfg(target_os = "macos")]
    let rc = unsafe { libc::renamex_np(from.as_ptr(), to.as_ptr(), libc::RENAME_EXCL) };
    if rc == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn validate_name_rejects_bad_names() {
        let d = tempfile::tempdir().unwrap();
        fs::write(d.path().join("taken"), "").unwrap();
        let p = d.path();
        assert_eq!(validate_name(p, ""), Err(NameError::Empty));
        assert_eq!(validate_name(p, "a/b"), Err(NameError::HasSlash));
        assert_eq!(validate_name(p, "."), Err(NameError::Reserved));
        assert_eq!(validate_name(p, ".."), Err(NameError::Reserved));
        assert_eq!(validate_name(p, "a\0b"), Err(NameError::HasNul));
        assert_eq!(validate_name(p, "taken"), Err(NameError::Exists));
        assert_eq!(validate_name(p, " spaced "), Ok(()));
        assert_eq!(validate_name(p, "fresh.rs"), Ok(()));
    }

    #[test]
    fn rename_no_replace_refuses_existing_target() {
        let d = tempfile::tempdir().unwrap();
        let (a, b) = (d.path().join("a"), d.path().join("b"));
        fs::write(&a, "AAA").unwrap();
        fs::write(&b, "BBB").unwrap();
        let err = rename_no_replace(&a, &b).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read_to_string(&a).unwrap(), "AAA");
        assert_eq!(fs::read_to_string(&b).unwrap(), "BBB");
    }

    #[test]
    fn rename_no_replace_moves_to_free_target() {
        let d = tempfile::tempdir().unwrap();
        let (a, b) = (d.path().join("a"), d.path().join("b"));
        fs::write(&a, "AAA").unwrap();
        rename_no_replace(&a, &b).unwrap();
        assert!(!a.exists());
        assert_eq!(fs::read_to_string(&b).unwrap(), "AAA");
    }

    #[test]
    fn create_file_refuses_existing() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("f");
        create_file(&f).unwrap();
        fs::write(&f, "keep").unwrap();
        let err = create_file(&f).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read_to_string(&f).unwrap(), "keep");
    }

    #[test]
    fn create_dir_refuses_existing() {
        let d = tempfile::tempdir().unwrap();
        let sub = d.path().join("sub");
        create_dir(&sub).unwrap();
        assert!(sub.is_dir());
        assert_eq!(
            create_dir(&sub).unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
    }
}
