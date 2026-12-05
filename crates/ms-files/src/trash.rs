//! Freedesktop Trash: move entries into the user's trash, never unlink.

use std::ffi::{OsStr, OsString};
use std::fs::OpenOptions;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use crate::ops::rename_no_replace;

#[derive(Debug, Clone)]
pub struct TrashDir {
    files: PathBuf,
    info: PathBuf,
}

#[derive(Debug)]
pub enum TrashError {
    CrossDevice,
    Io(io::Error),
}

impl TrashDir {
    /// `$XDG_DATA_HOME/Trash`, falling back to `~/.local/share/Trash`.
    pub fn home() -> io::Result<TrashDir> {
        let data = match std::env::var_os("XDG_DATA_HOME").filter(|v| !v.is_empty()) {
            Some(dir) => PathBuf::from(dir),
            None => {
                let home = std::env::var_os("HOME")
                    .filter(|v| !v.is_empty())
                    .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "HOME is not set"))?;
                PathBuf::from(home).join(".local/share")
            }
        };
        Ok(TrashDir::at(&data.join("Trash")))
    }

    pub fn at(root: &Path) -> TrashDir {
        TrashDir {
            files: root.join("files"),
            info: root.join("info"),
        }
    }
}

/// Moves `path` (a file, directory or symlink, never followed) into `trash`
/// per the freedesktop Trash spec and returns its new location.
pub fn move_to_trash(path: &Path, trash: &TrashDir) -> Result<PathBuf, TrashError> {
    let original = std::path::absolute(path).map_err(TrashError::Io)?;
    std::fs::create_dir_all(&trash.files).map_err(TrashError::Io)?;
    std::fs::create_dir_all(&trash.info).map_err(TrashError::Io)?;

    let base = original
        .file_name()
        .ok_or_else(|| TrashError::Io(io::Error::new(io::ErrorKind::InvalidInput, "no file name")))?
        .to_owned();
    let (name, info_path) = claim_name(trash, &base).map_err(TrashError::Io)?;
    let target = trash.files.join(&name);

    let record = format!(
        "[Trash Info]\nPath={}\nDeletionDate={}\n",
        percent_encode(original.as_os_str().as_bytes()),
        local_timestamp()
    );
    let moved =
        std::fs::write(&info_path, record).and_then(|()| rename_no_replace(&original, &target));
    match moved {
        Ok(()) => Ok(target),
        Err(e) => {
            let _ = std::fs::remove_file(&info_path);
            if e.raw_os_error() == Some(libc::EXDEV) {
                Err(TrashError::CrossDevice)
            } else {
                Err(TrashError::Io(e))
            }
        }
    }
}

/// Reserves a unique `name`, `name.2`, `name.3`, ... by creating its (empty)
/// `.trashinfo` with `create_new`.
fn claim_name(trash: &TrashDir, base: &OsStr) -> io::Result<(OsString, PathBuf)> {
    for n in 1u32.. {
        let mut name = base.to_owned();
        if n > 1 {
            name.push(format!(".{n}"));
        }
        let mut info_name = name.clone();
        info_name.push(".trashinfo");
        let info_path = trash.info.join(info_name);
        if std::fs::symlink_metadata(trash.files.join(&name)).is_ok() {
            continue;
        }
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&info_path)
        {
            Ok(_) => return Ok((name, info_path)),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    unreachable!("u32 name counter exhausted")
}

fn percent_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len());
    for &b in bytes {
        if b.is_ascii_alphanumeric() || matches!(b, b'/' | b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Local time as `YYYY-MM-DDThh:mm:ss`.
fn local_timestamp() -> String {
    // SAFETY: `time` accepts a null pointer; `localtime_r` writes into `tm`,
    // which is zero-initialised, and reads the valid `now` we pass by pointer.
    let tm = unsafe {
        let now = libc::time(std::ptr::null_mut());
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&now, &mut tm);
        tm
    };
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}",
        tm.tm_year + 1900,
        tm.tm_mon + 1,
        tm.tm_mday,
        tm.tm_hour,
        tm.tm_min,
        tm.tm_sec
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::symlink;

    fn info_of(root: &Path, n: &str) -> String {
        fs::read_to_string(root.join("info").join(format!("{n}.trashinfo"))).unwrap()
    }

    fn is_date(s: &str) -> bool {
        let b = s.as_bytes();
        b.len() == 19
            && b.iter().enumerate().all(|(i, c)| match i {
                4 | 7 => *c == b'-',
                10 => *c == b'T',
                13 | 16 => *c == b':',
                _ => c.is_ascii_digit(),
            })
    }

    #[test]
    fn trash_moves_file_and_writes_info() {
        let src = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        let trash = TrashDir::at(root.path());
        let f = src.path().join("my file.txt");
        fs::write(&f, "hello").unwrap();
        let trashed = move_to_trash(&f, &trash).unwrap();
        assert!(!f.exists());
        assert_eq!(trashed, root.path().join("files/my file.txt"));
        assert_eq!(fs::read_to_string(&trashed).unwrap(), "hello");
        let info = info_of(root.path(), "my file.txt");
        let mut lines = info.lines();
        assert_eq!(lines.next(), Some("[Trash Info]"));
        let want = format!("Path={}/my%20file.txt", src.path().display());
        assert_eq!(lines.next(), Some(want.as_str()));
        let date = lines.next().unwrap().strip_prefix("DeletionDate=").unwrap();
        assert!(is_date(date), "bad date {date}");
    }

    #[test]
    fn trash_picks_unique_names() {
        let src = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        let trash = TrashDir::at(root.path());
        let f = src.path().join("a.txt");
        fs::write(&f, "1").unwrap();
        let first = move_to_trash(&f, &trash).unwrap();
        fs::write(&f, "2").unwrap();
        let second = move_to_trash(&f, &trash).unwrap();
        assert_eq!(first, root.path().join("files/a.txt"));
        assert_eq!(second, root.path().join("files/a.txt.2"));
        assert_eq!(fs::read_to_string(first).unwrap(), "1");
        assert_eq!(fs::read_to_string(second).unwrap(), "2");
        assert!(root.path().join("info/a.txt.2.trashinfo").is_file());
    }

    #[test]
    fn trash_moves_directory_and_dangling_symlink() {
        let src = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        let trash = TrashDir::at(root.path());
        let dir = src.path().join("d");
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("in.txt"), "x").unwrap();
        let target = src.path().join("keep");
        fs::write(&target, "keep").unwrap();
        let link = src.path().join("link");
        symlink(&target, &link).unwrap();
        let dangling = src.path().join("dangling");
        symlink("/nonexistent/zzz", &dangling).unwrap();

        let td = move_to_trash(&dir, &trash).unwrap();
        assert!(!dir.exists());
        assert_eq!(fs::read_to_string(td.join("in.txt")).unwrap(), "x");
        let tl = move_to_trash(&link, &trash).unwrap();
        let tg = move_to_trash(&dangling, &trash).unwrap();
        assert!(fs::symlink_metadata(&tl).unwrap().file_type().is_symlink());
        assert!(fs::symlink_metadata(&tg).unwrap().file_type().is_symlink());
        assert!(fs::symlink_metadata(&link).is_err());
        assert!(fs::symlink_metadata(&dangling).is_err());
        assert_eq!(fs::read_to_string(&target).unwrap(), "keep");
    }

    #[test]
    fn trash_failure_removes_info_file() {
        let root = tempfile::tempdir().unwrap();
        let trash = TrashDir::at(root.path());
        let missing = root.path().join("nope");
        assert!(matches!(
            move_to_trash(&missing, &trash),
            Err(TrashError::Io(_))
        ));
        let leftovers = fs::read_dir(root.path().join("info")).unwrap().count();
        assert_eq!(leftovers, 0);
    }
}
