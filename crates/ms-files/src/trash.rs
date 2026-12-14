//! Freedesktop Trash: move entries into the user's trash, never unlink.

use std::ffi::{OsStr, OsString};
use std::fs::{DirBuilder, OpenOptions};
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::{Path, PathBuf};

use crate::ops::rename_no_replace;

#[derive(Debug, Clone)]
pub struct TrashDir {
    files: PathBuf,
    info: PathBuf,
    /// `None` for the home trash; for a topdir trash, `Path=` is relative to it.
    topdir: Option<PathBuf>,
}

/// Where the trash lives on a non-home filesystem (freedesktop spec 0.7).
#[derive(Debug, PartialEq, Eq)]
pub enum TopTrash {
    /// `$topdir/.Trash/$uid`
    Shared(PathBuf),
    /// `$topdir/.Trash-$uid`
    Private(PathBuf),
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
            topdir: None,
        }
    }

    /// A trash under `root` whose `.trashinfo` paths are relative to `topdir`.
    pub fn at_topdir(root: &Path, topdir: PathBuf) -> TrashDir {
        TrashDir {
            topdir: Some(topdir),
            ..TrashDir::at(root)
        }
    }

    /// The trash `path` should be moved into: the home trash when `path` is on
    /// the same filesystem, otherwise the trash of its mount root (`topdir`).
    pub fn for_path(path: &Path) -> Result<TrashDir, TrashError> {
        let home = TrashDir::home().map_err(TrashError::Io)?;
        let abs = canonical_entry(path).map_err(TrashError::Io)?;
        // lstat: the entry itself is what gets renamed, not a symlink target.
        let dev_of = |p: &Path| std::fs::symlink_metadata(p).ok().map(|m| m.dev());
        let home_dev = home.files.parent().and_then(|root| {
            root.ancestors()
                .find_map(|p| std::fs::metadata(p).ok().map(|m| m.dev()))
        });
        let path_dev = dev_of(&abs);
        if home_dev.is_none() || path_dev.is_none() || home_dev == path_dev {
            return Ok(home);
        }
        let topdir = find_topdir(&abs, &dev_of);
        // SAFETY: `getuid` has no preconditions and cannot fail.
        let uid = unsafe { libc::getuid() };
        open_top(&topdir, top_trash(&topdir, uid, dot_trash_ok(&topdir))).map_err(|e| {
            // Not creatable or not trustworthy: the same "delete it yourself"
            // outcome as a file on another filesystem.
            if e.kind() == io::ErrorKind::PermissionDenied || e.raw_os_error() == Some(libc::EROFS)
            {
                TrashError::CrossDevice
            } else {
                TrashError::Io(e)
            }
        })
    }
}

/// Resolve ancestor symlinks and `..` while retaining the entry being moved.
fn canonical_entry(path: &Path) -> io::Result<PathBuf> {
    let absolute = std::path::absolute(path)?;
    let name = absolute
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "no file name"))?;
    Ok(absolute
        .parent()
        .expect("named absolute path")
        .canonicalize()?
        .join(name))
}

/// The mount root of `path`: its highest ancestor on the same device.
pub fn find_topdir(path: &Path, dev_of: &dyn Fn(&Path) -> Option<u64>) -> PathBuf {
    let mut top = path.parent().unwrap_or(path);
    let Some(dev) = dev_of(path) else {
        return top.to_path_buf();
    };
    for ancestor in path.ancestors().skip(1) {
        if dev_of(ancestor) == Some(dev) {
            top = ancestor;
        } else {
            break;
        }
    }
    top.to_path_buf()
}

pub fn top_trash(topdir: &Path, uid: u32, dot_trash_ok: bool) -> TopTrash {
    if dot_trash_ok {
        TopTrash::Shared(topdir.join(".Trash").join(uid.to_string()))
    } else {
        TopTrash::Private(topdir.join(format!(".Trash-{uid}")))
    }
}

/// The sticky bit; `libc::S_ISVTX` is `u16` on macOS but `mode()` is `u32`.
const STICKY_BIT: u32 = 0o1000;

/// `$topdir/.Trash` is usable only as a real directory (not a symlink) with
/// the sticky bit set.
fn dot_trash_ok(topdir: &Path) -> bool {
    std::fs::symlink_metadata(topdir.join(".Trash"))
        .is_ok_and(|m| m.is_dir() && m.mode() & STICKY_BIT != 0)
}

fn untrusted() -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, "untrusted trash directory")
}

/// A directory we can trust with other people's files around: a real
/// directory (not a symlink), owned by us, closed to group and others.
fn check_trusted(dir: &Path) -> io::Result<()> {
    let m = std::fs::symlink_metadata(dir)?;
    // SAFETY: `getuid` has no preconditions and cannot fail.
    let uid = unsafe { libc::getuid() };
    if m.is_dir() && m.uid() == uid && m.mode() & 0o077 == 0 {
        Ok(())
    } else {
        Err(untrusted())
    }
}

/// Creates the (0700) per-user trash dir, or accepts an existing one only when
/// it passes `check_trusted` (an attacker may have pre-created it).
fn create_trusted(root: &Path) -> io::Result<()> {
    match DirBuilder::new().mode(0o700).create(root) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => check_trusted(root),
        Err(e) => Err(e),
    }
}

/// Opens the trash root of a topdir trash, creating it 0700. The topdir
/// itself and a shared `.Trash` must already exist; they are never created or
/// chmodded. An untrusted shared dir falls back to `.Trash-$uid`; an untrusted
/// private dir is an error (`PermissionDenied`).
fn open_top(topdir: &Path, top: TopTrash) -> io::Result<TrashDir> {
    let root = match top {
        TopTrash::Shared(root) => match create_trusted(&root) {
            Ok(()) => root,
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::PermissionDenied
                        | io::ErrorKind::NotFound
                        | io::ErrorKind::ReadOnlyFilesystem
                ) =>
            {
                let uid = root.file_name().unwrap_or_default();
                let mut name = OsString::from(".Trash-");
                name.push(uid);
                let private = topdir.join(name);
                create_trusted(&private)?;
                private
            }
            Err(e) => return Err(e),
        },
        TopTrash::Private(root) => {
            create_trusted(&root)?;
            root
        }
    };
    Ok(TrashDir::at_topdir(&root, topdir.to_path_buf()))
}

fn create_private(dir: &Path) -> io::Result<()> {
    DirBuilder::new().recursive(true).mode(0o700).create(dir)
}

/// `files`/`info` must not be a symlink (or other non-directory); in a topdir
/// trash, which other users can reach, they must also pass `check_trusted`.
fn check_subdir(dir: &Path, strict: bool) -> io::Result<()> {
    if strict {
        return check_trusted(dir);
    }
    if std::fs::symlink_metadata(dir)?.is_dir() {
        Ok(())
    } else {
        Err(untrusted())
    }
}

/// Moves `path` (a file, directory or symlink, never followed) into `trash`
/// per the freedesktop Trash spec and returns its new location.
pub fn move_to_trash(path: &Path, trash: &TrashDir) -> Result<PathBuf, TrashError> {
    let original = canonical_entry(path).map_err(TrashError::Io)?;
    for dir in [&trash.files, &trash.info] {
        create_private(dir).map_err(TrashError::Io)?;
        check_subdir(dir, trash.topdir.is_some()).map_err(TrashError::Io)?;
    }

    let base = original
        .file_name()
        .ok_or_else(|| TrashError::Io(io::Error::new(io::ErrorKind::InvalidInput, "no file name")))?
        .to_owned();
    let (name, info_path) = claim_name(trash, &base).map_err(TrashError::Io)?;
    let target = trash.files.join(&name);

    let recorded = match &trash.topdir {
        Some(top) => original.strip_prefix(top).unwrap_or(&original),
        None => &original,
    };
    let record = format!(
        "[Trash Info]\nPath={}\nDeletionDate={}\n",
        percent_encode(recorded.as_os_str().as_bytes()),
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

/// Local time as `YYYY-MM-DDThh:mm:ss`; UTC if the local zone can't be
/// resolved, and the epoch if even that fails.
fn local_timestamp() -> String {
    // SAFETY: `time` accepts a null pointer; `localtime_r`/`gmtime_r` write
    // into `tm`, which is zero-initialised, and read the valid `now` we pass
    // by pointer. A null return means `tm` was not filled in.
    let tm = unsafe {
        let now = libc::time(std::ptr::null_mut());
        let mut tm: libc::tm = std::mem::zeroed();
        if !libc::localtime_r(&now, &mut tm).is_null() || !libc::gmtime_r(&now, &mut tm).is_null() {
            Some(tm)
        } else {
            None
        }
    };
    match tm {
        Some(tm) => format!(
            "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}",
            tm.tm_year + 1900,
            tm.tm_mon + 1,
            tm.tm_mday,
            tm.tm_hour,
            tm.tm_min,
            tm.tm_sec
        ),
        None => "1970-01-01T00:00:00".to_owned(),
    }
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

    #[test]
    fn find_topdir_with_fake_devices() {
        let dev = |p: &Path| Some(if p.starts_with("/mnt/disk") { 2 } else { 1 });
        assert_eq!(
            find_topdir(Path::new("/mnt/disk/a/b.txt"), &dev),
            PathBuf::from("/mnt/disk")
        );
        assert_eq!(
            find_topdir(Path::new("/home/u/b.txt"), &dev),
            PathBuf::from("/")
        );
    }

    #[test]
    fn top_trash_shared_vs_private() {
        let top = Path::new("/mnt/disk");
        assert_eq!(
            top_trash(top, 1000, true),
            TopTrash::Shared(PathBuf::from("/mnt/disk/.Trash/1000"))
        );
        assert_eq!(
            top_trash(top, 1000, false),
            TopTrash::Private(PathBuf::from("/mnt/disk/.Trash-1000"))
        );
    }

    #[test]
    fn dot_trash_rejects_symlink_and_non_sticky() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let real = tmp.path().join("real");
        fs::create_dir(&real).unwrap();
        fs::set_permissions(&real, fs::Permissions::from_mode(0o1777)).unwrap();
        symlink(&real, tmp.path().join(".Trash")).unwrap();
        assert!(!dot_trash_ok(tmp.path()));
        fs::remove_file(tmp.path().join(".Trash")).unwrap();

        fs::create_dir(tmp.path().join(".Trash")).unwrap();
        fs::set_permissions(tmp.path().join(".Trash"), fs::Permissions::from_mode(0o755)).unwrap();
        assert!(!dot_trash_ok(tmp.path()));
        fs::set_permissions(
            tmp.path().join(".Trash"),
            fs::Permissions::from_mode(0o1777),
        )
        .unwrap();
        assert!(dot_trash_ok(tmp.path()));
        let missing = tempfile::tempdir().unwrap();
        assert!(!dot_trash_ok(missing.path()));
    }

    #[test]
    fn topdir_trash_writes_relative_path() {
        let top = tempfile::tempdir().unwrap();
        let root = top.path().join(".Trash-1000");
        let trash = TrashDir::at_topdir(&root, top.path().to_path_buf());
        fs::create_dir(top.path().join("sub")).unwrap();
        let f = top.path().join("sub/file.txt");
        fs::write(&f, "x").unwrap();
        move_to_trash(&f, &trash).unwrap();
        let info = info_of(&root, "file.txt");
        assert!(info.contains("\nPath=sub/file.txt\n"), "{info}");
    }

    #[test]
    fn created_trash_dirs_are_0700() {
        use std::os::unix::fs::PermissionsExt;
        let src = tempfile::tempdir().unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("Trash");
        let f = src.path().join("a");
        fs::write(&f, "x").unwrap();
        move_to_trash(&f, &TrashDir::at(&root)).unwrap();
        for d in [root.clone(), root.join("files"), root.join("info")] {
            let mode = fs::metadata(&d).unwrap().permissions().mode() & 0o7777;
            assert_eq!(mode, 0o700, "{}", d.display());
        }
    }

    #[test]
    fn open_top_creates_private_uid_dir_without_touching_dot_trash() {
        use std::os::unix::fs::PermissionsExt;
        let top = tempfile::tempdir().unwrap();
        let dot = top.path().join(".Trash");
        fs::create_dir(&dot).unwrap();
        fs::set_permissions(&dot, fs::Permissions::from_mode(0o1777)).unwrap();
        let t = open_top(top.path(), top_trash(top.path(), 1000, true)).unwrap();
        let uid_dir = dot.join("1000");
        assert_eq!(t.files, uid_dir.join("files"));
        let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o7777;
        assert_eq!(mode(&uid_dir), 0o700);
        assert_eq!(mode(&dot), 0o1777);
    }

    #[test]
    fn private_topdir_records_the_entry_through_its_real_parent() {
        let tmp = tempfile::tempdir().unwrap();
        let top = tmp.path().join("top");
        fs::create_dir(&top).unwrap();
        symlink(&top, tmp.path().join("alias")).unwrap();
        symlink("missing", top.join("entry")).unwrap();
        let trash = open_top(&top, top_trash(&top, 1234, false)).unwrap();
        assert_eq!(mode_of(&top.join(".Trash-1234")), 0o700);
        let moved = move_to_trash(&tmp.path().join("alias/entry"), &trash).unwrap();
        assert_eq!(fs::read_link(moved).unwrap(), Path::new("missing"));
        let info = fs::read_to_string(trash.info.join("entry.trashinfo")).unwrap();
        assert!(info.lines().any(|line| line == "Path=entry"));
    }

    #[test]
    fn open_top_reports_unwritable_topdir() {
        let top = tempfile::tempdir().unwrap();
        let gone = top.path().join("missing/nested");
        assert!(open_top(&gone, top_trash(&gone, 1000, false)).is_err());
    }

    fn mode_of(p: &Path) -> u32 {
        use std::os::unix::fs::PermissionsExt;
        fs::metadata(p).unwrap().permissions().mode() & 0o7777
    }

    fn sticky_dot_trash(top: &Path) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let dot = top.join(".Trash");
        fs::create_dir(&dot).unwrap();
        fs::set_permissions(&dot, fs::Permissions::from_mode(0o1777)).unwrap();
        dot
    }

    #[test]
    fn unexpected_shared_trash_error_is_reported() {
        let tmp = tempfile::tempdir().unwrap();
        fs::write(tmp.path().join(".Trash"), "no longer a directory").unwrap();
        let error = open_top(tmp.path(), top_trash(tmp.path(), 1000, true)).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::NotADirectory);
        assert!(!tmp.path().join(".Trash-1000").exists());
    }

    #[test]
    fn existing_user_trash_symlink_rejected() {
        let top = tempfile::tempdir().unwrap();
        let elsewhere = tempfile::tempdir().unwrap();
        let dot = sticky_dot_trash(top.path());
        symlink(elsewhere.path(), dot.join("1000")).unwrap();
        // Shared is untrusted: fall through to the private trash.
        let t = open_top(top.path(), top_trash(top.path(), 1000, true)).unwrap();
        assert_eq!(t.files, top.path().join(".Trash-1000/files"));
        // A symlinked private trash is an error.
        let top2 = tempfile::tempdir().unwrap();
        symlink(elsewhere.path(), top2.path().join(".Trash-1000")).unwrap();
        let err = open_top(top2.path(), top_trash(top2.path(), 1000, false)).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(fs::read_dir(elsewhere.path()).unwrap().count(), 0);
    }

    #[test]
    fn existing_user_trash_loose_mode_rejected() {
        use std::os::unix::fs::PermissionsExt;
        let top = tempfile::tempdir().unwrap();
        let dot = sticky_dot_trash(top.path());
        fs::create_dir(dot.join("1000")).unwrap();
        fs::set_permissions(dot.join("1000"), fs::Permissions::from_mode(0o755)).unwrap();
        let t = open_top(top.path(), top_trash(top.path(), 1000, true)).unwrap();
        assert_eq!(t.files, top.path().join(".Trash-1000/files"));

        let top2 = tempfile::tempdir().unwrap();
        let private = top2.path().join(".Trash-1000");
        fs::create_dir(&private).unwrap();
        fs::set_permissions(&private, fs::Permissions::from_mode(0o755)).unwrap();
        let err = open_top(top2.path(), top_trash(top2.path(), 1000, false)).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
    }

    #[test]
    fn existing_user_trash_ok_when_0700_and_ours() {
        use std::os::unix::fs::PermissionsExt;
        let top = tempfile::tempdir().unwrap();
        let dot = sticky_dot_trash(top.path());
        fs::create_dir(dot.join("1000")).unwrap();
        fs::set_permissions(dot.join("1000"), fs::Permissions::from_mode(0o700)).unwrap();
        let t = open_top(top.path(), top_trash(top.path(), 1000, true)).unwrap();
        assert_eq!(t.files, dot.join("1000/files"));
    }

    #[test]
    fn private_trash_created_0700() {
        let top = tempfile::tempdir().unwrap();
        let t = open_top(top.path(), top_trash(top.path(), 1000, false)).unwrap();
        assert_eq!(t.files, top.path().join(".Trash-1000/files"));
        assert_eq!(mode_of(&top.path().join(".Trash-1000")), 0o700);
    }

    #[test]
    fn symlinked_files_dir_in_topdir_trash_rejected() {
        let top = tempfile::tempdir().unwrap();
        let elsewhere = tempfile::tempdir().unwrap();
        let root = top.path().join(".Trash-1000");
        fs::create_dir(&root).unwrap();
        symlink(elsewhere.path(), root.join("files")).unwrap();
        let f = top.path().join("a");
        fs::write(&f, "x").unwrap();
        let trash = TrashDir::at_topdir(&root, top.path().to_path_buf());
        assert!(matches!(move_to_trash(&f, &trash), Err(TrashError::Io(_))));
        assert!(f.exists());
        assert_eq!(fs::read_dir(elsewhere.path()).unwrap().count(), 0);
    }
}
