//! Git access through the `git` CLI. UI-free; every call blocks, so run it on
//! a background thread.

mod cmd;
mod diff;
mod ops;
mod status;

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

pub use cmd::{Git, GitError, needs_editor, needs_terminal};
pub use diff::{DiffHunk, DiffSide, HunkAction, MAX_PATCH_BYTES, Patch};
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
        #[cfg(target_os = "macos")]
        let git = git.resolve_system_program()?;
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
                let top = path_from_git(bytes);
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

impl Repo {
    /// Read a file at HEAD for comparison with an in-memory editor buffer.
    /// A new file has an empty base. Ignored files have no base.
    pub fn editor_base(&self, path: &Path) -> Option<Vec<u8>> {
        let relative = path.strip_prefix(self.top()).ok()?;
        let mut object = std::ffi::OsString::from("HEAD:");
        object.push(relative);
        let output = self.git.run_capped(
            &self.top,
            &[OsStr::new("cat-file"), OsStr::new("blob"), &object],
            None,
            None,
            4 * 1024 * 1024,
            &[0],
        );
        match output {
            Ok((output, false)) => Some(output.stdout),
            Ok((_, true)) => None,
            Err(GitError::Failed {
                code: Some(128), ..
            }) => match self.git.run(
                &self.top,
                &[
                    // check-ignore rejects literal pathspec magic. The
                    // relative prefix keeps filenames from introducing magic.
                    OsStr::new("--no-literal-pathspecs"),
                    OsStr::new("check-ignore"),
                    OsStr::new("-q"),
                    OsStr::new("--"),
                    Path::new(".").join(relative).as_os_str(),
                ],
                None,
                None,
            ) {
                Err(GitError::Failed { code: Some(1), .. }) => Some(Vec::new()),
                _ => None,
            },
            Err(_) => None,
        }
    }
}

/// A path as git prints it: raw bytes on Unix, UTF-8 on Windows.
#[cfg(unix)]
pub(crate) fn path_from_git(bytes: &[u8]) -> PathBuf {
    use std::os::unix::ffi::OsStrExt;
    PathBuf::from(std::ffi::OsStr::from_bytes(bytes))
}

/// A path as git prints it: raw bytes on Unix, UTF-8 on Windows.
#[cfg(windows)]
pub(crate) fn path_from_git(bytes: &[u8]) -> PathBuf {
    PathBuf::from(String::from_utf8_lossy(bytes).into_owned())
}
