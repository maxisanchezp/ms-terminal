use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};
use std::path::Path;

/// Atomically replace `path` with `bytes`: temp file next to the resolved
/// target, fsync, copy permissions, rename. Writes through symlinks.
pub fn atomic_write(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    // Write through a symlink (dotfile managers) instead of replacing it.
    let target = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let name = target
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let tmp = target.with_file_name(format!(".{name}.ms-tmp-{}", std::process::id()));
    let result = write_and_rename(&tmp, &target, bytes);
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

/// Create the temp file already carrying the target's mode, so its content is
/// never readable more widely than the target's (a 0600 file must not sit at
/// 0644 between creation and a later chmod).
fn create_temp(tmp: &Path, mode: Option<u32>) -> std::io::Result<std::fs::File> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    if let Some(mode) = mode {
        options.mode(mode & 0o7777);
    }
    options.open(tmp)
}

fn write_and_rename(tmp: &Path, target: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let meta = std::fs::metadata(target).ok();
    let mut file = create_temp(tmp, meta.as_ref().map(|m| m.permissions().mode()))?;
    if let Some(meta) = &meta {
        // The umask may have removed bits at creation; the target's mode wins.
        file.set_permissions(meta.permissions())?;
    }
    file.write_all(bytes)?;
    file.sync_all()?;
    drop(file);
    std::fs::rename(tmp, target)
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

    #[test]
    fn temp_file_is_created_with_the_target_mode() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        let tmp = d.path().join("t");
        let file = create_temp(&tmp, Some(0o600)).unwrap();
        // Checked on the file as created, before any chmod.
        assert_eq!(file.metadata().unwrap().permissions().mode() & 0o777, 0o600);
        let tmp2 = d.path().join("t2");
        let file = create_temp(&tmp2, Some(0o400)).unwrap();
        assert_eq!(file.metadata().unwrap().permissions().mode() & 0o777, 0o400);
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
