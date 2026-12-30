//! PTY session handle: spawns a shell, runs reader/writer threads feeding a `TerminalCore`.

use std::collections::{HashMap, VecDeque};
#[cfg(unix)]
use std::fs::File;
use std::io;
#[cfg(unix)]
use std::io::{Read, Write};
#[cfg(unix)]
use std::os::fd::AsRawFd;
use std::path::PathBuf;
#[cfg(unix)]
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(unix)]
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex, MutexGuard};
#[cfg(unix)]
use std::thread::JoinHandle;
#[cfg(unix)]
use std::time::Duration;
use std::time::Instant;

#[cfg(unix)]
use alacritty_terminal::event::OnResize;
use alacritty_terminal::event::WindowSize;
#[cfg(unix)]
use alacritty_terminal::tty::{self, Pty};
use alacritty_terminal::tty::{Options, Shell};

mod processes;
mod remote_shell;
#[cfg(unix)]
mod shell_integration;
#[cfg(windows)]
mod windows;
pub use remote_shell::ssh_shell_command;

#[cfg(unix)]
use crate::Agent;
use crate::GridSize;
use crate::core::{TermEvent, TerminalCore};
use crate::search::SearchMatch;

const EVENT_QUEUE_CAP: usize = 1024;
const READ_CHUNK: usize = 64 * 1024;

#[derive(Clone, Debug)]
pub struct SpawnOptions {
    pub cwd: Option<PathBuf>,
    /// Program and args. `None` uses `$SHELL` (alacritty's default).
    pub shell: Option<(String, Vec<String>)>,
    pub cols: u16,
    pub rows: u16,
    pub scrollback: usize,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn window_size(size: GridSize) -> WindowSize {
    let size = GridSize::new(size.cols, size.rows, size.cell_width, size.cell_height);
    WindowSize {
        num_lines: size.rows,
        num_cols: size.cols,
        cell_width: size.cell_width,
        cell_height: size.cell_height,
    }
}

/// Loaded after the user's profile. The prompt still sees the previous
/// command's status and PSReadLine still owns input and key bindings.
/// Keep the snippet compatible with Windows PowerShell 5.1 and free of
/// double quotes and backslashes for alacritty's argument escaping.
#[cfg(any(windows, test))]
const POWERSHELL_INTEGRATION_SCRIPT: &str = concat!(
    "Import-Module PSReadLine -ErrorAction SilentlyContinue; ",
    // Interactive `ssh` goes through `mst`, which tells the app about the
    // session so the file explorer can follow it. The token keeps other
    // output from faking that; child processes never see it.
    "if($env:MS_TERMINAL_SSH_TOKEN){ ",
    "$global:__ms_ssh_token=$env:MS_TERMINAL_SSH_TOKEN; ",
    "$global:__ms_mst=$env:MS_TERMINAL_MST; ",
    "Remove-Item Env:MS_TERMINAL_SSH_TOKEN,Env:MS_TERMINAL_MST -ErrorAction SilentlyContinue; ",
    "if(-not (Get-Command ssh -CommandType Function,Alias -ErrorAction SilentlyContinue)){ ",
    "function global:ssh { ",
    "if($MyInvocation.ExpectingInput){ $input | & ssh.exe @args } ",
    "else { & $global:__ms_mst --ssh $global:__ms_ssh_token @args } ",
    "} } }; ",
    "if(Test-Path Function:PSConsoleHostReadLine){ ",
    "$global:__ms_readline=$function:PSConsoleHostReadLine; ",
    "function global:PSConsoleHostReadLine { ",
    "$line=& $global:__ms_readline; ",
    "if($line){ [Console]::Write(([char]27)+']133;C'+([char]7)) }; ",
    "$line ",
    "} ",
    "}; ",
    "$global:__ms_prompt=$function:prompt; ",
    "function global:prompt { ",
    "$p=& $global:__ms_prompt; ",
    "[Console]::Write(([char]27)+']133;D'+([char]7)); ",
    "$l=$executionContext.SessionState.Path.CurrentLocation; ",
    "if($l.Provider.Name -eq 'FileSystem'){ ",
    "[Console]::Write(([char]27)+']7;file://'+$env:COMPUTERNAME+'/'+",
    "[uri]::EscapeDataString($l.ProviderPath).Replace('%5C','/')+([char]7)) ",
    "}; ",
    "$p ",
    "}",
);

/// Windows PowerShell with working-directory and command-output integration.
#[cfg(any(windows, test))]
fn windows_default_shell() -> (String, Vec<String>) {
    (
        "powershell.exe".into(),
        [
            "-NoLogo",
            "-NoExit",
            "-Command",
            POWERSHELL_INTEGRATION_SCRIPT,
        ]
        .map(String::from)
        .into(),
    )
}

/// `PATH` with `dir` in front, or `None` if it cannot be represented.
#[cfg(any(windows, test))]
fn path_with_first(dir: &std::path::Path, existing: Option<&std::ffi::OsStr>) -> Option<String> {
    let rest = existing.map(std::env::split_paths).into_iter().flatten();
    let joined = std::env::join_paths(std::iter::once(dir.to_path_buf()).chain(rest)).ok()?;
    joined.into_string().ok()
}

/// The directory holding `mst.exe` next to this executable, if it is there.
/// Windows packages are not installed on a system path, so shells started
/// here get it in front of their `PATH` and `mst` works without setup.
#[cfg(windows)]
fn windows_mst_dir() -> Option<PathBuf> {
    let dir = std::env::current_exe().ok()?.parent()?.to_path_buf();
    dir.join("mst.exe").is_file().then_some(dir)
}

fn tty_options(opts: &SpawnOptions) -> Options {
    let shell = opts.shell.clone();
    #[cfg(windows)]
    let shell = shell.or_else(|| Some(windows_default_shell()));
    #[allow(unused_mut)]
    let mut env = HashMap::from([
        ("TERM".into(), "xterm-256color".into()),
        ("COLORTERM".into(), "truecolor".into()),
        ("TERM_PROGRAM".into(), "ms-terminal".into()),
    ]);
    #[cfg(windows)]
    if let Some(path) =
        windows_mst_dir().and_then(|dir| path_with_first(&dir, std::env::var_os("PATH").as_deref()))
    {
        env.insert("PATH".into(), path);
    }
    Options {
        shell: shell.map(|(program, args)| Shell::new(program, args)),
        working_directory: opts.cwd.clone(),
        drain_on_exit: false,
        env,
        #[cfg(windows)]
        escape_args: true,
    }
}

pub struct TerminalHandle {
    core: Arc<Mutex<TerminalCore>>,
    #[cfg(windows)]
    session: windows::Session,
    #[cfg(unix)]
    pty: Arc<Mutex<Option<Pty>>>,
    #[cfg(unix)]
    reaped: Arc<AtomicBool>,
    #[cfg(unix)]
    pid: libc::pid_t,
    events: Arc<Mutex<VecDeque<TermEvent>>>,
    #[cfg(unix)]
    tx: Option<Sender<Vec<u8>>>,
    #[cfg(unix)]
    reader: Option<JoinHandle<()>>,
    #[cfg(unix)]
    writer: Option<JoinHandle<()>>,
    #[cfg(unix)]
    waiter: Option<JoinHandle<()>>,
}

impl TerminalHandle {
    #[cfg(unix)]
    pub fn spawn(
        opts: SpawnOptions,
        on_wakeup: impl Fn() + Send + Sync + 'static,
    ) -> io::Result<TerminalHandle> {
        Self::spawn_unix(opts, on_wakeup, false, HashMap::new())
    }

    #[cfg(unix)]
    pub fn spawn_with_env(
        opts: SpawnOptions,
        on_wakeup: impl Fn() + Send + Sync + 'static,
        env: HashMap<String, String>,
    ) -> io::Result<TerminalHandle> {
        Self::spawn_unix(opts, on_wakeup, false, env)
    }

    /// Spawn an explicit SSH client. Its OSC 7 paths belong to the remote session.
    #[cfg(unix)]
    pub fn spawn_ssh(
        opts: SpawnOptions,
        on_wakeup: impl Fn() + Send + Sync + 'static,
    ) -> io::Result<TerminalHandle> {
        Self::spawn_unix(opts, on_wakeup, true, HashMap::new())
    }

    #[cfg(unix)]
    fn spawn_unix(
        opts: SpawnOptions,
        on_wakeup: impl Fn() + Send + Sync + 'static,
        remote: bool,
        env: HashMap<String, String>,
    ) -> io::Result<TerminalHandle> {
        let mut options = tty_options(&opts);
        options.env.extend(env);
        let integration = if remote {
            None
        } else {
            shell_integration::configure(&mut options).unwrap_or_else(|error| {
                eprintln!("ms-terminal: could not enable shell integration ({error})");
                None
            })
        };
        let pty = tty::new(
            &options,
            window_size(GridSize::new(opts.cols, opts.rows, 1, 1)),
            0,
        )?;
        // alacritty sets O_NONBLOCK for its poll loop; our threads use blocking I/O.
        let master_fd = pty.file().as_raw_fd();
        // SAFETY: fd is valid and owned by `pty`, which is alive here.
        unsafe {
            let flags = libc::fcntl(master_fd, libc::F_GETFL);
            if flags < 0 || libc::fcntl(master_fd, libc::F_SETFL, flags & !libc::O_NONBLOCK) < 0 {
                return Err(io::Error::last_os_error());
            }
        }
        let mut read_file = pty.file().try_clone()?;
        let mut write_file = pty.file().try_clone()?;
        let child_pid = pty.child().id() as libc::pid_t;

        let mut core = TerminalCore::new(opts.cols, opts.rows, opts.scrollback);
        if remote {
            core.track_remote_directory(true);
        }
        let core = Arc::new(Mutex::new(core));
        let pty = Arc::new(Mutex::new(Some(pty)));
        let reaped = Arc::new(AtomicBool::new(false));
        let events: Arc<Mutex<VecDeque<TermEvent>>> = Arc::default();
        let (tx, rx) = mpsc::channel::<Vec<u8>>();
        let on_wakeup = Arc::new(on_wakeup);

        let writer = std::thread::Builder::new()
            .name("pty-writer".into())
            .spawn(move || {
                while let Ok(bytes) = rx.recv() {
                    if write_all_retry(&mut write_file, &bytes).is_err() {
                        break;
                    }
                }
            })?;

        let reader = {
            let core = core.clone();
            let events = events.clone();
            let tx = tx.clone();
            let on_wakeup = on_wakeup.clone();
            std::thread::Builder::new()
                .name("pty-reader".into())
                .spawn(move || {
                    let mut buf = vec![0u8; READ_CHUNK];
                    loop {
                        match read_file.read(&mut buf) {
                            Ok(0) => break,
                            Ok(n) => {
                                let evs = {
                                    let mut c = lock(&core);
                                    c.feed(&buf[..n]);
                                    c.take_events()
                                };
                                for ev in evs {
                                    match ev {
                                        TermEvent::PtyWrite(s) => {
                                            let _ = tx.send(s.into_bytes());
                                        }
                                        TermEvent::Wakeup => {}
                                        other => push_event(&events, other),
                                    }
                                }
                                on_wakeup();
                            }
                            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                            Err(_) => break, // EIO once the child side is gone
                        }
                    }
                })?
        };

        // The only place the child is reaped; it also owns ChildExit delivery.
        let waiter = {
            let events = events.clone();
            let pty = pty.clone();
            let reaped = reaped.clone();
            let on_wakeup = on_wakeup.clone();
            std::thread::Builder::new()
                .name("pty-waiter".into())
                .spawn(move || {
                    let _integration = integration;
                    let code = observe_exit_code(child_pid);
                    {
                        let mut pty = lock(&pty);
                        // Alacritty signals and reaps on drop. waitid leaves the PID
                        // reserved until that drop completes under the signal lock.
                        drop(pty.take());
                        reaped.store(true, Ordering::Release);
                    }
                    push_event(&events, TermEvent::ChildExit(code));
                    on_wakeup();
                })?
        };

        Ok(TerminalHandle {
            core,
            pty,
            reaped,
            pid: child_pid,
            events,
            tx: Some(tx),
            reader: Some(reader),
            writer: Some(writer),
            waiter: Some(waiter),
        })
    }

    #[cfg(unix)]
    pub fn write(&self, bytes: Vec<u8>) {
        if let Some(tx) = &self.tx {
            let _ = tx.send(bytes);
        }
    }

    /// Current working directory of the local shell when the OS reports it.
    #[cfg(unix)]
    pub fn shell_cwd(&self) -> Option<PathBuf> {
        if self.reaped.load(Ordering::Acquire) {
            return None;
        }
        let path = process_cwd(self.pid)?;
        (!self.reaped.load(Ordering::Acquire)).then_some(path)
    }

    /// The AI agent running in the terminal's foreground. Asks the OS, so
    /// keep it off the UI thread.
    #[cfg(unix)]
    pub fn foreground_agent(&self) -> Option<Agent> {
        if self.reaped.load(Ordering::Acquire) {
            return None;
        }
        // The lock is released before the processes are inspected.
        let group = lock(&self.pty)
            .as_ref()
            // SAFETY: the descriptor is open while `pty` is.
            .map(|pty| unsafe { libc::tcgetpgrp(pty.file().as_raw_fd()) })?;
        if group <= 0 {
            return None;
        }
        let agent = processes::foreground_agent(group, self.pid)?;
        (!self.reaped.load(Ordering::Acquire)).then_some(agent)
    }

    #[cfg(unix)]
    pub fn resize(&self, size: GridSize) {
        let size = GridSize::new(size.cols, size.rows, size.cell_width, size.cell_height);
        lock(&self.core).resize(size.cols, size.rows);
        if let Some(pty) = lock(&self.pty).as_mut() {
            pty.on_resize(window_size(size));
        }
    }

    /// Flush buffered synchronized output if its deadline has passed.
    /// Returns true if it flushed.
    ///
    /// Does not invoke the wakeup callback: the caller must repaint when this
    /// returns true.
    pub fn flush_sync_if_due(&self, now: Instant) -> bool {
        let evs = {
            let mut c = lock(&self.core);
            match c.sync_deadline() {
                Some(d) if d <= now => {}
                _ => return false,
            }
            c.flush_sync();
            c.take_events()
        };
        for ev in evs {
            match ev {
                TermEvent::PtyWrite(s) => self.write(s.into_bytes()),
                TermEvent::Wakeup => {}
                other => push_event(&self.events, other),
            }
        }
        true
    }

    /// Run `f` with exclusive access to the core.
    ///
    /// Calling `with_core`, `resize` or `write` on the same handle inside `f`
    /// deadlocks: the core mutex is a non-reentrant `std::sync::Mutex`.
    pub fn with_core<R>(&self, f: impl FnOnce(&mut TerminalCore) -> R) -> R {
        f(&mut lock(&self.core))
    }

    /// Scrollback search; see `TerminalCore::search`. Holds the core lock for
    /// one bounded scan of the grid (about 20 ms worst case at 10k lines).
    pub fn search(&self, query: &str, regex: bool, forward: bool) -> Option<SearchMatch> {
        lock(&self.core).search(query, regex, forward)
    }

    pub fn clear_search(&self) {
        lock(&self.core).clear_search();
    }

    pub fn poll_events(&self) -> Vec<TermEvent> {
        lock(&self.events).drain(..).collect()
    }
}

#[cfg(target_os = "linux")]
fn process_cwd(pid: libc::pid_t) -> Option<PathBuf> {
    std::fs::read_link(format!("/proc/{pid}/cwd")).ok()
}

#[cfg(target_os = "macos")]
fn process_cwd(pid: libc::pid_t) -> Option<PathBuf> {
    use std::ffi::CStr;
    use std::os::unix::ffi::OsStrExt as _;
    use std::path::Path;

    let mut info = std::mem::MaybeUninit::<libc::proc_vnodepathinfo>::zeroed();
    let size = std::mem::size_of::<libc::proc_vnodepathinfo>() as libc::c_int;
    // SAFETY: the buffer has the correct size and alignment for this libproc flavor.
    let received = unsafe {
        libc::proc_pidinfo(
            pid,
            libc::PROC_PIDVNODEPATHINFO,
            0,
            info.as_mut_ptr().cast(),
            size,
        )
    };
    if received != size {
        return None;
    }
    // SAFETY: libproc supplied a full proc_vnodepathinfo.
    let info = unsafe { info.assume_init() };
    let chars = info.pvi_cdir.vip_path.as_flattened();
    // SAFETY: c_char and u8 occupy one byte and the slice is valid for chars.len().
    let bytes = unsafe { std::slice::from_raw_parts(chars.as_ptr().cast(), chars.len()) };
    let path = std::ffi::OsStr::from_bytes(CStr::from_bytes_until_nul(bytes).ok()?.to_bytes());
    Path::new(path).is_absolute().then(|| PathBuf::from(path))
}

#[cfg(unix)]
impl Drop for TerminalHandle {
    /// Returns immediately: the shutdown (SIGHUP, up to 500 ms grace, SIGKILL,
    /// join) runs on a detached "pty-reaper" thread, so closing a tab never
    /// blocks the UI even if the shell ignores SIGHUP.
    ///
    /// The reaper is not joined. If the process exits while reapers are still
    /// running they are abandoned; that is fine because closing the PTY master
    /// (dropped with the handle's `Pty`) already sends SIGHUP to the child's
    /// session, and the OS reaps whatever is left once we are gone.
    fn drop(&mut self) {
        // Closing the channel ends the writer thread.
        self.tx.take();
        let waiter = self.waiter.take();
        let reader = self.reader.take();
        let writer = self.writer.take();
        let pty = self.pty.clone();
        let pid = self.pid;
        let spawned = std::thread::Builder::new()
            .name("pty-reaper".into())
            .spawn(move || reap(pid, &pty, waiter, reader, writer));
        if spawned.is_err() {
            signal_child(&self.pty, self.pid, libc::SIGKILL);
        }
    }
}

#[cfg(unix)]
fn signal_child(pty: &Mutex<Option<Pty>>, pid: libc::pid_t, signal: libc::c_int) {
    let child = lock(pty);
    if child.is_some() {
        // SAFETY: the waiter holds the same lock while releasing and reaping the PTY.
        unsafe { libc::kill(pid, signal) };
    }
}

/// SIGHUP, then SIGKILL after 500 ms, then join the helper threads.
#[cfg(unix)]
fn reap(
    pid: libc::pid_t,
    pty: &Mutex<Option<Pty>>,
    waiter: Option<JoinHandle<()>>,
    reader: Option<JoinHandle<()>>,
    writer: Option<JoinHandle<()>>,
) {
    if let Some(waiter) = waiter {
        signal_child(pty, pid, libc::SIGHUP);
        if !wait_finished(&waiter, Duration::from_millis(500)) {
            signal_child(pty, pid, libc::SIGKILL);
        }
        let _ = waiter.join();
    }
    if let Some(reader) = reader {
        // A background process may still hold the slave open; don't block on it.
        if wait_finished(&reader, Duration::from_millis(500)) {
            let _ = reader.join();
        }
    }
    if let Some(writer) = writer {
        // The reader holds a sender clone, so a detached reader keeps the writer alive too.
        if wait_finished(&writer, Duration::from_millis(500)) {
            let _ = writer.join();
        }
    }
}

#[cfg(unix)]
fn wait_finished(h: &JoinHandle<()>, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    while !h.is_finished() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    h.is_finished()
}

fn push_event(q: &Mutex<VecDeque<TermEvent>>, ev: TermEvent) {
    let mut q = lock(q);
    if q.len() >= EVENT_QUEUE_CAP {
        q.pop_front();
    }
    q.push_back(ev);
}

#[cfg(unix)]
fn write_all_retry(f: &mut File, mut bytes: &[u8]) -> io::Result<()> {
    while !bytes.is_empty() {
        match f.write(bytes) {
            Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
            Ok(n) => bytes = &bytes[n..],
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

/// Observe exit without releasing the PID. Pty::drop owns the actual reap.
#[cfg(unix)]
fn observe_exit_code(pid: libc::pid_t) -> Option<i32> {
    loop {
        let mut status = std::mem::MaybeUninit::<libc::siginfo_t>::zeroed();
        // SAFETY: waitid initializes the writable status for this child.
        let result = unsafe {
            libc::waitid(
                libc::P_PID,
                pid as _,
                status.as_mut_ptr(),
                libc::WEXITED | libc::WNOWAIT,
            )
        };
        if result == 0 {
            // SAFETY: waitid succeeded, and si_status is valid for CLD_EXITED.
            let status = unsafe { status.assume_init() };
            return (status.si_code == libc::CLD_EXITED).then(|| unsafe { status.si_status() });
        }
        if io::Error::last_os_error().kind() != io::ErrorKind::Interrupted {
            return None;
        }
    }
}

#[cfg(test)]
mod path_tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn the_directory_goes_first_and_the_rest_is_kept() {
        let existing = std::env::join_paths([Path::new("/a"), Path::new("/b")]).unwrap();
        let joined = path_with_first(Path::new("/app"), Some(&existing)).unwrap();
        let parts: Vec<_> = std::env::split_paths(&joined).collect();
        assert_eq!(parts, [Path::new("/app"), Path::new("/a"), Path::new("/b")]);
    }

    #[test]
    fn an_unset_path_holds_only_the_directory() {
        let joined = path_with_first(Path::new("/app"), None).unwrap();
        assert_eq!(joined, "/app");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_default_shell_is_powershell_with_integration() {
        let (program, args) = windows_default_shell();
        assert_eq!(program, "powershell.exe");
        assert_eq!(&args[..3], ["-NoLogo", "-NoExit", "-Command"]);
        assert_eq!(args.len(), 4);
        assert_eq!(args[3], POWERSHELL_INTEGRATION_SCRIPT);
    }

    #[test]
    fn powershell_script_survives_arg_escaping_and_is_5_1_safe() {
        // No double quotes or backslashes: alacritty's escape_args only wraps
        // the argument in quotes (it contains spaces) and adds nothing inside.
        assert!(!POWERSHELL_INTEGRATION_SCRIPT.contains(['"', '\\', '`']));
        assert!(POWERSHELL_INTEGRATION_SCRIPT.contains("[char]27"));
        assert!(POWERSHELL_INTEGRATION_SCRIPT.contains("[char]7"));
        assert!(POWERSHELL_INTEGRATION_SCRIPT.contains("'FileSystem'"));
    }
}
