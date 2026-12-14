use std::fs::{self, Permissions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

/// Write through symlinks, including a chain whose final file does not exist.
fn save_target(path: &Path) -> io::Result<PathBuf> {
    match fs::canonicalize(path) {
        Ok(target) => return Ok(target),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    let mut target = std::path::absolute(path)?;
    for _ in 0..40 {
        match fs::read_link(&target) {
            Ok(link) => {
                target.pop();
                target.push(link);
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(target),
            Err(e) if e.kind() == io::ErrorKind::InvalidInput => return fs::canonicalize(target),
            Err(e) => return Err(e),
        }
    }
    #[cfg(unix)]
    return Err(io::Error::from_raw_os_error(libc::ELOOP));
    #[cfg(windows)]
    Err(io::Error::other("too many levels of symbolic links"))
}

/// Replace a file atomically and sync the containing directory after the rename.
pub fn atomic_write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    atomic_write_checked(path, bytes, |_| Ok(true)).map(drop)
}

/// Serializes writers using this API in the same directory and validates the
/// destination after the temporary file is ready to publish.
pub fn atomic_write_checked(
    path: &Path,
    bytes: &[u8],
    validate: impl FnOnce(&Path) -> io::Result<bool>,
) -> io::Result<bool> {
    let target = save_target(path)?;
    let parent = target
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "missing parent directory"))?;
    let dir = lock_dir(parent)?;
    let permissions = match fs::metadata(&target) {
        Ok(meta) => kept_permissions(&meta),
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        Err(e) => return Err(e),
    };
    let mut tmp = create_temp(parent, permissions.clone())?;
    if let Some(mode) = permissions {
        tmp.as_file().set_permissions(mode)?;
    }
    tmp.write_all(bytes)?;
    tmp.as_file().sync_all()?;
    if save_target(path)? != target {
        return Err(io::Error::other("file target changed while saving"));
    }
    if !validate(&target)? {
        return Ok(false);
    }
    tmp.persist(target)?;
    sync_dir(&dir)?;
    Ok(true)
}

/// Held for the duration of one save in a directory.
#[cfg(unix)]
type DirGuard = std::fs::File;

#[cfg(unix)]
fn lock_dir(parent: &Path) -> io::Result<DirGuard> {
    let dir = std::fs::File::open(parent)?;
    dir.lock()?;
    Ok(dir)
}

#[cfg(unix)]
fn sync_dir(dir: &DirGuard) -> io::Result<()> {
    dir.sync_all()
}

/// Windows cannot open a directory like a file (no `File::open`, no
/// `FlushFileBuffers`), so saves are serialized by one process-wide lock
/// instead of a per-directory advisory lock, and the directory is not synced.
#[cfg(windows)]
type DirGuard = std::sync::MutexGuard<'static, ()>;

#[cfg(windows)]
fn lock_dir(_parent: &Path) -> io::Result<DirGuard> {
    static SAVES: std::sync::Mutex<()> = std::sync::Mutex::new(());
    Ok(SAVES
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()))
}

#[cfg(windows)]
fn sync_dir(_dir: &DirGuard) -> io::Result<()> {
    Ok(())
}

/// The mode a saved file inherits from the one it replaces. Windows carries no
/// mode (only a read-only flag, which would also make the final rename onto
/// the target fail), so none is copied there.
fn kept_permissions(meta: &fs::Metadata) -> Option<Permissions> {
    cfg!(unix).then(|| meta.permissions())
}

fn create_temp(
    parent: &Path,
    permissions: Option<Permissions>,
) -> io::Result<tempfile::NamedTempFile> {
    let mut builder = tempfile::Builder::new();
    builder.prefix(".ms-tmp-");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(permissions.unwrap_or_else(|| Permissions::from_mode(0o666)));
    }
    #[cfg(windows)]
    let _ = permissions;
    builder.tempfile_in(parent)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[cfg(unix)]
    #[test]
    fn atomic_write_keeps_symlink_and_mode() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        let real = d.path().join("real");
        fs::write(&real, "old").unwrap();
        fs::set_permissions(&real, fs::Permissions::from_mode(0o600)).unwrap();
        let link = d.path().join("link");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        atomic_write(&link, b"new").unwrap();
        assert!(
            fs::symlink_metadata(&link)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(fs::read(&real).unwrap(), b"new");
        assert_eq!(
            fs::metadata(&real).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }

    #[cfg(unix)]
    #[test]
    fn temp_file_is_created_with_the_target_mode() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        let file = create_temp(d.path(), Some(Permissions::from_mode(0o600))).unwrap();
        // Checked on the file as created, before any chmod.
        assert_eq!(
            file.as_file().metadata().unwrap().permissions().mode() & 0o777,
            0o600
        );
        let file = create_temp(d.path(), Some(Permissions::from_mode(0o400))).unwrap();
        assert_eq!(
            file.as_file().metadata().unwrap().permissions().mode() & 0o777,
            0o400
        );
    }

    #[cfg(unix)]
    #[test]
    fn dangling_relative_links_keep_the_chain_and_create_the_target() {
        let d = tempfile::tempdir().unwrap();
        fs::create_dir(d.path().join("sub")).unwrap();
        std::os::unix::fs::symlink("sub/link", d.path().join("first")).unwrap();
        std::os::unix::fs::symlink("../new", d.path().join("sub/link")).unwrap();
        atomic_write(&d.path().join("first"), b"saved").unwrap();
        assert_eq!(fs::read(d.path().join("new")).unwrap(), b"saved");
        assert!(d.path().join("first").is_symlink());
        assert!(d.path().join("sub/link").is_symlink());
    }

    #[test]
    fn stale_temp_is_never_removed_by_another_save() {
        let d = tempfile::tempdir().unwrap();
        let stale = d
            .path()
            .join(format!(".file.ms-tmp-{}", std::process::id()));
        fs::write(&stale, "keep").unwrap();
        atomic_write(&d.path().join("file"), b"saved").unwrap();
        assert_eq!(fs::read_to_string(stale).unwrap(), "keep");
    }

    #[test]
    fn atomic_write_creates_new_file() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("new.txt");
        atomic_write(&p, b"hello").unwrap();
        assert_eq!(fs::read(&p).unwrap(), b"hello");
    }

    #[test]
    fn atomic_write_leaves_no_temp_file() {
        let d = tempfile::tempdir().unwrap();
        atomic_write(&d.path().join("a"), b"x").unwrap();
        let names: Vec<_> = fs::read_dir(d.path())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names, vec![std::ffi::OsString::from("a")]);
    }

    #[test]
    fn atomic_write_error_removes_temp_and_keeps_target() {
        let d = tempfile::tempdir().unwrap();
        // Target is a directory: rename of a file over it fails.
        let target = d.path().join("dir");
        fs::create_dir(&target).unwrap();
        assert!(atomic_write(&target, b"x").is_err());
        let names: Vec<_> = fs::read_dir(d.path())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names, vec![std::ffi::OsString::from("dir")]);
    }
}
