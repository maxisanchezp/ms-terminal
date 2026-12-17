//! Write operations: staging, committing and talking to the remote.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use crate::{Entry, GitError, Repo};

/// One git invocation, described without any shell quoting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Op<'a> {
    Stage(&'a [PathBuf]),
    Unstage { paths: &'a [PathBuf], unborn: bool },
    Discard(&'a Path),
    LastMessage,
    Commit { amend: bool },
    Fetch,
    Pull,
    Push,
    PushSetUpstream,
    Remotes,
    LocalBranches,
    SwitchBranch(&'a OsStr),
}

/// The argv for `op`, one element per argument: paths are never split or
/// quoted, and always follow `--`.
pub fn op_args(op: &Op) -> Vec<OsString> {
    fn base(args: &[&str]) -> Vec<OsString> {
        args.iter().map(OsString::from).collect()
    }
    fn with_paths(mut args: Vec<OsString>, paths: &[PathBuf]) -> Vec<OsString> {
        args.extend(paths.iter().map(|p| p.as_os_str().to_owned()));
        args
    }
    match op {
        Op::Stage(paths) => with_paths(base(&["add", "-A", "--"]), paths),
        Op::Unstage {
            paths,
            unborn: false,
        } => with_paths(base(&["restore", "--staged", "--"]), paths),
        Op::Unstage {
            paths,
            unborn: true,
        } => with_paths(base(&["rm", "--cached", "-r", "-q", "--"]), paths),
        Op::Discard(path) => with_paths(
            base(&["restore", "--worktree", "--"]),
            &[path.to_path_buf()],
        ),
        Op::LastMessage => base(&["--no-optional-locks", "log", "-1", "--format=%B"]),
        Op::Commit { amend: false } => base(&["commit", "-F", "-"]),
        Op::Commit { amend: true } => base(&["commit", "-F", "-", "--amend"]),
        Op::Fetch => base(&["fetch"]),
        Op::Pull => base(&["pull"]),
        Op::Push => base(&["push"]),
        Op::PushSetUpstream => base(&["push", "-u", "origin", "HEAD"]),
        Op::Remotes => base(&["--no-optional-locks", "remote"]),
        Op::LocalBranches => base(&[
            "for-each-ref",
            "--sort=refname",
            "--format=%(refname:strip=2)",
            "refs/heads/",
        ]),
        Op::SwitchBranch(branch) => {
            let mut args = base(&["switch", "--no-guess", "--no-overwrite-ignore", "--"]);
            args.push((*branch).to_owned());
            args
        }
    }
}

impl Repo {
    fn exec(
        &self,
        op: &Op,
        stdin: Option<&[u8]>,
        cancel: Option<&AtomicBool>,
    ) -> Result<std::process::Output, GitError> {
        self.exec_with(self.git(), op, stdin, cancel)
    }

    fn exec_with(
        &self,
        git: &crate::Git,
        op: &Op,
        stdin: Option<&[u8]>,
        cancel: Option<&AtomicBool>,
    ) -> Result<std::process::Output, GitError> {
        let owned = op_args(op);
        let args: Vec<&OsStr> = owned.iter().map(OsString::as_os_str).collect();
        git.run(&self.top, &args, stdin, cancel)
    }

    /// Stages `paths`, including deletions.
    pub fn stage(&self, paths: &[PathBuf], cancel: Option<&AtomicBool>) -> Result<(), GitError> {
        if paths.is_empty() {
            return Ok(());
        }
        self.exec(&Op::Stage(paths), None, cancel).map(drop)
    }

    /// Unstages `paths`; set `unborn` when HEAD has no commit yet.
    pub fn unstage(
        &self,
        paths: &[PathBuf],
        unborn: bool,
        cancel: Option<&AtomicBool>,
    ) -> Result<(), GitError> {
        if paths.is_empty() {
            return Ok(());
        }
        self.exec(&Op::Unstage { paths, unborn }, None, cancel)
            .map(drop)
    }

    /// Discards the working-tree changes of a tracked entry. Untracked entries
    /// are refused: the caller moves them to the trash.
    pub fn discard(&self, entry: &Entry, cancel: Option<&AtomicBool>) -> Result<(), GitError> {
        if entry.untracked {
            return Err(GitError::Failed {
                code: None,
                stderr: "untracked files are trashed by the caller".to_owned(),
            });
        }
        self.exec(&Op::Discard(&entry.path), None, cancel).map(drop)
    }

    /// List the names of local branches without resolving or changing HEAD.
    pub fn local_branches(&self) -> Result<Vec<OsString>, GitError> {
        let output = self.exec(&Op::LocalBranches, None, None)?;
        Ok(output
            .stdout
            .split(|byte| *byte == b'\n')
            .filter(|line| !line.is_empty())
            .map(|line| crate::path_from_git(line).into_os_string())
            .collect())
    }

    pub fn switch_branch(&self, branch: &OsStr) -> Result<(), GitError> {
        self.exec(&Op::SwitchBranch(branch), None, None).map(drop)
    }

    /// The full message of HEAD (ending in one newline), or `None` on an unborn branch.
    pub fn last_commit_message(&self) -> Result<Option<String>, GitError> {
        match self.exec(&Op::LastMessage, None, None) {
            Ok(out) => {
                // `%B` pads the message with an extra blank line; keep exactly
                // one trailing newline.
                let text = String::from_utf8_lossy(&out.stdout);
                Ok(Some(format!("{}\n", text.trim_end_matches('\n'))))
            }
            // `log` on an unborn branch: "does not have any commits yet".
            Err(GitError::Failed {
                code: Some(128),
                stderr,
            }) if stderr.contains("does not have any commits") => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// Commits the index with `message` (read from stdin, so any text is safe).
    pub fn commit(
        &self,
        message: &str,
        amend: bool,
        cancel: Option<&AtomicBool>,
    ) -> Result<(), GitError> {
        self.exec(&Op::Commit { amend }, Some(message.as_bytes()), cancel)
            .map(drop)
    }

    pub fn fetch(&self, cancel: &AtomicBool) -> Result<(), GitError> {
        self.exec(&Op::Fetch, None, Some(cancel)).map(drop)
    }

    /// Pulls with the user's configured strategy; a merge never opens an editor.
    pub fn pull(&self, cancel: &AtomicBool) -> Result<(), GitError> {
        let git = self.git().clone().with_env("GIT_MERGE_AUTOEDIT", "no");
        self.exec_with(&git, &Op::Pull, None, Some(cancel))
            .map(drop)
    }

    /// Pushes; a branch with no upstream is retried once as
    /// `push -u origin HEAD` when the remote `origin` exists.
    pub fn push(&self, cancel: &AtomicBool) -> Result<(), GitError> {
        match self.exec(&Op::Push, None, Some(cancel)) {
            Ok(_) => Ok(()),
            // If `git remote` itself fails, the original push error stands.
            Err(GitError::Failed { stderr, .. })
                if stderr.contains("has no upstream branch")
                    && self.has_origin().unwrap_or(false) =>
            {
                self.exec(&Op::PushSetUpstream, None, Some(cancel))
                    .map(drop)
            }
            Err(e) => Err(e),
        }
    }

    fn has_origin(&self) -> Result<bool, GitError> {
        let out = self.exec(&Op::Remotes, None, None)?;
        Ok(String::from_utf8_lossy(&out.stdout)
            .lines()
            .any(|l| l == "origin"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strs(v: Vec<OsString>) -> Vec<String> {
        v.into_iter()
            .map(|s| s.to_string_lossy().into_owned())
            .collect()
    }

    #[test]
    fn stage_args_end_paths_after_double_dash() {
        let paths = [PathBuf::from("-weird name")];
        assert_eq!(
            strs(op_args(&Op::Stage(&paths))),
            ["add", "-A", "--", "-weird name"]
        );
    }

    #[test]
    fn unborn_unstage_uses_rm_cached() {
        let paths = [PathBuf::from("a b"), PathBuf::from("c")];
        assert_eq!(
            strs(op_args(&Op::Unstage {
                paths: &paths,
                unborn: true
            })),
            ["rm", "--cached", "-r", "-q", "--", "a b", "c"]
        );
        assert_eq!(
            strs(op_args(&Op::Unstage {
                paths: &paths,
                unborn: false
            })),
            ["restore", "--staged", "--", "a b", "c"]
        );
    }

    #[test]
    fn commit_args_read_message_from_stdin() {
        assert_eq!(
            strs(op_args(&Op::Commit { amend: false })),
            ["commit", "-F", "-"]
        );
        assert_eq!(
            strs(op_args(&Op::Commit { amend: true })),
            ["commit", "-F", "-", "--amend"]
        );
    }

    #[test]
    fn discard_and_remote_args() {
        assert_eq!(
            strs(op_args(&Op::Discard(Path::new("-x")))),
            ["restore", "--worktree", "--", "-x"]
        );
        assert_eq!(
            strs(op_args(&Op::PushSetUpstream)),
            ["push", "-u", "origin", "HEAD"]
        );
    }
}
