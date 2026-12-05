//! Private, crash-safe backups of unsaved editor buffers.
//!
//! Each backup is a content file plus a `.origin` sidecar holding the raw
//! bytes of the original path. Both are written via temp file + rename.

use std::ffi::OsString;
use std::fs::{DirBuilder, OpenOptions};
use std::io::{self, Write};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::ops::rename_no_replace;

const ORIGIN_SUFFIX: &str = ".origin";
const MAX_NAME_BYTES: usize = 100;

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone)]
pub struct RecoveryStore {
    dir: PathBuf,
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

fn entry_name(original: &Path) -> String {
    let hash = fnv1a64(original.as_os_str().as_bytes());
    let mut name: String = original
        .file_name()
        .map(|n| {
            n.as_bytes()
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
    let result = (|| {
        let mut f = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp)?;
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

impl RecoveryStore {
    /// Nothing touches the disk until the first write.
    pub fn new(dir: PathBuf) -> RecoveryStore {
        RecoveryStore { dir }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn write(&self, original: &Path, text: &str) -> io::Result<PathBuf> {
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&self.dir)?;
        let content = self.dir.join(entry_name(original));
        // The sidecar first: a crash in between leaves an `.origin` without
        // content (skipped by `list`), never content nobody can attribute.
        write_private(&origin_path(&content), original.as_os_str().as_bytes())?;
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
            let bytes = name.as_bytes();
            if bytes.starts_with(b".") || bytes.ends_with(ORIGIN_SUFFIX.as_bytes()) {
                continue;
            }
            let file = self.dir.join(&name);
            match std::fs::read(origin_path(&file)) {
                Ok(raw) => out.push(RecoveryEntry {
                    file,
                    original: PathBuf::from(OsString::from_vec(raw)),
                }),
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
    use std::os::unix::fs::PermissionsExt;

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

    #[test]
    fn dir_is_0700_and_files_0600() {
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
                .as_bytes()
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
                .as_bytes()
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
            .filter(|p| p.to_string_lossy().contains('~'))
            .collect();
        assert_eq!(aside.len(), 1);
        assert_eq!(std::fs::read_to_string(&aside[0]).unwrap(), "old");
    }

    #[test]
    fn preserve_origin_failure_never_hides_the_copy() {
        use std::os::unix::fs::PermissionsExt;
        let (_t, s) = store();
        let orig = Path::new("/work/a.txt");
        let content = s.write(orig, "old").unwrap();
        // A read-only dir fails every rename; nothing may move or vanish.
        std::fs::set_permissions(s.dir(), std::fs::Permissions::from_mode(0o500)).unwrap();
        let r = s.preserve(orig);
        std::fs::set_permissions(s.dir(), std::fs::Permissions::from_mode(0o700)).unwrap();
        if r.is_err() {
            assert_eq!(std::fs::read_to_string(&content).unwrap(), "old");
            assert_eq!(s.list().unwrap().len(), 1);
        }
    }
}
