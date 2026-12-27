//! Private, crash-safe backups of unsaved editor buffers.
//!
//! Each backup is a content file plus a `.origin` sidecar holding the original
//! path: the raw bytes on Unix, UTF-8 on Windows (see `encode_original`). Both
//! are written via temp file + rename.

use std::ffi::OsString;
use std::fs::{DirBuilder, File, OpenOptions, TryLockError};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::ops::rename_no_replace;

const ORIGIN_SUFFIX: &str = ".origin";
const FAILURE_LOG: &str = "backup-errors.txt";
const MAX_NAME_BYTES: usize = 100;
/// Windows cannot lock a directory handle, so a session locks this file in it.
#[cfg(windows)]
const SESSION_LOCK: &str = ".lock";

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone)]
pub struct RecoveryStore {
    dir: PathBuf,
    _session: Option<Arc<Session>>,
}

#[derive(Debug)]
struct Session {
    dir: PathBuf,
    // The kernel releases the lock even on abrupt process exit.
    lock: Option<File>,
}

impl Drop for Session {
    fn drop(&mut self) {
        // Unlock before closing: a program another thread is starting holds a
        // copy of the handle until it execs, and closing ours alone would leave
        // the session looking alive until then.
        if let Some(lock) = self.lock.take() {
            let _ = lock.unlock();
        }
        // The lock file is the marker `visit_leftovers` needs to see a session
        // directory, so it may only go away together with the directory.
        #[cfg(windows)]
        if !holds_only_the_lock(&self.dir) {
            return;
        }
        #[cfg(windows)]
        let _ = std::fs::remove_file(self.dir.join(SESSION_LOCK));
        // Only empty sessions can be removed. Keep every leftover backup.
        let _ = std::fs::remove_dir(&self.dir);
    }
}

/// Whether the session directory holds nothing but its (unlocked) lock file.
/// Anything else is a backup that the next start must still find, which only
/// works while the lock file stays behind to mark the directory as a session.
#[cfg(windows)]
fn holds_only_the_lock(dir: &Path) -> bool {
    match std::fs::read_dir(dir) {
        Ok(rd) => rd
            .flatten()
            .all(|e| e.file_name().as_encoded_bytes() == SESSION_LOCK.as_bytes()),
        Err(_) => false,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecoveryEntry {
    pub file: PathBuf,
    pub original: PathBuf,
}

fn fnv1a64(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |h, &b| {
        (h ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3)
    })
}

/// The `.origin` sidecar bytes. Unix keeps the exact raw path bytes.
#[cfg(unix)]
fn encode_original(path: &Path) -> io::Result<Vec<u8>> {
    use std::os::unix::ffi::OsStrExt;
    Ok(path.as_os_str().as_bytes().to_vec())
}

#[cfg(unix)]
fn decode_original(raw: Vec<u8>) -> io::Result<PathBuf> {
    use std::os::unix::ffi::OsStringExt;
    Ok(PathBuf::from(OsString::from_vec(raw)))
}

/// Windows paths are UTF-16 that may be ill-formed; only valid Unicode is
/// stored (as UTF-8) so reading it back never builds a path from guessed bytes.
#[cfg(windows)]
fn encode_original(path: &Path) -> io::Result<Vec<u8>> {
    path.to_str().map(|s| s.as_bytes().to_vec()).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "path is not valid Unicode and cannot be recorded",
        )
    })
}

#[cfg(windows)]
fn decode_original(raw: Vec<u8>) -> io::Result<PathBuf> {
    String::from_utf8(raw)
        .map(PathBuf::from)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

/// A directory only the current user can use. Unix: mode 0700. Windows: the
/// per-user data directory is already private, so no mode is set.
fn create_private_dir(dir: &Path, recursive: bool) -> io::Result<()> {
    let mut builder = DirBuilder::new();
    builder.recursive(recursive);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(dir)
}

fn entry_name(original: &Path) -> String {
    let hash = fnv1a64(original.as_os_str().as_encoded_bytes());
    let mut name: String = original
        .file_name()
        .map(|n| {
            n.as_encoded_bytes()
                .iter()
                .map(|&b| {
                    if b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-') {
                        b as char
                    } else {
                        '_'
                    }
                })
                .collect()
        })
        .unwrap_or_else(|| "untitled".to_string());
    name.truncate(MAX_NAME_BYTES);
    format!("{hash:016x}-{name}")
}

fn origin_path(content: &Path) -> PathBuf {
    let mut os = content.as_os_str().to_owned();
    os.push(ORIGIN_SUFFIX);
    PathBuf::from(os)
}

fn write_private(target: &Path, bytes: &[u8]) -> io::Result<()> {
    let dir = target.parent().unwrap_or(Path::new("."));
    let name = target.file_name().unwrap_or_default();
    let mut tmp_name = OsString::from(".");
    tmp_name.push(name);
    tmp_name.push(format!(
        ".{}.{}.tmp",
        std::process::id(),
        TEMP_COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    let tmp = dir.join(tmp_name);
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    // Mode 0600 on Unix; on Windows the private directory is the protection.
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut f = options.open(&tmp)?;
    let result = (|| {
        f.write_all(bytes)?;
        f.sync_all()?;
        std::fs::rename(&tmp, target)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

fn ignore_not_found(r: io::Result<()>) -> io::Result<()> {
    match r {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

/// The handle a session holds exclusively for its lifetime.
#[cfg(unix)]
fn open_session_lock(dir: &Path) -> io::Result<File> {
    File::open(dir)
}

#[cfg(windows)]
fn open_session_lock(dir: &Path) -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(dir.join(SESSION_LOCK))
}

/// Opens the lock of a session directory found on disk, for a shared lock.
/// `NotFound`/`NotADirectory` mean it is gone or not a session directory.
#[cfg(unix)]
fn open_leftover_lock(dir: &Path) -> io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt;
    OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(dir)
}

#[cfg(windows)]
fn open_leftover_lock(dir: &Path) -> io::Result<File> {
    // Never creates the lock: a directory without one holds no live session.
    OpenOptions::new().read(true).open(dir.join(SESSION_LOCK))
}

impl RecoveryStore {
    /// Nothing touches the disk until the first write.
    pub fn new(dir: PathBuf) -> RecoveryStore {
        RecoveryStore {
            dir,
            _session: None,
        }
    }

    /// Allocate a private directory for one running instance.
    pub fn session(root: &Path) -> io::Result<Self> {
        create_private_dir(root, true)?;
        loop {
            let sequence = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
            let dir = root.join(format!("session-{}-{sequence}", std::process::id()));
            match create_private_dir(&dir, false) {
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                result => result?,
            }
            let lock = open_session_lock(&dir)?;
            lock.lock()?;
            return Ok(Self {
                _session: Some(Arc::new(Session {
                    dir: dir.clone(),
                    lock: Some(lock),
                })),
                dir,
            });
        }
    }

    /// List legacy flat backups and backups whose session lock is free.
    pub fn leftovers(root: &Path) -> io::Result<Vec<RecoveryEntry>> {
        let mut entries = Vec::new();
        Self::visit_leftovers(root, |store| {
            entries.extend(store.list()?);
            Ok(())
        })?;
        entries.sort_by(|a, b| a.file.cmp(&b.file));
        Ok(entries)
    }

    /// Visit the legacy directory and each inactive session under a shared lock.
    pub fn visit_leftovers(
        root: &Path,
        mut visit: impl FnMut(&Self) -> io::Result<()>,
    ) -> io::Result<()> {
        visit(&Self::new(root.to_owned()))?;
        let children = match std::fs::read_dir(root) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            result => result?,
        };
        for child in children {
            let child = child?;
            if !child
                .file_name()
                .as_encoded_bytes()
                .starts_with(b"session-")
            {
                continue;
            }
            let dir = child.path();
            let lock = match open_leftover_lock(&dir) {
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
                    ) =>
                {
                    continue;
                }
                result => result?,
            };
            match lock.try_lock_shared() {
                Ok(()) => visit(&Self::new(dir))?,
                Err(TryLockError::WouldBlock) => continue,
                Err(TryLockError::Error(e)) => return Err(e),
            }
        }
        Ok(())
    }

    /// Record failed signal backups beside any copies that were successfully saved.
    pub fn record_failures(&self, errors: &[String]) -> io::Result<()> {
        write_private(&self.dir.join(FAILURE_LOG), errors.join("\n").as_bytes())
    }

    pub fn failure_log(&self) -> Option<PathBuf> {
        let path = self.dir.join(FAILURE_LOG);
        path.is_file().then_some(path)
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn write(&self, original: &Path, text: &str) -> io::Result<PathBuf> {
        create_private_dir(&self.dir, true)?;
        let content = self.dir.join(entry_name(original));
        // The sidecar first: a crash in between leaves an `.origin` without
        // content (skipped by `list`), never content nobody can attribute.
        write_private(&origin_path(&content), &encode_original(original)?)?;
        write_private(&content, text.as_bytes())?;
        Ok(content)
    }

    /// Move an existing backup of `original` aside (to `<name>~<unix_secs>`,
    /// `-2`, `-3`... on collision) so a later `write` cannot overwrite it.
    /// `list` still reports it. Nothing to do when there is no backup.
    pub fn preserve(&self, original: &Path) -> io::Result<()> {
        self.preserve_with(original, &rename_no_replace)
    }

    /// The content moves first: were the `.origin` move to fail after it, the
    /// copy is unlisted but never lost, and the live name is free. Try to
    /// roll the content back; if that fails too, leave it aside.
    fn preserve_with(
        &self,
        original: &Path,
        rename: &dyn Fn(&Path, &Path) -> io::Result<()>,
    ) -> io::Result<()> {
        let content = self.dir.join(entry_name(original));
        if !content.exists() {
            return Ok(());
        }
        let secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let base = format!("{}~{secs}", entry_name(original));
        for n in 1u32.. {
            let name = if n == 1 {
                base.clone()
            } else {
                format!("{base}-{n}")
            };
            let to = self.dir.join(name);
            if to.exists() || origin_path(&to).exists() {
                continue;
            }
            rename(&content, &to)?;
            let from_origin = origin_path(&content);
            if from_origin.exists()
                && let Err(e) = rename(&from_origin, &origin_path(&to))
            {
                let _ = rename(&to, &content);
                return Err(e);
            }
            return Ok(());
        }
        unreachable!()
    }

    pub fn remove(&self, original: &Path) -> io::Result<()> {
        let content = self.dir.join(entry_name(original));
        ignore_not_found(std::fs::remove_file(origin_path(&content)))?;
        ignore_not_found(std::fs::remove_file(&content))
    }

    pub fn list(&self) -> io::Result<Vec<RecoveryEntry>> {
        let rd = match std::fs::read_dir(&self.dir) {
            Ok(rd) => rd,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(vec![]),
            Err(e) => return Err(e),
        };
        let mut names = Vec::new();
        for entry in rd {
            names.push(entry?.file_name());
        }
        names.sort();
        let mut out = Vec::new();
        for name in names {
            if name.as_encoded_bytes().starts_with(b".") {
                continue;
            }
            let file = self.dir.join(&name);
            match std::fs::read(origin_path(&file)) {
                Ok(raw) => match decode_original(raw) {
                    Ok(original) => out.push(RecoveryEntry { file, original }),
                    // Unattributable on this platform: the backup stays on disk.
                    Err(e) if e.kind() == io::ErrorKind::InvalidData => {}
                    Err(e) => return Err(e),
                },
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => return Err(e),
            }
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn simultaneous_sessions_keep_independent_backups() {
        let (tmp, _) = store();
        let root = tmp.path();
        let path = Path::new("/project/shared.origin");
        let first = RecoveryStore::session(root).unwrap();
        let second = RecoveryStore::session(root).unwrap();
        first.write(path, "first").unwrap();
        second.write(path, "second").unwrap();
        assert!(RecoveryStore::leftovers(root).unwrap().is_empty());
        drop(first);
        second.remove(path).unwrap();
        let entries = RecoveryStore::leftovers(root).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(std::fs::read_to_string(&entries[0].file).unwrap(), "first");
    }

    #[cfg(unix)]
    #[test]
    fn leftovers_include_legacy_entries_and_keep_raw_path_bytes() {
        use std::os::unix::ffi::OsStringExt;
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("recovery");
        assert!(RecoveryStore::leftovers(&root).unwrap().is_empty());
        let path = PathBuf::from(OsString::from_vec(b"/project/a\xff".to_vec()));
        let legacy = RecoveryStore::new(root.clone())
            .write(&path, "legacy")
            .unwrap();
        let current = RecoveryStore::session(&root).unwrap();
        assert_ne!(current.write(&path, "current").unwrap(), legacy);
        assert_eq!(
            RecoveryStore::leftovers(&root).unwrap(),
            [RecoveryEntry {
                file: legacy,
                original: path.clone()
            }]
        );
        let session_dir = current.dir().to_owned();
        current.remove(&path).unwrap();
        drop(current);
        assert!(!session_dir.exists());
    }

    fn store() -> (tempfile::TempDir, RecoveryStore) {
        let t = tempfile::tempdir().unwrap();
        let s = RecoveryStore::new(t.path().join("recovery"));
        (t, s)
    }

    #[test]
    fn entry_name_is_stable_and_sanitized() {
        let a = entry_name(Path::new("/a/b/file.rs"));
        assert_eq!(a, entry_name(Path::new("/a/b/file.rs")));
        assert_ne!(a, entry_name(Path::new("/a/c/file.rs")));
        assert!(a.ends_with("-file.rs"));
        assert_eq!(a.len(), 16 + 1 + "file.rs".len());
        let u = entry_name(Path::new("/a/my fíle.rs"));
        assert!(u.ends_with("-my_f__le.rs"), "{u}");
        assert!(entry_name(Path::new("/a/..")).ends_with("-untitled"));
        let long = "x".repeat(300);
        assert_eq!(
            entry_name(Path::new(&format!("/a/{long}"))).len(),
            16 + 1 + 100
        );
    }

    #[test]
    fn write_then_list_round_trips() {
        let (_t, s) = store();
        let orig = Path::new("/work/src/main.rs");
        let file = s.write(orig, "fn main() {}\n").unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "fn main() {}\n");
        let list = s.list().unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].file, file);
        assert_eq!(list[0].original, orig);
    }

    #[test]
    fn write_overwrites_same_original() {
        let (_t, s) = store();
        let orig = Path::new("/work/a.txt");
        s.write(orig, "one").unwrap();
        let f = s.write(orig, "two").unwrap();
        assert_eq!(std::fs::read_to_string(f).unwrap(), "two");
        assert_eq!(s.list().unwrap().len(), 1);
    }

    #[test]
    fn preserve_moves_existing_pair_aside_and_list_keeps_it() {
        let (_t, s) = store();
        let orig = Path::new("/work/a.txt");
        s.write(orig, "old").unwrap();
        s.preserve(orig).unwrap();
        s.write(orig, "new").unwrap();
        let list = s.list().unwrap();
        assert_eq!(list.len(), 2);
        assert!(list.iter().all(|e| e.original == orig));
        let mut texts: Vec<String> = list
            .iter()
            .map(|e| std::fs::read_to_string(&e.file).unwrap())
            .collect();
        texts.sort();
        assert_eq!(texts, ["new", "old"]);
        // Removing this session's copy leaves the preserved one.
        s.remove(orig).unwrap();
        let left = s.list().unwrap();
        assert_eq!(left.len(), 1);
        assert_eq!(std::fs::read_to_string(&left[0].file).unwrap(), "old");
    }

    #[test]
    fn preserve_without_existing_is_noop() {
        let (_t, s) = store();
        s.preserve(Path::new("/work/a.txt")).unwrap();
        assert!(s.list().unwrap().is_empty());
        s.write(Path::new("/work/b.txt"), "x").unwrap();
        s.preserve(Path::new("/work/a.txt")).unwrap();
        assert_eq!(s.list().unwrap().len(), 1);
    }

    #[test]
    fn preserve_never_overwrites() {
        let (_t, s) = store();
        let orig = Path::new("/work/a.txt");
        for text in ["one", "two", "three"] {
            s.write(orig, text).unwrap();
            s.preserve(orig).unwrap();
        }
        let mut texts: Vec<String> = s
            .list()
            .unwrap()
            .iter()
            .map(|e| std::fs::read_to_string(&e.file).unwrap())
            .collect();
        texts.sort();
        assert_eq!(texts, ["one", "three", "two"]);
    }

    #[cfg(windows)]
    #[test]
    fn non_ascii_path_round_trips_through_the_origin_record() {
        let (_t, s) = store();
        let orig = Path::new(r"C:\Usuarios\José\proyecto\señal-日本語.rs");
        let file = s.write(orig, "texto\n").unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "texto\n");
        let list = s.list().unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].file, file);
        assert_eq!(list[0].original, orig);
    }

    #[cfg(windows)]
    #[test]
    fn path_that_is_not_unicode_is_refused_with_a_clear_error() {
        use std::os::windows::ffi::OsStringExt;
        let (_t, s) = store();
        let bad = PathBuf::from(OsString::from_wide(&[0x43, 0x3a, 0x5c, 0xd800]));
        let err = s.write(&bad, "x").unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        assert!(s.list().unwrap().is_empty());
    }

    #[cfg(windows)]
    #[test]
    fn session_lock_hides_a_live_session_and_cleans_up_when_dropped() {
        let root = tempfile::tempdir().unwrap();
        let session = RecoveryStore::session(root.path()).unwrap();
        let dir = session.dir().to_owned();
        session.write(Path::new(r"C:\a.txt"), "x").unwrap();
        assert!(RecoveryStore::leftovers(root.path()).unwrap().is_empty());
        session.remove(Path::new(r"C:\a.txt")).unwrap();
        drop(session);
        assert!(!dir.exists());
    }

    #[cfg(unix)]
    #[test]
    fn dir_is_0700_and_files_0600() {
        use std::os::unix::fs::PermissionsExt;
        let (_t, s) = store();
        let f = s.write(Path::new("/work/a.txt"), "x").unwrap();
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(s.dir()), 0o700);
        assert_eq!(mode(&f), 0o600);
        let mut origin = f.clone().into_os_string();
        origin.push(".origin");
        assert_eq!(mode(Path::new(&origin)), 0o600);
    }

    #[test]
    fn remove_is_idempotent() {
        let (_t, s) = store();
        let orig = Path::new("/work/a.txt");
        s.remove(orig).unwrap();
        s.write(orig, "x").unwrap();
        s.remove(orig).unwrap();
        s.remove(orig).unwrap();
        assert!(s.list().unwrap().is_empty());
    }

    #[test]
    fn list_skips_orphans_and_missing_dir() {
        let (_t, s) = store();
        assert!(s.list().unwrap().is_empty());
        s.write(Path::new("/work/a.txt"), "x").unwrap();
        let d = s.dir();
        std::fs::write(d.join("0000000000000000-orphan"), "x").unwrap();
        std::fs::write(d.join("0000000000000001-lonely.origin"), "/x").unwrap();
        std::fs::write(d.join(".tmp-leftover.1.0.tmp"), "x").unwrap();
        let list = s.list().unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].original, Path::new("/work/a.txt"));
    }

    #[test]
    fn preserve_rolls_back_when_origin_rename_fails() {
        let (_t, s) = store();
        let orig = Path::new("/work/a.txt");
        let content = s.write(orig, "old").unwrap();
        let fail_origin = |from: &Path, to: &Path| {
            if from
                .as_os_str()
                .as_encoded_bytes()
                .ends_with(ORIGIN_SUFFIX.as_bytes())
            {
                Err(io::Error::other("injected"))
            } else {
                rename_no_replace(from, to)
            }
        };
        assert!(s.preserve_with(orig, &fail_origin).is_err());
        // The content is back under its live name, still listed.
        assert_eq!(std::fs::read_to_string(&content).unwrap(), "old");
        let list = s.list().unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].file, content);
    }

    #[test]
    fn preserve_keeps_aside_copy_when_rollback_fails_too() {
        let (_t, s) = store();
        let orig = Path::new("/work/a.txt");
        let content = s.write(orig, "old").unwrap();
        let fail_after_first = |from: &Path, to: &Path| {
            if from
                .as_os_str()
                .as_encoded_bytes()
                .ends_with(ORIGIN_SUFFIX.as_bytes())
                || to == content
            {
                Err(io::Error::other("injected"))
            } else {
                rename_no_replace(from, to)
            }
        };
        assert!(s.preserve_with(orig, &fail_after_first).is_err());
        // Content sits aside (unlisted, not lost); the live name is free.
        assert!(!content.exists());
        let aside: Vec<_> = std::fs::read_dir(s.dir())
            .unwrap()
            .map(|e| e.unwrap().path())
            // Only the file name: the temp dir itself may contain `~` (8.3 names).
            .filter(|p| {
                p.file_name()
                    .is_some_and(|n| n.to_string_lossy().contains('~'))
            })
            .collect();
        assert_eq!(aside.len(), 1);
        assert_eq!(std::fs::read_to_string(&aside[0]).unwrap(), "old");
    }

    #[test]
    fn preserve_permission_failure_keeps_the_copy() {
        let (_t, s) = store();
        let orig = Path::new("/work/a.txt");
        let content = s.write(orig, "old").unwrap();
        let err = s
            .preserve_with(orig, &|_, _| Err(io::ErrorKind::PermissionDenied.into()))
            .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(std::fs::read_to_string(content).unwrap(), "old");
        assert_eq!(s.list().unwrap().len(), 1);
    }

    #[test]
    fn failed_shutdown_backup_is_reported_even_without_a_content_file() {
        let root = tempfile::tempdir().unwrap();
        let session = RecoveryStore::session(root.path()).unwrap();
        session
            .record_failures(&["/project/file: disk full".into()])
            .unwrap();
        let logs = || {
            let mut logs = Vec::new();
            RecoveryStore::visit_leftovers(root.path(), |store| {
                logs.extend(store.failure_log());
                Ok(())
            })
            .unwrap();
            logs
        };
        assert!(logs().is_empty());
        drop(session);
        let logs = logs();
        assert_eq!(logs.len(), 1);
        assert_eq!(
            std::fs::read_to_string(&logs[0]).unwrap(),
            "/project/file: disk full"
        );
    }
}
