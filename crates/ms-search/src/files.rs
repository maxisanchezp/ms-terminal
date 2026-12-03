use ignore::WalkBuilder;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

pub const MAX_FILES: usize = 200_000;

#[derive(Debug, Default, PartialEq, Eq)]
pub struct FileList {
    pub files: Vec<PathBuf>,
    pub truncated: bool,
}

pub fn list_files(root: &Path, cancel: &AtomicBool) -> FileList {
    list_files_capped(root, MAX_FILES, cancel)
}

/// Hidden-name rule: a component starting with `.` is skipped, except `.github`
/// and `.config`. `.git` is always skipped (directory or worktree file).
fn name_allowed(name: &std::ffi::OsStr) -> bool {
    let b = name.as_encoded_bytes();
    if b.first() != Some(&b'.') {
        return true;
    }
    b == b".github" || b == b".config"
}

pub(crate) fn list_files_capped(root: &Path, cap: usize, cancel: &AtomicBool) -> FileList {
    let mut out = FileList::default();
    let walker = WalkBuilder::new(root)
        .hidden(false)
        .parents(true)
        .git_ignore(true)
        .git_exclude(true)
        .git_global(true)
        .ignore(true)
        .require_git(false)
        .follow_links(false)
        .sort_by_file_name(|a, b| a.cmp(b))
        .filter_entry(|e| e.depth() == 0 || name_allowed(e.file_name()))
        .build();
    for entry in walker {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        let Ok(entry) = entry else { continue };
        if !entry.file_type().is_some_and(|t| t.is_file()) {
            continue;
        }
        let Ok(rel) = entry.path().strip_prefix(root) else {
            continue;
        };
        if out.files.len() >= cap {
            out.truncated = true;
            break;
        }
        out.files.push(rel.to_path_buf());
    }
    out.files.sort();
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn touch(root: &Path, rel: &str) {
        let p = root.join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, "x").unwrap();
    }

    fn names(l: &FileList) -> Vec<String> {
        l.files
            .iter()
            .map(|p| p.to_string_lossy().into_owned())
            .collect()
    }

    fn run(root: &Path) -> FileList {
        list_files(root, &AtomicBool::new(false))
    }

    #[test]
    fn respects_gitignore() {
        let d = tempfile::tempdir().unwrap();
        fs::create_dir(d.path().join(".git")).unwrap();
        fs::write(d.path().join(".gitignore"), "target/\n").unwrap();
        touch(d.path(), "src/a.rs");
        touch(d.path(), "target/x");
        assert_eq!(names(&run(d.path())), ["src/a.rs"]);
    }

    #[test]
    fn respects_gitignore_without_git_repo() {
        let d = tempfile::tempdir().unwrap();
        fs::write(d.path().join(".gitignore"), "build/\n").unwrap();
        touch(d.path(), "src/a.rs");
        touch(d.path(), "build/x");
        assert_eq!(names(&run(d.path())), ["src/a.rs"]);
    }

    #[test]
    fn skips_dot_git_and_hidden_but_keeps_github() {
        let d = tempfile::tempdir().unwrap();
        touch(d.path(), ".git/config");
        touch(d.path(), ".hidden");
        touch(d.path(), ".github/w.yml");
        touch(d.path(), ".github/.secret");
        touch(d.path(), "pkg/.config/app.toml");
        touch(d.path(), "pkg/.cache/x");
        assert_eq!(
            names(&run(d.path())),
            [".github/w.yml", "pkg/.config/app.toml"]
        );
    }

    #[test]
    fn dot_git_file_is_skipped() {
        let d = tempfile::tempdir().unwrap();
        fs::write(d.path().join(".git"), "gitdir: /elsewhere\n").unwrap();
        touch(d.path(), "a.rs");
        assert_eq!(names(&run(d.path())), ["a.rs"]);
    }

    #[test]
    fn truncates_at_cap() {
        let d = tempfile::tempdir().unwrap();
        for n in ["a", "b", "c", "d"] {
            touch(d.path(), n);
        }
        let l = list_files_capped(d.path(), 3, &AtomicBool::new(false));
        assert_eq!(l.files.len(), 3);
        assert!(l.truncated);
        let mut sorted = l.files.clone();
        sorted.sort();
        assert_eq!(l.files, sorted);
    }

    #[test]
    fn truncation_keeps_the_same_files_every_time() {
        let d = tempfile::tempdir().unwrap();
        for n in ["f", "d", "h", "b", "a", "g", "c", "e"] {
            touch(d.path(), n);
        }
        for _ in 0..5 {
            let l = list_files_capped(d.path(), 3, &AtomicBool::new(false));
            assert_eq!(names(&l), ["a", "b", "c"]);
            assert!(l.truncated);
        }
    }

    #[test]
    fn exactly_cap_files_is_not_truncated() {
        let d = tempfile::tempdir().unwrap();
        for n in ["a", "b", "c"] {
            touch(d.path(), n);
        }
        let l = list_files_capped(d.path(), 3, &AtomicBool::new(false));
        assert_eq!(l.files.len(), 3);
        assert!(!l.truncated);
    }

    #[test]
    fn cancel_stops_walk() {
        let d = tempfile::tempdir().unwrap();
        touch(d.path(), "a");
        let cancel = AtomicBool::new(true);
        cancel.store(true, Ordering::Relaxed);
        let l = list_files(d.path(), &cancel);
        assert!(l.files.is_empty());
        assert!(!l.truncated);
    }

    #[test]
    fn output_is_sorted() {
        let d = tempfile::tempdir().unwrap();
        for n in ["z.rs", "a/b.rs", "a.rs", "m/n/o.rs"] {
            touch(d.path(), n);
        }
        let l = run(d.path());
        let mut s = l.files.clone();
        s.sort();
        assert_eq!(l.files, s);
        assert_eq!(l.files.len(), 4);
    }

    #[cfg(unix)]
    #[test]
    fn symlinks_are_not_followed_or_listed() {
        use std::os::unix::fs::symlink;
        let d = tempfile::tempdir().unwrap();
        touch(d.path(), "real/a.rs");
        symlink(d.path().join("real/a.rs"), d.path().join("link.rs")).unwrap();
        symlink(d.path(), d.path().join("real/loop")).unwrap();
        symlink(d.path().join("real"), d.path().join("dirlink")).unwrap();
        assert_eq!(names(&run(d.path())), ["real/a.rs"]);
    }
}
