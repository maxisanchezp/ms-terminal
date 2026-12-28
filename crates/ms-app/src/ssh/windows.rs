//! Windows OpenSSH cannot share a connection, so the Explorer keeps one of its
//! own: the same server and options as the terminal, used only for SFTP.

use std::ffi::OsString;
use std::io;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use smol::Timer;
use smol::channel::Sender;
use smol::io::AsyncReadExt as _;
use smol::process::windows::CommandExt as _;
use smol::process::{Child, ChildStderr, Command};

use super::{ListError, Prompt, RemotePath, sftp, validate_destination};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
/// Given before the user's options, where the first value wins: this
/// connection only transfers file names.
const FILES_ONLY: [&str; 6] = [
    "-oRemoteCommand=none",
    "-oRequestTTY=no",
    "-oPermitLocalCommand=no",
    "-oClearAllForwardings=yes",
    "-oForwardAgent=no",
    "-oForwardX11=no",
];

pub(crate) struct SshConnection {
    destination: String,
    program: PathBuf,
    /// The options of the terminal's command line that reach the same server.
    options: Vec<String>,
    /// Where relative paths in those options start.
    directory: Option<PathBuf>,
    channel: smol::lock::Mutex<Option<Channel>>,
}

struct Channel {
    sftp: sftp::Session,
    /// Ends the connection when the channel is dropped.
    _ssh: Child,
}

impl Channel {
    async fn list(&mut self, directory: Option<&RemotePath>) -> io::Result<sftp::Listing> {
        within(Duration::from_secs(15), self.sftp.list(directory)).await
    }
}

impl SshConnection {
    /// For "Connect via SSH", which only takes a destination.
    pub(crate) fn new(destination: &str) -> io::Result<Self> {
        let destination = destination.trim();
        validate_destination(destination).map_err(invalid_input)?;
        Self::with(destination.to_owned(), Vec::new(), None)
    }

    /// For an `ssh` command typed in a local shell, run in `directory`.
    pub(crate) fn from_command(args: &[String], directory: Option<PathBuf>) -> io::Result<Self> {
        let words: Vec<OsString> = args.iter().map(OsString::from).collect();
        let destination = ms_term_core::ssh_interactive_destination(&words)
            .ok_or_else(|| invalid_input("Not an interactive SSH login"))?;
        Self::with(
            destination.to_owned(),
            ms_term_core::ssh_connection_options(args),
            directory,
        )
    }

    fn with(
        destination: String,
        options: Vec<String>,
        directory: Option<PathBuf>,
    ) -> io::Result<Self> {
        let program = which::which("ssh")
            .map_err(|_| io::Error::new(io::ErrorKind::NotFound, "OpenSSH client not found"))?;
        Ok(Self {
            destination,
            program,
            options,
            directory,
            channel: smol::lock::Mutex::new(None),
        })
    }

    pub(crate) fn destination(&self) -> &str {
        &self.destination
    }

    /// The command of a terminal tab connected to the destination.
    pub(crate) fn shell(&self) -> (String, Vec<String>) {
        let program = self.program.to_string_lossy();
        // The PTY library quotes the arguments but not the program.
        let program = if program.contains(' ') {
            format!("\"{program}\"")
        } else {
            program.into_owned()
        };
        let mut args: Vec<String> = [
            // OpenSSH before 8.7 does not know SessionType.
            "-o",
            "IgnoreUnknown=SessionType",
            "-o",
            "RemoteCommand=none",
            "-o",
            "SessionType=default",
            "-o",
            "PermitLocalCommand=no",
            "-tt",
            "--",
            &self.destination,
        ]
        .into_iter()
        .map(str::to_owned)
        .collect();
        args.push(ms_term_core::ssh_shell_command());
        (program, args)
    }

    /// List `directory`, or the home directory. Without `prompts` a server that
    /// wants a password fails with [`ListError::SignIn`].
    pub(super) async fn list(
        self: Arc<Self>,
        directory: Option<RemotePath>,
        prompts: Option<Sender<Prompt>>,
    ) -> Result<sftp::Listing, ListError> {
        let (done, listing) = smol::channel::bounded(1);
        // Run apart from the caller: dropping a request half way would leave
        // the channel unusable and lose a signed-in connection.
        smol::spawn(async move {
            let listing = self.list_on_channel(directory.as_ref(), prompts).await;
            let _ = done.send(listing).await;
        })
        .detach();
        listing
            .recv()
            .await
            .unwrap_or_else(|_| Err(ListError::Failed("The request was interrupted".into())))
    }

    async fn list_on_channel(
        &self,
        directory: Option<&RemotePath>,
        prompts: Option<Sender<Prompt>>,
    ) -> Result<sftp::Listing, ListError> {
        let mut slot = self.channel.lock().await;
        if let Some(mut channel) = slot.take() {
            match channel.list(directory).await {
                Ok(listing) => {
                    *slot = Some(channel);
                    return Ok(listing);
                }
                // The server answered: the connection is fine.
                Err(error) if is_answer(&error) => {
                    *slot = Some(channel);
                    return Err(ListError::Failed(error.to_string()));
                }
                // It died while idle: open a fresh one below.
                Err(_) => {}
            }
        }
        let mut channel = self.connect(prompts.as_ref()).await?;
        let listing = channel.list(directory).await;
        if listing.as_ref().err().is_none_or(is_answer) {
            *slot = Some(channel);
        }
        listing.map_err(|error| ListError::Failed(error.to_string()))
    }

    async fn connect(&self, prompts: Option<&Sender<Prompt>>) -> Result<Channel, ListError> {
        let failed = |error: io::Error| ListError::Failed(error.to_string());
        let asker = prompts
            .map(|prompts| Asker::start(prompts.clone()))
            .transpose()
            .map_err(failed)?;
        let mut command = Command::new(&self.program);
        command.args(FILES_ONLY).arg("-oConnectTimeout=20");
        match &asker {
            Some(asker) => {
                command
                    .env("SSH_ASKPASS", askpass_helper().map_err(failed)?)
                    .env("SSH_ASKPASS_REQUIRE", "force")
                    .env("MS_TERMINAL_ASKPASS", &asker.pipe);
            }
            None => {
                command.arg("-oBatchMode=yes");
            }
        }
        command
            .args(&self.options)
            .args(["-T", "-s", "--", &self.destination, "sftp"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        command.creation_flags(CREATE_NO_WINDOW);
        if let Some(directory) = self.directory.as_ref().filter(|path| path.is_dir()) {
            command.current_dir(directory);
        }
        let mut child = command.spawn().map_err(failed)?;
        let said = drain(child.stderr.take().expect("piped SSH stderr"));
        // A person answering questions needs longer than a silent login.
        let limit = Duration::from_secs(if asker.is_some() { 600 } else { 40 });
        let opened = within(
            limit,
            sftp::Session::open(
                child.stdin.take().expect("piped SSH stdin"),
                child.stdout.take().expect("piped SSH stdout"),
            ),
        )
        .await;
        match opened {
            Ok(sftp) => Ok(Channel { sftp, _ssh: child }),
            Err(error) => {
                // Let the last message arrive.
                Timer::after(Duration::from_millis(200)).await;
                let said = said.lock().unwrap_or_else(PoisonError::into_inner);
                let reason = String::from_utf8_lossy(&said)
                    .lines()
                    .map(str::trim)
                    .rfind(|line| !line.is_empty())
                    .map(str::to_owned);
                Err(ListError::SignIn(
                    reason.unwrap_or_else(|| error.to_string()),
                ))
            }
        }
    }
}

/// Errors the SFTP server itself reports.
fn is_answer(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::PermissionDenied | io::ErrorKind::Other
    )
}

async fn within<T>(limit: Duration, work: impl Future<Output = io::Result<T>>) -> io::Result<T> {
    smol::future::or(work, async {
        Timer::after(limit).await;
        Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "The SSH server did not answer in time",
        ))
    })
    .await
}

fn invalid_input(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

/// Keep reading what `ssh` says so it never blocks, and remember the end.
fn drain(mut stderr: ChildStderr) -> Arc<Mutex<Vec<u8>>> {
    let said = Arc::new(Mutex::new(Vec::new()));
    let kept = said.clone();
    smol::spawn(async move {
        let mut buffer = [0; 512];
        while let Ok(count @ 1..) = stderr.read(&mut buffer).await {
            let mut kept = kept.lock().unwrap_or_else(PoisonError::into_inner);
            kept.extend_from_slice(&buffer[..count]);
            let excess = kept.len().saturating_sub(2048);
            kept.drain(..excess);
        }
    })
    .detach();
    said
}

fn askpass_helper() -> io::Result<PathBuf> {
    let helper = std::env::current_exe()?.with_file_name("mst.exe");
    if !helper.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "mst.exe is missing next to MS Terminal",
        ));
    }
    Ok(helper)
}

/// Passes the questions of one login to the app.
struct Asker {
    pipe: String,
    stop: Arc<AtomicBool>,
}

impl Asker {
    fn start(prompts: Sender<Prompt>) -> io::Result<Self> {
        let mut server = crate::cli::PromptServer::new()?;
        let pipe = server.name().to_owned();
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        std::thread::Builder::new()
            .name("ssh-askpass".into())
            .spawn(move || {
                let mut dismissed = false;
                while !stopped.load(Ordering::Relaxed) {
                    let Ok(next) = server.next(Duration::from_millis(200)) else {
                        break;
                    };
                    let Some((text, reply)) = next else {
                        continue;
                    };
                    // Once dismissed, do not ask again for the same login.
                    let answer = (!dismissed).then(|| ask_user(&prompts, text)).flatten();
                    dismissed |= answer.is_none();
                    reply.answer(answer.as_deref());
                }
            })?;
        Ok(Self { pipe, stop })
    }
}

impl Drop for Asker {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

fn ask_user(prompts: &Sender<Prompt>, text: String) -> Option<String> {
    let (reply, answer) = smol::channel::bounded(1);
    prompts.send_blocking(Prompt { text, reply }).ok()?;
    answer.recv_blocking().ok().flatten()
}

/// Against a real server. `MS_TERMINAL_SSH_TEST` names an `ssh` configuration
/// with a host `msopen`, whose key needs nothing, and a host `mslocked`, whose
/// key has the passphrase in `MS_TERMINAL_SSH_TEST_PASSPHRASE`. `mst.exe` has
/// to be next to the test program.
#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;

    fn connection(host: &str) -> Arc<SshConnection> {
        let config = std::env::var("MS_TERMINAL_SSH_TEST").expect("MS_TERMINAL_SSH_TEST");
        let args = ["-F".to_owned(), config, host.to_owned()];
        Arc::new(SshConnection::from_command(&args, None).unwrap())
    }

    fn list(
        connection: &Arc<SshConnection>,
        directory: Option<&str>,
        prompts: Option<Sender<Prompt>>,
    ) -> Result<sftp::Listing, ListError> {
        let directory = directory.map(|path| RemotePath::new(path.into()).unwrap());
        smol::block_on(connection.clone().list(directory, prompts))
    }

    /// Answer every question with `answer` and count them.
    fn answer(answer: Option<String>) -> (Sender<Prompt>, std::thread::JoinHandle<Vec<String>>) {
        let (questions, asked) = smol::channel::unbounded::<Prompt>();
        let answering = std::thread::spawn(move || {
            let mut seen = Vec::new();
            while let Ok(prompt) = asked.recv_blocking() {
                seen.push(prompt.text);
                let _ = prompt.reply.send_blocking(answer.clone());
            }
            seen
        });
        (questions, answering)
    }

    #[test]
    #[ignore = "needs an SSH server"]
    fn lists_directories_over_one_connection() {
        let connection = connection("msopen");
        let Ok(home) = list(&connection, None, None) else {
            panic!("could not list the home directory");
        };
        assert!(home.directory.as_bytes().starts_with(b"/"));
        let started = std::time::Instant::now();
        let Ok(root) = list(&connection, Some("/"), None) else {
            panic!("could not list /");
        };
        assert!(root.entries.iter().any(|e| e.name == b"tmp" && e.directory));
        assert!(started.elapsed() < Duration::from_secs(1), "reconnected");
        let missing = list(&connection, Some("/no/such/folder"), None);
        assert!(matches!(missing, Err(ListError::Failed(_))));
        assert!(list(&connection, Some("/tmp"), None).is_ok());
    }

    #[test]
    #[ignore = "needs an SSH server"]
    fn asks_for_a_passphrase_only_when_allowed_to() {
        let passphrase = std::env::var("MS_TERMINAL_SSH_TEST_PASSPHRASE").unwrap();
        let locked = connection("mslocked");
        let Err(ListError::SignIn(reason)) = list(&locked, None, None) else {
            panic!("expected a sign-in request");
        };
        println!("silent attempt: {reason}");

        let (questions, answering) = answer(Some(passphrase));
        assert!(list(&locked, None, Some(questions)).is_ok());
        let seen = answering.join().unwrap();
        assert_eq!(seen.len(), 1, "{seen:?}");
        println!("asked: {seen:?}");
        // Signed in: later requests need no prompts.
        assert!(list(&locked, Some("/tmp"), None).is_ok());

        let (questions, answering) = answer(None);
        let dismissed = list(&connection("mslocked"), None, Some(questions));
        assert!(matches!(dismissed, Err(ListError::SignIn(_))));
        assert_eq!(answering.join().unwrap().len(), 1);
    }
}
