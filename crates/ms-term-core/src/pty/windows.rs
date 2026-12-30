use std::io::{Cursor, ErrorKind, Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};

use alacritty_terminal::event::OnResize;
use alacritty_terminal::tty::{self, ChildEvent, EventedPty, EventedReadWrite};
use polling::{Event, Events, PollMode, Poller};

use super::*;
use crate::Agent;

enum Command {
    Write(Vec<u8>),
    Resize(GridSize),
}

pub(super) struct Session {
    tx: Option<Sender<Command>>,
    poller: Arc<Poller>,
    shell_pid: Option<u32>,
    /// Set once the shell is gone and its pid may be reused.
    exited: Arc<AtomicBool>,
}

impl Session {
    fn send(&self, command: Command) {
        if let Some(tx) = &self.tx {
            let _ = tx.send(command);
            let _ = self.poller.notify();
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.tx.take();
        let _ = self.poller.notify();
    }
}

impl TerminalHandle {
    pub fn spawn(
        opts: SpawnOptions,
        on_wakeup: impl Fn() + Send + Sync + 'static,
    ) -> io::Result<Self> {
        Self::spawn_windows(opts, on_wakeup, false)
    }

    /// Spawn an explicit SSH client. Its OSC 7 paths belong to the remote session.
    pub fn spawn_ssh(
        opts: SpawnOptions,
        on_wakeup: impl Fn() + Send + Sync + 'static,
    ) -> io::Result<Self> {
        Self::spawn_windows(opts, on_wakeup, true)
    }

    fn spawn_windows(
        opts: SpawnOptions,
        on_wakeup: impl Fn() + Send + Sync + 'static,
        remote: bool,
    ) -> io::Result<Self> {
        let mut options = tty_options(&opts);
        let mut core = TerminalCore::new(opts.cols, opts.rows, opts.scrollback);
        if remote {
            core.track_remote_directory(true);
        } else if opts.shell.is_none()
            && let Some(mst) = windows_mst_dir()
                .and_then(|dir| dir.join("mst.exe").into_os_string().into_string().ok())
        {
            let token = session_token();
            options.env.insert("MS_TERMINAL_MST".into(), mst);
            options
                .env
                .insert("MS_TERMINAL_SSH_TOKEN".into(), token.clone());
            core.set_ssh_token(token);
        }
        let mut pty = tty::new(
            &options,
            window_size(GridSize::new(opts.cols, opts.rows, 1, 1)),
            0,
        )?;
        let shell_pid = pty.child_watcher().pid().map(|pid| pid.get());
        let exited = Arc::new(AtomicBool::new(false));
        let shell_exited = exited.clone();
        let poller = Arc::new(Poller::new()?);
        // SAFETY: the worker owns this PTY and its poller until deregistration.
        unsafe { pty.register(&poller, Event::readable(0), PollMode::Level)? };
        let (tx, rx) = mpsc::channel();
        let core = Arc::new(Mutex::new(core));
        let events: Arc<Mutex<VecDeque<TermEvent>>> = Arc::default();
        let mut worker = Worker {
            pty,
            poller: poller.clone(),
            core: core.clone(),
            events: events.clone(),
            writes: VecDeque::new(),
        };
        std::thread::Builder::new()
            .name("conpty".into())
            .spawn(move || {
                let exit = worker.run(rx, &on_wakeup).ok().flatten();
                let _ = worker.pty.deregister(&worker.poller);
                shell_exited.store(true, Ordering::Release);
                push_event(&worker.events, TermEvent::ChildExit(exit));
                on_wakeup();
            })?;
        Ok(Self {
            core,
            events,
            session: Session {
                tx: Some(tx),
                poller,
                shell_pid,
                exited,
            },
        })
    }

    pub fn write(&self, bytes: Vec<u8>) {
        if !bytes.is_empty() {
            self.session.send(Command::Write(bytes));
        }
    }

    /// Windows shells can report their directory through OSC 7.
    pub fn shell_cwd(&self) -> Option<PathBuf> {
        None
    }

    /// The AI agent running under the shell. Asks the OS, so keep it off the
    /// UI thread.
    pub fn foreground_agent(&self) -> Option<Agent> {
        if self.session.exited.load(Ordering::Acquire) {
            return None;
        }
        processes::descendant_agent(self.session.shell_pid?)
    }

    pub fn resize(&self, size: GridSize) {
        let size = GridSize::new(size.cols, size.rows, size.cell_width, size.cell_height);
        lock(&self.core).resize(size.cols, size.rows);
        self.session.send(Command::Resize(size));
    }
}

/// Unguessable by the output of a program, which is all it has to be.
fn session_token() -> String {
    use std::hash::BuildHasher as _;
    let part = || std::collections::hash_map::RandomState::new().hash_one(std::process::id());
    format!("{:016x}{:016x}", part(), part())
}

struct Worker {
    pty: tty::Pty,
    poller: Arc<Poller>,
    core: Arc<Mutex<TerminalCore>>,
    events: Arc<Mutex<VecDeque<TermEvent>>>,
    writes: VecDeque<Cursor<Vec<u8>>>,
}

impl Worker {
    fn run(&mut self, rx: Receiver<Command>, wake: &impl Fn()) -> io::Result<Option<i32>> {
        let mut events = Events::new();
        let mut writable = false;
        loop {
            events.clear();
            match self.poller.wait(&mut events, None) {
                Ok(_) => {}
                Err(error) if error.kind() == ErrorKind::Interrupted => continue,
                Err(error) => return Err(error),
            }
            loop {
                match rx.try_recv() {
                    Err(mpsc::TryRecvError::Disconnected) => return Ok(None),
                    Err(mpsc::TryRecvError::Empty) => break,
                    Ok(Command::Resize(size)) => self.pty.on_resize(window_size(size)),
                    Ok(Command::Write(bytes)) => self.writes.push_back(Cursor::new(bytes)),
                }
            }
            for event in events.iter() {
                match event.key {
                    tty::PTY_CHILD_EVENT_TOKEN => {
                        if let Some(ChildEvent::Exited(status)) = self.pty.next_child_event() {
                            let _ = self.read_output(wake);
                            return Ok(status.and_then(|status| status.code()));
                        }
                    }
                    tty::PTY_READ_WRITE_TOKEN if !event.is_interrupt() => {
                        if event.readable {
                            self.read_output(wake)?;
                        }
                        if event.writable {
                            self.write_input()?;
                        }
                    }
                    _ => {}
                }
            }
            let needs_write = !self.writes.is_empty();
            if needs_write != writable {
                self.pty.reregister(
                    &self.poller,
                    Event::new(0, true, needs_write),
                    PollMode::Level,
                )?;
                writable = needs_write;
            }
        }
    }

    /// Reads until the pipe is empty. alacritty's Windows reader signals new
    /// output only after a read has found none (`Ok(0)`), so stopping earlier
    /// would leave later output unread until the shell exits.
    fn read_output(&mut self, wake: &impl Fn()) -> io::Result<()> {
        let mut buffer = [0; READ_CHUNK];
        let mut fed = false;
        loop {
            let count = match self.pty.reader().read(&mut buffer) {
                Ok(0) => break,
                Ok(count) => count,
                Err(error) if error.kind() == ErrorKind::Interrupted => continue,
                Err(error) if error.kind() == ErrorKind::WouldBlock => break,
                Err(error) => return Err(error),
            };
            let events = {
                let mut core = lock(&self.core);
                core.feed(&buffer[..count]);
                core.take_events()
            };
            for event in events {
                match event {
                    TermEvent::PtyWrite(reply) => {
                        self.writes.push_back(Cursor::new(reply.into_bytes()))
                    }
                    TermEvent::Wakeup => {}
                    other => push_event(&self.events, other),
                }
            }
            fed = true;
        }
        if fed {
            wake();
        }
        Ok(())
    }

    fn write_input(&mut self) -> io::Result<()> {
        while let Some(current) = self.writes.front_mut() {
            let next = current.position() as usize;
            let data = &current.get_ref()[next..];
            if data.is_empty() {
                self.writes.pop_front();
                continue;
            }
            match self.pty.writer().write(data) {
                Ok(0) => break,
                Ok(count) => current.set_position((next + count) as u64),
                Err(error) if error.kind() == ErrorKind::WouldBlock => break,
                Err(error) if error.kind() == ErrorKind::Interrupted => continue,
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }
}
