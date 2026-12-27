//! The single place that spawns `git`.

use std::ffi::{OsStr, OsString};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

#[derive(Debug)]
pub enum GitError {
    NotInstalled,
    Failed { code: Option<i32>, stderr: String },
    NeedsTerminal { stderr: String },
    Cancelled,
    Io(io::Error),
}

impl std::fmt::Display for GitError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            GitError::NotInstalled => write!(f, "git is not installed"),
            GitError::Failed { stderr, .. } | GitError::NeedsTerminal { stderr } => {
                write!(f, "{}", stderr.trim())
            }
            GitError::Cancelled => write!(f, "cancelled"),
            GitError::Io(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for GitError {}

impl From<io::Error> for GitError {
    fn from(e: io::Error) -> Self {
        if e.kind() == io::ErrorKind::NotFound {
            GitError::NotInstalled
        } else {
            GitError::Io(e)
        }
    }
}

/// True when git's stderr says it wanted a terminal (prompt, pinentry, ssh).
pub fn needs_terminal(stderr: &str) -> bool {
    const MARKERS: [&str; 7] = [
        "terminal prompts disabled",
        "could not read Username",
        "could not read Password",
        "Host key verification failed",
        "Permission denied (publickey",
        "pinentry",
        "Inappropriate ioctl for device",
    ];
    MARKERS.iter().any(|m| stderr.contains(m))
}

/// True when git wanted an editor but none could run (no terminal).
pub fn needs_editor(stderr: &str) -> bool {
    const MARKERS: [&str; 3] = [
        "terminal is dumb",
        "problem with the editor",
        "unable to start editor",
    ];
    let lower = stderr.to_lowercase();
    MARKERS.iter().any(|m| lower.contains(m))
}

#[derive(Debug, Clone)]
pub struct Git {
    program: PathBuf,
    env: Vec<(OsString, OsString)>,
}

/// Most bytes of stdout used as an error message when stderr is empty.
const MAX_ERROR_TEXT: usize = 8 * 1024;

const POLL: Duration = Duration::from_millis(5);
const CANCEL_POLL: Duration = Duration::from_millis(50);

impl Git {
    pub fn system() -> Git {
        Git {
            program: PathBuf::from("git"),
            env: Vec::new(),
        }
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn resolve_system_program(mut self) -> Result<Self, GitError> {
        if self.program != Path::new("git") {
            return Ok(self);
        }
        let override_path = self.env.iter().rev().find(|(key, _)| key == "PATH");
        let paths = override_path
            .map(|(_, value)| value.clone())
            .or_else(|| std::env::var_os("PATH"));
        let from_path = which::which_in_global("git", paths)
            .ok()
            .and_then(|mut found| found.next());
        if let Some(path) = from_path
            .as_ref()
            .filter(|path| path.as_path() != Path::new("/usr/bin/git"))
        {
            self.program = path.clone();
            return Ok(self);
        }

        if let Some(path) = from_path {
            // Apple's shim starts the installer when no developer tools are active.
            // xcode-select can check without opening that dialog.
            let mut select = Command::new("/usr/bin/xcode-select");
            select
                .arg("--print-path")
                .envs(self.env.iter().map(|(key, value)| (key, value)));
            if select.output()?.status.success() {
                self.program = path;
                return Ok(self);
            }
        }

        // Finder launches can lack Homebrew or MacPorts on PATH.
        if override_path.is_none()
            && let Some(path) = [
                "/opt/homebrew/bin/git",
                "/usr/local/bin/git",
                "/opt/local/bin/git",
            ]
            .into_iter()
            .find_map(|path| which::which_global(path).ok())
        {
            self.program = path;
            return Ok(self);
        }

        Err(GitError::NotInstalled)
    }

    pub fn with_env(mut self, k: impl Into<OsString>, v: impl Into<OsString>) -> Git {
        self.env.push((k.into(), v.into()));
        self
    }

    /// Replaces the executable (used to run a fake program in tests).
    pub fn with_program(mut self, program: impl Into<PathBuf>) -> Git {
        self.program = program.into();
        self
    }

    /// Runs git with `-C cwd`, returning stdout/stderr on exit status 0.
    pub(crate) fn run(
        &self,
        cwd: &Path,
        args: &[&OsStr],
        stdin: Option<&[u8]>,
        cancel: Option<&AtomicBool>,
    ) -> Result<Output, GitError> {
        self.run_capped(cwd, args, stdin, cancel, usize::MAX, &[0])
            .map(|(out, _)| out)
    }

    /// Like `run`, but reads at most `max_stdout` bytes of stdout: when more is
    /// produced the process group is terminated and the flag is `true`. Exit
    /// codes in `ok_codes` count as success.
    pub(crate) fn run_capped(
        &self,
        cwd: &Path,
        args: &[&OsStr],
        stdin: Option<&[u8]>,
        cancel: Option<&AtomicBool>,
        max_stdout: usize,
        ok_codes: &[i32],
    ) -> Result<(Output, bool), GitError> {
        let mut cmd = Command::new(&self.program);
        cmd.arg("-c")
            .arg("core.fsmonitor=false")
            .arg("-C")
            .arg(cwd)
            .args(args);
        for (k, v) in &self.env {
            cmd.env(k, v);
        }
        // Paths are always literal file names, never globs or pathspec magic.
        cmd.env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_LITERAL_PATHSPECS", "1")
            .stdin(if stdin.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        group::configure(&mut cmd);
        let mut child = cmd.spawn()?;
        let group = match group::Group::new(&child) {
            Ok(group) => group,
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(e.into());
            }
        };

        let stdin_thread = stdin.map(|bytes| {
            let mut pipe = child.stdin.take();
            let data = bytes.to_vec();
            thread::spawn(move || {
                if let Some(p) = pipe.as_mut() {
                    let _ = p.write_all(&data);
                }
            })
        });
        let mut out_pipe = child.stdout.take().expect("piped stdout");
        let mut err_pipe = child.stderr.take().expect("piped stderr");
        let cap_hit = Arc::new(AtomicBool::new(false));
        let out_thread = {
            let cap_hit = Arc::clone(&cap_hit);
            thread::spawn(move || {
                let (buf, hit) = read_capped(&mut out_pipe, max_stdout);
                cap_hit.store(hit, Ordering::Release);
                buf
            })
        };
        let err_thread = thread::spawn(move || read_capped(&mut err_pipe, usize::MAX).0);

        let mut since_cancel_check = Duration::ZERO;
        let mut cancelled = false;
        let mut over_cap = false;
        let mut wait_err: Option<io::Error> = None;
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break Some(status),
                Ok(None) => {}
                Err(e) => {
                    wait_err = Some(e);
                    break group.reap(&mut child);
                }
            }
            if cap_hit.load(Ordering::Acquire) {
                // The reader stopped at the cap: stop git.
                over_cap = true;
                break group.reap(&mut child);
            }
            since_cancel_check += POLL;
            if since_cancel_check >= CANCEL_POLL {
                since_cancel_check = Duration::ZERO;
                if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
                    cancelled = true;
                    break group.reap(&mut child);
                }
            }
            thread::sleep(POLL);
        };

        if let Some(t) = stdin_thread {
            let _ = t.join();
        }
        let stdout = out_thread.join().unwrap_or_default();
        let stderr = err_thread.join().unwrap_or_default();
        if let Some(e) = wait_err {
            return Err(e.into());
        }
        if cancelled {
            return Err(GitError::Cancelled);
        }
        let status = status.ok_or_else(|| io::Error::other("git was not reaped"))?;
        // The reader drops its pipe at the cap, so git may die of SIGPIPE before
        // we kill it; either way the cap flag is the truth.
        let truncated = over_cap || cap_hit.load(Ordering::Acquire);
        let ok = truncated || status.code().is_some_and(|c| ok_codes.contains(&c));
        if !ok {
            let mut stderr = String::from_utf8_lossy(&stderr).into_owned();
            if stderr.trim().is_empty() {
                // Some refusals (e.g. "nothing to commit") are printed on stdout.
                let tail = &stdout[stdout.len().saturating_sub(MAX_ERROR_TEXT)..];
                stderr = String::from_utf8_lossy(tail).into_owned();
            }
            return Err(if needs_terminal(&stderr) {
                GitError::NeedsTerminal { stderr }
            } else {
                GitError::Failed {
                    code: status.code(),
                    stderr,
                }
            });
        }
        Ok((
            Output {
                status,
                stdout,
                stderr,
            },
            truncated,
        ))
    }
}

/// Puts git and everything it starts into one group that can be stopped
/// as a whole, so a cancel never leaves a helper (ssh, hooks) behind.
#[cfg(unix)]
mod group {
    use std::io;
    use std::os::unix::process::CommandExt;
    use std::process::{Child, Command, ExitStatus};
    use std::thread;
    use std::time::{Duration, Instant};

    use super::POLL;

    /// How long a terminated process group may take to exit before it is killed.
    const TERM_GRACE: Duration = Duration::from_secs(2);

    /// Makes the child the leader of a new session and process group.
    pub(super) fn configure(cmd: &mut Command) {
        // SAFETY: the closure runs between fork and exec and only calls
        // `libc::setsid`, which is async-signal-safe and allocates nothing.
        unsafe {
            cmd.pre_exec(|| {
                if libc::setsid() == -1 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
    }

    /// The child's process group; its id is the child's PID.
    pub(super) struct Group(libc::pid_t);

    impl Group {
        pub(super) fn new(child: &Child) -> io::Result<Group> {
            Ok(Group(child.id() as libc::pid_t))
        }

        /// Terminates the process group, and always kills it afterwards (also
        /// when the leader exited within `TERM_GRACE`: other members may ignore
        /// SIGTERM and still hold the pipes). Reaps the child, so no process is
        /// left behind.
        pub(super) fn reap(&self, child: &mut Child) -> Option<ExitStatus> {
            let pid = self.0;
            kill_group(pid, libc::SIGTERM);
            let deadline = Instant::now() + TERM_GRACE;
            // Observe exit without reaping. The child PID stays reserved until
            // the final group signal, even when the leader exits before its
            // descendants.
            while Instant::now() < deadline {
                let mut info = std::mem::MaybeUninit::<libc::siginfo_t>::zeroed();
                // SAFETY: waitid writes to a valid siginfo_t for our own child.
                let result = unsafe {
                    libc::waitid(
                        libc::P_PID,
                        pid as _,
                        info.as_mut_ptr(),
                        libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
                    )
                };
                if result < 0 {
                    if io::Error::last_os_error().kind() == io::ErrorKind::Interrupted {
                        continue;
                    }
                    break;
                }
                // SAFETY: waitid succeeded and the output was zero-initialized.
                if unsafe { info.assume_init().si_pid() } != 0 {
                    break;
                }
                thread::sleep(POLL);
            }
            kill_group(pid, libc::SIGKILL);
            child.wait().ok()
        }
    }

    fn kill_group(pid: libc::pid_t, signal: libc::c_int) {
        // SAFETY: plain syscall; `pid` is our own child, which is its session
        // and process-group leader after `setsid`.
        unsafe {
            libc::kill(-pid, signal);
        }
    }
}

/// Windows has no process groups to signal: git runs in a job object that
/// kills every process in it when terminated or closed.
#[cfg(windows)]
mod group {
    use std::io;
    use std::os::windows::io::AsRawHandle;
    use std::os::windows::process::CommandExt;
    use std::process::{Child, Command, ExitStatus};

    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
        SetInformationJobObject, TerminateJobObject,
    };
    use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

    /// Keeps git from opening a console window next to the app.
    pub(super) fn configure(cmd: &mut Command) {
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    /// A job object holding the child; closing it kills what is left.
    pub(super) struct Group(HANDLE);

    impl Group {
        /// Processes the child starts before it is assigned stay outside
        /// the job; git starts its helpers later than that.
        pub(super) fn new(child: &Child) -> io::Result<Group> {
            // SAFETY: both arguments may be null: default security, no name.
            let job = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
            if job.is_null() {
                return Err(io::Error::last_os_error());
            }
            let group = Group(job);
            // SAFETY: all-zero is a valid value of this plain C struct.
            let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
            limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            // SAFETY: `job` is a live job handle and `limits` is valid for
            // reads of the size passed.
            let set = unsafe {
                SetInformationJobObject(
                    job,
                    JobObjectExtendedLimitInformation,
                    (&raw const limits).cast(),
                    size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                )
            };
            // SAFETY: both handles are live; the child is not yet reaped.
            if set == 0 || unsafe { AssignProcessToJobObject(job, child.as_raw_handle()) } == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(group)
        }

        /// Kills every process in the job and reaps the child.
        pub(super) fn reap(&self, child: &mut Child) -> Option<ExitStatus> {
            // SAFETY: `self.0` is a live job handle.
            unsafe {
                TerminateJobObject(self.0, 1);
            }
            child.wait().ok()
        }
    }

    impl Drop for Group {
        fn drop(&mut self) {
            // SAFETY: the handle is owned by this value and closed only here.
            unsafe {
                CloseHandle(self.0);
            }
        }
    }
}

/// Reads until EOF or until more than `max` bytes were seen. Returns the
/// bytes (at most `max` plus one read chunk, 16 KiB) and whether the cap was
/// exceeded.
fn read_capped(r: &mut impl Read, max: usize) -> (Vec<u8>, bool) {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 16 * 1024];
    loop {
        match r.read(&mut chunk) {
            Ok(0) => return (buf, false),
            Ok(n) => {
                buf.extend_from_slice(&chunk[..n]);
                if buf.len() > max {
                    return (buf, true);
                }
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(_) => return (buf, false),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;
    use std::time::Instant;
    use tempfile::TempDir;

    #[cfg(unix)]
    fn script(dir: &TempDir, name: &str, body: &str) -> PathBuf {
        let path = dir.path().join(name);
        fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    #[cfg(unix)]
    /// `run` that retries a few times on ETXTBSY (a freshly written script can
    /// be briefly held open by a concurrent fork in another test).
    fn run_script(g: &Git, dir: &Path, cancel: Option<&AtomicBool>) -> Result<Output, GitError> {
        let mut tries = 0;
        loop {
            let res = g.run(dir, &[OsStr::new("status")], None, cancel);
            match &res {
                Err(GitError::Io(e)) if e.raw_os_error() == Some(libc::ETXTBSY) && tries < 5 => {
                    tries += 1;
                    thread::sleep(Duration::from_millis(20));
                }
                _ => return res,
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn cancel_kills_running_command() {
        let dir = TempDir::new().unwrap();
        let g = Git::system().with_program(script(&dir, "slow.sh", "sleep 30"));
        let cancel = Arc::new(AtomicBool::new(false));
        let setter = {
            let cancel = Arc::clone(&cancel);
            thread::spawn(move || {
                thread::sleep(Duration::from_millis(100));
                cancel.store(true, Ordering::Relaxed);
            })
        };
        let started = Instant::now();
        let res = run_script(&g, dir.path(), Some(&cancel));
        setter.join().unwrap();
        assert!(matches!(res, Err(GitError::Cancelled)), "{res:?}");
        assert!(started.elapsed() < Duration::from_secs(2));
    }

    #[cfg(unix)]
    #[test]
    fn cancel_kills_command_that_ignores_term() {
        let dir = TempDir::new().unwrap();
        let g = Git::system().with_program(script(&dir, "stubborn.sh", "trap '' TERM\nsleep 30"));
        let cancel = Arc::new(AtomicBool::new(false));
        let setter = {
            let cancel = Arc::clone(&cancel);
            thread::spawn(move || {
                thread::sleep(Duration::from_millis(100));
                cancel.store(true, Ordering::Relaxed);
            })
        };
        let started = Instant::now();
        let res = run_script(&g, dir.path(), Some(&cancel));
        setter.join().unwrap();
        assert!(matches!(res, Err(GitError::Cancelled)), "{res:?}");
        assert!(started.elapsed() < Duration::from_secs(4));
    }

    #[cfg(unix)]
    #[test]
    fn prompt_failure_becomes_needs_terminal() {
        let dir = TempDir::new().unwrap();
        let body = "echo \"fatal: could not read Username for 'https://x': terminal prompts disabled\" >&2\nexit 128";
        let g = Git::system().with_program(script(&dir, "prompt.sh", body));
        let res = run_script(&g, dir.path(), None);
        assert!(
            matches!(res, Err(GitError::NeedsTerminal { .. })),
            "{res:?}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn cancel_kills_whole_group_even_if_leader_exits_in_grace() {
        let dir = TempDir::new().unwrap();
        let pid_file = dir.path().join("sleeper.pid");
        let body = format!(
            "trap '' TERM\nsleep 30 &\necho $! > '{}'\ntrap 'exit 0' TERM\nwait",
            pid_file.display()
        );
        let g = Git::system().with_program(script(&dir, "leader.sh", &body));
        let cancel = Arc::new(AtomicBool::new(false));
        let setter = {
            let cancel = Arc::clone(&cancel);
            thread::spawn(move || {
                thread::sleep(Duration::from_millis(500));
                cancel.store(true, Ordering::Relaxed);
            })
        };
        let started = Instant::now();
        let res = run_script(&g, dir.path(), Some(&cancel));
        let took = started.elapsed();
        setter.join().unwrap();
        assert!(matches!(res, Err(GitError::Cancelled)), "{res:?}");
        let pid: libc::pid_t = fs::read_to_string(&pid_file)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        let gone = |pid: libc::pid_t| {
            // A dead orphan may remain a zombie until PID 1 reaps it.
            if fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|stat| {
                stat.rsplit_once(") ")
                    .is_some_and(|(_, fields)| fields.starts_with("Z "))
            }) {
                return true;
            }
            // SAFETY: signal 0 only probes for existence.
            let r = unsafe { libc::kill(pid, 0) };
            r == -1 && io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
        };
        let deadline = Instant::now() + Duration::from_secs(3);
        while !gone(pid) && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(20));
        }
        let dead = gone(pid);
        if !dead {
            // SAFETY: do not leave a stray sleeper behind when the test fails.
            unsafe {
                libc::kill(pid, libc::SIGKILL);
            }
        }
        assert!(dead, "sleeper {pid} survived the cancel");
        assert!(took < Duration::from_secs(5), "cancel took {took:?}");
    }

    #[test]
    fn needs_editor_markers() {
        assert!(needs_editor("error: Terminal is dumb, but EDITOR unset"));
        assert!(needs_editor(
            "error: There was a problem with the editor 'vi'."
        ));
        assert!(needs_editor("fatal: unable to start editor 'x'"));
        assert!(!needs_editor("error: failed to push some refs"));
    }

    #[cfg(windows)]
    #[test]
    fn cancel_kills_the_whole_process_tree() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("slow.bat");
        // `ping` is a grandchild that holds the stdout pipe for ~30 s: `run`
        // returns quickly only if it dies with the batch file.
        fs::write(
            &path,
            "@%SystemRoot%\\System32\\ping.exe -n 30 127.0.0.1\r\n",
        )
        .unwrap();
        let g = Git::system().with_program(&path);
        let cancel = AtomicBool::new(true);
        let started = Instant::now();
        let res = g.run(dir.path(), &[OsStr::new("status")], None, Some(&cancel));
        assert!(matches!(res, Err(GitError::Cancelled)), "{res:?}");
        let took = started.elapsed();
        assert!(took < Duration::from_secs(10), "cancel took {took:?}");
    }
}
