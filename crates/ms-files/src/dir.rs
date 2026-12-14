//! Directory listing for the explorer.

use std::collections::HashSet;
use std::ffi::{OsStr, OsString};
use std::io;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryKind {
    Dir,
    File,
    Symlink { to_dir: bool },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirEntryInfo {
    pub name: OsString,
    pub path: PathBuf,
    pub kind: EntryKind,
    pub ignored: bool,
    /// A dot name, or on Windows the hidden attribute.
    pub hidden: bool,
}

/// Lists the children of `dir`: directories first (symlinks to directories
/// count as directories), then case-insensitive name, ties by raw bytes.
/// `.git` and our own save temp files are hidden.
pub fn list_dir(dir: &Path) -> io::Result<Vec<DirEntryInfo>> {
    let mut entries = Vec::new();
    for item in std::fs::read_dir(dir)? {
        let item = match item {
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            result => result?,
        };
        let name = item.file_name();
        if is_hidden_by_us(&name) {
            continue;
        }
        let path = item.path();
        let file_type = match item.file_type() {
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            result => result?,
        };
        let kind = if file_type.is_symlink() {
            let to_dir = std::fs::metadata(&path).is_ok_and(|m| m.is_dir());
            EntryKind::Symlink { to_dir }
        } else if file_type.is_dir() {
            EntryKind::Dir
        } else {
            EntryKind::File
        };
        let hidden = name.as_encoded_bytes().starts_with(b".") || has_hidden_attribute(&item);
        entries.push(DirEntryInfo {
            name,
            path,
            kind,
            ignored: false,
            hidden,
        });
    }

    let visible = not_ignored_names(dir);
    for e in &mut entries {
        e.ignored = !visible.contains(&e.name);
    }

    entries.sort_by(|a, b| {
        is_dir_like(b.kind)
            .cmp(&is_dir_like(a.kind))
            .then_with(|| folded(&a.name).cmp(&folded(&b.name)))
            .then_with(|| a.name.as_encoded_bytes().cmp(b.name.as_encoded_bytes()))
    });
    Ok(entries)
}

/// Windows marks hidden entries with an attribute, not a dot name. The
/// attributes come with the directory listing, so this does not touch the disk.
#[cfg(windows)]
fn has_hidden_attribute(item: &std::fs::DirEntry) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_HIDDEN: u32 = 0x2;
    item.metadata()
        .is_ok_and(|meta| meta.file_attributes() & FILE_ATTRIBUTE_HIDDEN != 0)
}

#[cfg(not(windows))]
fn has_hidden_attribute(_: &std::fs::DirEntry) -> bool {
    false
}

fn is_hidden_by_us(name: &OsStr) -> bool {
    let bytes = name.as_encoded_bytes();
    bytes == b".git" || (bytes.starts_with(b".") && contains(bytes, b".ms-tmp-"))
}

fn contains(hay: &[u8], needle: &[u8]) -> bool {
    hay.windows(needle.len()).any(|w| w == needle)
}

fn is_dir_like(kind: EntryKind) -> bool {
    matches!(kind, EntryKind::Dir | EntryKind::Symlink { to_dir: true })
}

fn folded(name: &OsStr) -> String {
    name.to_string_lossy().to_lowercase()
}

/// Names of the direct children the ignore rules do not exclude. Walk errors
/// are skipped: an unreadable entry then counts as ignored, which only dims it.
fn not_ignored_names(dir: &Path) -> HashSet<OsString> {
    ignore::WalkBuilder::new(dir)
        .max_depth(Some(1))
        .hidden(false)
        .require_git(false)
        .parents(true)
        .build()
        .filter_map(Result::ok)
        .filter(|e| e.depth() == 1)
        .map(|e| e.file_name().to_owned())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn names(v: &[DirEntryInfo]) -> Vec<String> {
        v.iter()
            .map(|e| e.name.to_string_lossy().into_owned())
            .collect()
    }

    fn hidden(v: &[DirEntryInfo], name: &str) -> bool {
        v.iter().find(|e| e.name == name).unwrap().hidden
    }

    #[test]
    fn dot_names_are_hidden() {
        let d = tempfile::tempdir().unwrap();
        fs::write(d.path().join(".env"), "").unwrap();
        fs::write(d.path().join("plain"), "").unwrap();
        let v = list_dir(d.path()).unwrap();
        assert!(hidden(&v, ".env"));
        assert!(!hidden(&v, "plain"));
    }

    #[cfg(windows)]
    #[test]
    fn the_windows_hidden_attribute_hides_an_entry() {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Storage::FileSystem::{FILE_ATTRIBUTE_HIDDEN, SetFileAttributesW};
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("secret");
        fs::create_dir(&path).unwrap();
        let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
        // SAFETY: `wide` is a NUL-terminated path.
        assert_ne!(
            unsafe { SetFileAttributesW(wide.as_ptr(), FILE_ATTRIBUTE_HIDDEN) },
            0
        );
        assert!(hidden(&list_dir(d.path()).unwrap(), "secret"));
    }

    #[test]
    fn list_dir_orders_dirs_first_case_insensitive() {
        let d = tempfile::tempdir().unwrap();
        fs::create_dir(d.path().join("b")).unwrap();
        fs::create_dir(d.path().join("C")).unwrap();
        fs::write(d.path().join("B.txt"), "").unwrap();
        fs::write(d.path().join("a.txt"), "").unwrap();
        fs::write(d.path().join("z.txt"), "").unwrap();
        let got = list_dir(d.path()).unwrap();
        assert_eq!(names(&got), ["b", "C", "a.txt", "B.txt", "z.txt"]);
    }

    #[test]
    fn list_dir_hides_git_dir_and_our_temp_files() {
        let d = tempfile::tempdir().unwrap();
        fs::create_dir(d.path().join(".git")).unwrap();
        fs::write(d.path().join(".x.ms-tmp-123"), "").unwrap();
        fs::write(d.path().join(".env"), "").unwrap();
        let got = list_dir(d.path()).unwrap();
        assert_eq!(names(&got), [".env"]);
    }

    #[test]
    fn list_dir_marks_gitignored_entries() {
        let d = tempfile::tempdir().unwrap();
        fs::write(d.path().join(".gitignore"), "*.log\ntarget/\n").unwrap();
        fs::write(d.path().join("x.log"), "").unwrap();
        fs::create_dir(d.path().join("target")).unwrap();
        fs::write(d.path().join("a.rs"), "").unwrap();
        let got = list_dir(d.path()).unwrap();
        let ign = |n: &str| got.iter().find(|e| e.name == n).unwrap().ignored;
        assert!(ign("x.log"));
        assert!(ign("target"));
        assert!(!ign("a.rs"));
        assert!(!ign(".gitignore"));
    }

    #[test]
    fn list_dir_respects_parent_gitignore() {
        let d = tempfile::tempdir().unwrap();
        fs::write(d.path().join(".gitignore"), "gen/\n").unwrap();
        fs::create_dir_all(d.path().join("sub/gen")).unwrap();
        fs::create_dir(d.path().join("sub/src")).unwrap();
        let got = list_dir(&d.path().join("sub")).unwrap();
        let ign = |n: &str| got.iter().find(|e| e.name == n).unwrap().ignored;
        assert!(ign("gen"));
        assert!(!ign("src"));
    }

    #[cfg(unix)]
    #[test]
    fn list_dir_symlink_to_dir_sorts_as_dir_and_is_not_followed_for_kind() {
        use std::os::unix::fs::symlink;
        let d = tempfile::tempdir().unwrap();
        fs::create_dir(d.path().join("real")).unwrap();
        fs::write(d.path().join("a.txt"), "").unwrap();
        symlink("real", d.path().join("link")).unwrap();
        symlink("nowhere", d.path().join("dangling")).unwrap();
        let got = list_dir(d.path()).unwrap();
        assert_eq!(names(&got), ["link", "real", "a.txt", "dangling"]);
        let kind = |n: &str| got.iter().find(|e| e.name == n).unwrap().kind;
        assert_eq!(kind("link"), EntryKind::Symlink { to_dir: true });
        assert_eq!(kind("dangling"), EntryKind::Symlink { to_dir: false });
        assert_eq!(kind("real"), EntryKind::Dir);
        let pos = |n: &str| got.iter().position(|e| e.name == n).unwrap();
        assert!(pos("link") < pos("a.txt"));
    }
}
