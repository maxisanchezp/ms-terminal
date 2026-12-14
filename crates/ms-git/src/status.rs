//! `git status --porcelain=v2 -z --branch` parsing.

use std::ffi::OsStr;
use std::path::PathBuf;

use crate::{GitError, Repo};

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Status {
    pub branch: Branch,
    pub entries: Vec<Entry>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Branch {
    /// `None` when detached.
    pub head: Option<String>,
    pub unborn: bool,
    pub upstream: Option<String>,
    pub ahead: u32,
    pub behind: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// Relative to the repository top; raw bytes.
    pub path: PathBuf,
    pub orig_path: Option<PathBuf>,
    pub staged: Option<Change>,
    pub unstaged: Option<Change>,
    pub untracked: bool,
    pub conflicted: bool,
    pub submodule: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change {
    Modified,
    Added,
    Deleted,
    Renamed,
    Copied,
    TypeChanged,
}

impl Change {
    pub fn badge(&self) -> char {
        match self {
            Change::Modified => 'M',
            Change::Added => 'A',
            Change::Deleted => 'D',
            Change::Renamed => 'R',
            Change::Copied => 'C',
            Change::TypeChanged => 'T',
        }
    }
}

impl Entry {
    pub fn badge(&self) -> char {
        if self.untracked {
            '?'
        } else if self.conflicted {
            'U'
        } else if let Some(c) = self.unstaged.or(self.staged) {
            c.badge()
        } else {
            ' '
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusParseError(pub String);

impl std::fmt::Display for StatusParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "unparsable git status: {}", self.0)
    }
}

impl std::error::Error for StatusParseError {}

impl Repo {
    pub fn status(&self) -> Result<Status, GitError> {
        let args = [
            "--no-optional-locks",
            "status",
            "--porcelain=v2",
            "-z",
            "--branch",
            "--untracked-files=normal",
        ]
        .map(OsStr::new);
        let out = self.git().run(&self.top, &args, None, None)?;
        parse_status(&out.stdout).map_err(|e| GitError::Failed {
            code: None,
            stderr: e.to_string(),
        })
    }
}

fn bad(what: &str, record: &[u8]) -> StatusParseError {
    StatusParseError(format!("{what}: {}", String::from_utf8_lossy(record)))
}

fn path_of(bytes: &[u8]) -> PathBuf {
    crate::path_from_git(bytes)
}

fn change_of(c: u8) -> Result<Option<Change>, StatusParseError> {
    Ok(Some(match c {
        b'.' => return Ok(None),
        b'M' => Change::Modified,
        b'A' => Change::Added,
        b'D' => Change::Deleted,
        b'R' => Change::Renamed,
        b'C' => Change::Copied,
        b'T' => Change::TypeChanged,
        other => {
            return Err(StatusParseError(format!(
                "unknown change code {:?}",
                other as char
            )));
        }
    }))
}

/// Splits `record` into `n` space-separated fields; the last one keeps any
/// remaining spaces (it is the path).
fn fields(record: &[u8], n: usize) -> Result<Vec<&[u8]>, StatusParseError> {
    let parts: Vec<&[u8]> = record.splitn(n, |&b| b == b' ').collect();
    if parts.len() == n && !parts[n - 1].is_empty() {
        Ok(parts)
    } else {
        Err(bad("short record", record))
    }
}

fn parse_branch_header(branch: &mut Branch, record: &[u8]) {
    let text = String::from_utf8_lossy(record);
    let Some(rest) = text.strip_prefix("# branch.") else {
        return;
    };
    let (key, value) = rest.split_once(' ').unwrap_or((rest, ""));
    match key {
        "oid" => branch.unborn = value == "(initial)",
        "head" => branch.head = (value != "(detached)").then(|| value.to_string()),
        "upstream" => branch.upstream = Some(value.to_string()),
        "ab" => {
            for part in value.split(' ') {
                if let Some(n) = part.strip_prefix('+') {
                    branch.ahead = n.parse().unwrap_or(0);
                } else if let Some(n) = part.strip_prefix('-') {
                    branch.behind = n.parse().unwrap_or(0);
                }
            }
        }
        _ => {}
    }
}

fn entry(path: PathBuf, xy: &[u8], sub: &[u8], record: &[u8]) -> Result<Entry, StatusParseError> {
    if xy.len() != 2 {
        return Err(bad("bad XY", record));
    }
    Ok(Entry {
        path,
        orig_path: None,
        staged: change_of(xy[0])?,
        unstaged: change_of(xy[1])?,
        untracked: false,
        conflicted: false,
        submodule: sub.first() == Some(&b'S'),
    })
}

pub fn parse_status(bytes: &[u8]) -> Result<Status, StatusParseError> {
    let mut status = Status::default();
    let mut records = bytes.split(|&b| b == 0).filter(|r| !r.is_empty());
    while let Some(record) = records.next() {
        match record[0] {
            b'#' => parse_branch_header(&mut status.branch, record),
            b'1' => {
                let f = fields(record, 9)?;
                status
                    .entries
                    .push(entry(path_of(f[8]), f[1], f[2], record)?);
            }
            b'2' => {
                let f = fields(record, 10)?;
                let mut e = entry(path_of(f[9]), f[1], f[2], record)?;
                let orig = records
                    .next()
                    .ok_or_else(|| bad("missing original path", record))?;
                e.orig_path = Some(path_of(orig));
                status.entries.push(e);
            }
            b'u' => {
                let f = fields(record, 11)?;
                let mut e = entry(path_of(f[10]), b"..", f[2], record)?;
                e.conflicted = true;
                status.entries.push(e);
            }
            b'?' => {
                let path = record.strip_prefix(b"? ").filter(|p| !p.is_empty());
                let path = path.ok_or_else(|| bad("short record", record))?;
                status.entries.push(Entry {
                    path: path_of(path),
                    orig_path: None,
                    staged: None,
                    unstaged: None,
                    untracked: true,
                    conflicted: false,
                    submodule: false,
                });
            }
            b'!' => {}
            _ => return Err(bad("unknown record", record)),
        }
    }
    Ok(status)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::needs_terminal;

    fn p(s: &str) -> PathBuf {
        PathBuf::from(s)
    }

    #[test]
    fn parses_branch_headers_with_upstream_and_ab() {
        let s = parse_status(
            b"# branch.oid abc\0# branch.head main\0# branch.upstream origin/main\0# branch.ab +2 -1\0",
        )
        .unwrap();
        assert_eq!(s.branch.head.as_deref(), Some("main"));
        assert_eq!(s.branch.upstream.as_deref(), Some("origin/main"));
        assert_eq!((s.branch.ahead, s.branch.behind), (2, 1));
        assert!(!s.branch.unborn);
        assert!(s.entries.is_empty());
    }

    #[test]
    fn parses_detached_and_unborn() {
        let s = parse_status(b"# branch.oid (initial)\0# branch.head (detached)\0").unwrap();
        assert_eq!(s.branch.head, None);
        assert!(s.branch.unborn);
    }

    #[test]
    fn parses_ordinary_changed_entry() {
        let s = parse_status(b"1 .M N... 100644 100644 100644 h1 h2 src/a b.rs\0").unwrap();
        let e = &s.entries[0];
        assert_eq!(e.path, p("src/a b.rs"));
        assert_eq!(e.unstaged, Some(Change::Modified));
        assert_eq!(e.staged, None);
        assert_eq!(e.badge(), 'M');
        assert!(!e.untracked && !e.conflicted && !e.submodule);
    }

    #[test]
    fn parses_staged_added_and_deleted() {
        let s = parse_status(
            b"1 A. N... 000000 100644 100644 h1 h2 n.rs\x001 .D N... 100644 100644 000000 h1 h2 d.rs\0",
        )
        .unwrap();
        assert_eq!(s.entries[0].staged, Some(Change::Added));
        assert_eq!(s.entries[0].badge(), 'A');
        assert_eq!(s.entries[1].unstaged, Some(Change::Deleted));
    }

    #[test]
    fn parses_rename_entry_with_orig_path() {
        let s =
            parse_status(b"2 R. N... 100644 100644 100644 h1 h2 R100 new.rs\0old.rs\0? after\0")
                .unwrap();
        let e = &s.entries[0];
        assert_eq!(e.staged, Some(Change::Renamed));
        assert_eq!(e.path, p("new.rs"));
        assert_eq!(e.orig_path, Some(p("old.rs")));
        assert_eq!(s.entries[1].path, p("after"));
    }

    #[test]
    fn parses_untracked_and_unmerged() {
        let s = parse_status(b"? x\0u UU N... 100644 100644 100644 100644 h1 h2 h3 f\0").unwrap();
        assert!(s.entries[0].untracked);
        assert_eq!(s.entries[0].badge(), '?');
        assert_eq!(s.entries[0].path, p("x"));
        assert!(s.entries[1].conflicted);
        assert_eq!(s.entries[1].badge(), 'U');
        assert_eq!(s.entries[1].path, p("f"));
    }

    #[test]
    fn parses_submodule_flag() {
        let s = parse_status(b"1 .M SC.. 160000 160000 160000 h1 h2 sub\0").unwrap();
        assert!(s.entries[0].submodule);
        let s = parse_status(b"1 .M N... 160000 160000 160000 h1 h2 sub\0").unwrap();
        assert!(!s.entries[0].submodule);
    }

    #[cfg(unix)]
    #[test]
    fn keeps_non_utf8_and_newline_paths_verbatim() {
        use std::os::unix::ffi::OsStrExt;

        let mut input = b"? ".to_vec();
        input.extend_from_slice(b"a\nb\xff");
        input.push(0);
        let s = parse_status(&input).unwrap();
        assert_eq!(s.entries[0].path.as_os_str().as_bytes(), b"a\nb\xff");
    }

    #[test]
    fn rejects_truncated_entries() {
        assert!(parse_status(b"1 .M N...\0").is_err());
        assert!(parse_status(b"2 R. N... 100644 100644 100644 h1 h2 R100 new.rs\0").is_err());
    }

    #[test]
    fn needs_terminal_detects_prompts() {
        assert!(needs_terminal(
            "fatal: could not read Username for 'https://x': terminal prompts disabled"
        ));
        assert!(!needs_terminal("error: failed to push some refs"));
    }
}
