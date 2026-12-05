//! Pure model of the git panel: which entry shows in which section, whether a
//! commit is allowed and the branch line.

use ms_git::{Branch, Entry, Status};

/// The two lists of the panel.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Sections {
    pub staged: Vec<Entry>,
    pub changes: Vec<Entry>,
}

/// Split `status` into the Staged and Changes sections, each sorted by path.
/// An entry with changes on both sides is in both; untracked and conflicted
/// entries are only in Changes.
pub fn sections(status: &Status) -> Sections {
    let mut out = Sections::default();
    for entry in &status.entries {
        if !entry.conflicted && entry.staged.is_some() {
            out.staged.push(entry.clone());
        }
        if entry.conflicted || entry.untracked || entry.unstaged.is_some() {
            out.changes.push(entry.clone());
        }
    }
    out.staged.sort_by(|a, b| a.path.cmp(&b.path));
    out.changes.sort_by(|a, b| a.path.cmp(&b.path));
    out
}

/// A commit needs a message and something to commit (or an amend).
pub fn can_commit(staged: usize, message: &str, amend: bool) -> bool {
    !message.trim().is_empty() && (staged > 0 || amend)
}

/// Why a commit is refused, when it is: the text for a toast.
pub fn commit_blocker(staged: usize, message: &str, amend: bool) -> Option<&'static str> {
    if staged == 0 && !amend {
        Some("Nothing to commit")
    } else if message.trim().is_empty() {
        Some("Enter a commit message")
    } else {
        None
    }
}

/// False for an untracked directory (`dir/`): `git diff` cannot show one.
pub fn has_diff(entry: &Entry) -> bool {
    !(entry.untracked && entry.path.as_os_str().as_encoded_bytes().ends_with(b"/"))
}

/// The letter shown on a row: the staged change in the Staged section, the
/// working-tree state (`?` untracked, `U` conflicted) in Changes.
pub fn row_badge(entry: &Entry, staged_section: bool) -> char {
    if staged_section {
        entry.staged.map_or(' ', |c| c.badge())
    } else if entry.untracked {
        '?'
    } else if entry.conflicted {
        'U'
    } else {
        entry.unstaged.map_or(' ', |c| c.badge())
    }
}

/// `"main ↑2 ↓1"`, `"main"`, `"detached HEAD"` or `"main (no commits yet)"`.
pub fn branch_line(b: &Branch) -> String {
    let Some(head) = &b.head else {
        return "detached HEAD".to_owned();
    };
    if b.unborn {
        return format!("{head} (no commits yet)");
    }
    let mut line = head.clone();
    if b.upstream.is_some() {
        if b.ahead > 0 {
            line.push_str(&format!(" \u{2191}{}", b.ahead));
        }
        if b.behind > 0 {
            line.push_str(&format!(" \u{2193}{}", b.behind));
        }
    }
    line
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::prelude::v1::test;

    use ms_git::Change;

    use super::*;

    fn entry(path: &str) -> Entry {
        Entry {
            path: PathBuf::from(path),
            orig_path: None,
            staged: None,
            unstaged: None,
            untracked: false,
            conflicted: false,
            submodule: false,
        }
    }

    fn paths(list: &[Entry]) -> Vec<&str> {
        list.iter().map(|e| e.path.to_str().unwrap()).collect()
    }

    #[test]
    fn sections_split_and_sort() {
        let staged_only = Entry {
            staged: Some(Change::Added),
            ..entry("z_staged")
        };
        let unstaged_only = Entry {
            unstaged: Some(Change::Modified),
            ..entry("m_unstaged")
        };
        let both = Entry {
            staged: Some(Change::Modified),
            unstaged: Some(Change::Modified),
            ..entry("b_both")
        };
        let untracked = Entry {
            untracked: true,
            ..entry("a_untracked")
        };
        let conflicted = Entry {
            conflicted: true,
            ..entry("c_conflict")
        };
        let status = Status {
            branch: Branch::default(),
            entries: vec![staged_only, unstaged_only, both, untracked, conflicted],
        };
        let s = sections(&status);
        assert_eq!(paths(&s.staged), ["b_both", "z_staged"]);
        assert_eq!(
            paths(&s.changes),
            ["a_untracked", "b_both", "c_conflict", "m_unstaged"]
        );
    }

    #[test]
    fn row_badge_follows_the_section() {
        let both = Entry {
            staged: Some(Change::Added),
            unstaged: Some(Change::Deleted),
            ..entry("f")
        };
        assert_eq!(row_badge(&both, true), 'A');
        assert_eq!(row_badge(&both, false), 'D');
        let new = Entry {
            untracked: true,
            ..entry("n")
        };
        assert_eq!(row_badge(&new, false), '?');
        let conflict = Entry {
            conflicted: true,
            ..entry("c")
        };
        assert_eq!(row_badge(&conflict, false), 'U');
    }

    #[test]
    fn can_commit_rules() {
        assert!(!can_commit(0, "msg", false));
        assert!(can_commit(0, "msg", true));
        assert!(!can_commit(3, "  \n", false));
        assert!(can_commit(1, "x", false));
    }

    #[test]
    fn commit_blocker_explains_refusal() {
        assert_eq!(commit_blocker(0, "msg", false), Some("Nothing to commit"));
        assert_eq!(commit_blocker(0, "", false), Some("Nothing to commit"));
        assert_eq!(
            commit_blocker(2, "  \n", false),
            Some("Enter a commit message")
        );
        assert_eq!(commit_blocker(0, "", true), Some("Enter a commit message"));
        assert_eq!(commit_blocker(1, "x", false), None);
        assert_eq!(commit_blocker(0, "x", true), None);
    }

    #[test]
    fn untracked_directory_has_no_diff() {
        let dir = Entry {
            untracked: true,
            ..entry("newdir/")
        };
        let file = Entry {
            untracked: true,
            ..entry("newdir/a.rs")
        };
        let tracked = entry("src/");
        assert!(!has_diff(&dir));
        assert!(has_diff(&file));
        assert!(has_diff(&tracked));
    }

    #[test]
    fn branch_line_variants() {
        let main = |upstream: Option<&str>, ahead, behind| Branch {
            head: Some("main".into()),
            unborn: false,
            upstream: upstream.map(Into::into),
            ahead,
            behind,
        };
        assert_eq!(
            branch_line(&main(Some("origin/main"), 2, 1)),
            "main \u{2191}2 \u{2193}1"
        );
        assert_eq!(
            branch_line(&main(Some("origin/main"), 0, 3)),
            "main \u{2193}3"
        );
        assert_eq!(branch_line(&main(None, 0, 0)), "main");
        assert_eq!(
            branch_line(&Branch {
                head: None,
                ..Branch::default()
            }),
            "detached HEAD"
        );
        assert_eq!(
            branch_line(&Branch {
                head: Some("main".into()),
                unborn: true,
                ..Branch::default()
            }),
            "main (no commits yet)"
        );
    }
}
