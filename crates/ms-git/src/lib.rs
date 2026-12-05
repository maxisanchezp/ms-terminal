//! Git access through the `git` CLI. UI-free; every call blocks, so run it on
//! a background thread.

mod cmd;
mod diff;
mod ops;
mod status;

use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

pub use cmd::{Git, GitError, needs_editor, needs_terminal};
pub use diff::{DiffSide, MAX_PATCH_BYTES, Patch};
pub use ops::{Op, op_args};
pub use status::{Branch, Change, Entry, Status, StatusParseError, parse_status};

/// A discovered repository, identified by its top-level directory.
#[derive(Debug, Clone)]
pub struct Repo {
    top: PathBuf,
    git: Git,
}

impl Repo {
    /// Finds the repository containing `root`. Returns `Ok(None)` only when git
    /// exits 128 with "not a git repository" or "must be run in a work tree"
    /// (a bare repository or a `.git` directory); every other failure is an
    /// `Err`.
    pub fn discover(git: Git, root: &Path) -> Result<Option<Repo>, GitError> {
        let args: [&OsStr; 3] = [
            OsStr::new("--no-optional-locks"),
            OsStr::new("rev-parse"),
            OsStr::new("--show-toplevel"),
        ];
        match git.run(root, &args, None, None) {
            Ok(out) => {
                let mut bytes = out.stdout.as_slice();
                while let Some(rest) = bytes.strip_suffix(b"\n") {
                    bytes = rest;
                }
                if bytes.is_empty() {
                    return Ok(None);
                }
                let top = PathBuf::from(OsStr::from_bytes(bytes));
                Ok(Some(Repo { top, git }))
            }
            Err(GitError::Failed {
                code: Some(128),
                stderr,
            }) if stderr.contains("not a git repository")
                || stderr.contains("must be run in a work tree") =>
            {
                Ok(None)
            }
            Err(e) => Err(e),
        }
    }

    pub fn top(&self) -> &Path {
        &self.top
    }

    pub(crate) fn git(&self) -> &Git {
        &self.git
    }
}
