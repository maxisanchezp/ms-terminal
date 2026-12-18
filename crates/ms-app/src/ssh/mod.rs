mod direct;
mod explorer;
mod sftp;

pub(crate) use direct::{Bridge, run_shim};
pub(crate) use explorer::RemoteExplorer;

use std::io;
use std::os::unix::fs::FileTypeExt as _;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use smol::Timer;
use smol::process::Command;

pub(crate) struct SshConnection {
    destination: String,
    program: String,
    socket_dir: tempfile::TempDir,
}

impl SshConnection {
    pub(crate) fn new(destination: &str) -> io::Result<Self> {
        let destination = destination.trim();
        validate_destination(destination)
            .map_err(|message| io::Error::new(io::ErrorKind::InvalidInput, message))?;
        Self::with_destination(destination.to_owned())
    }

    fn with_destination(destination: String) -> io::Result<Self> {
        let program = ssh_program()
            .and_then(|path| path.into_os_string().into_string().ok())
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "OpenSSH client not found"))?;
        // OpenSSH appends its own suffix while creating the Unix socket.
        let socket_dir = tempfile::Builder::new()
            .prefix("mst-ssh-")
            .tempdir_in("/tmp")?;
        Ok(Self {
            destination,
            program,
            socket_dir,
        })
    }

    pub(super) fn destination(&self) -> &str {
        &self.destination
    }

    fn socket(&self) -> PathBuf {
        self.socket_dir.path().join("control")
    }

    pub(crate) fn shell(&self) -> (String, Vec<String>) {
        let socket = self.socket();
        let mut args = master_args(&socket);
        args.extend(
            [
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
            .map(str::to_owned),
        );
        args.push(ms_term_core::ssh_shell_command());
        (self.program.clone(), args)
    }

    async fn list(&self, directory: Option<&Path>) -> io::Result<sftp::Listing> {
        let socket = self.socket();
        let started = Instant::now();
        while !socket
            .symlink_metadata()
            .is_ok_and(|m| m.file_type().is_socket())
        {
            if started.elapsed() >= Duration::from_secs(60) {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "SSH connection is unavailable",
                ));
            }
            Timer::after(Duration::from_millis(200)).await;
        }
        smol::future::race(self.list_over_socket(&socket, directory), async {
            Timer::after(Duration::from_secs(15)).await;
            Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "SFTP directory request timed out",
            ))
        })
        .await
    }

    async fn list_over_socket(
        &self,
        socket: &Path,
        directory: Option<&Path>,
    ) -> io::Result<sftp::Listing> {
        // Disable direct connection fallback. Only the already authenticated master
        // connection may open the SFTP channel.
        let mut child = Command::new(&self.program)
            .args(["-F", "/dev/null", "-S"])
            .arg(socket)
            .args([
                "-o",
                "ProxyCommand=false",
                "-o",
                "BatchMode=yes",
                "-T",
                "-s",
                "--",
                "localhost",
                "sftp",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()?;
        sftp::list(
            child.stdin.take().expect("piped SSH stdin"),
            child.stdout.take().expect("piped SSH stdout"),
            directory.unwrap_or_else(|| Path::new(".")),
        )
        .await
        .map_err(|error| {
            if error.kind() == io::ErrorKind::UnexpectedEof {
                io::Error::other("Could not open SFTP on this SSH connection")
            } else {
                error
            }
        })
    }
}

fn master_args(socket: &Path) -> Vec<String> {
    [
        "-M",
        "-S",
        socket.to_str().expect("ASCII control path"),
        "-o",
        "ControlPersist=no",
        "-o",
        "ForkAfterAuthentication=no",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect()
}

fn ssh_program() -> Option<PathBuf> {
    let app = std::env::current_exe().ok()?.canonicalize().ok()?;
    which::which_all("ssh").ok()?.find(|path| {
        !direct::is_shim_path(path) && path.canonicalize().is_ok_and(|path| path != app)
    })
}

pub(crate) fn validate_destination(destination: &str) -> Result<(), &'static str> {
    const MESSAGE: &str = "Enter a host, user@host, or an SSH config alias";
    let destination = destination.trim();
    let (user, host) = match destination.split_once('@') {
        Some((user, host)) if !user.is_empty() => (Some(user), host),
        Some(_) => return Err(MESSAGE),
        None => (None, destination),
    };
    let name = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-');
    let address = host
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(host);
    let valid = user.is_none_or(|user| !user.starts_with('-') && user.bytes().all(name))
        && !host.is_empty()
        && !host.starts_with('-')
        && (host.bytes().all(name) || address.parse::<std::net::Ipv6Addr>().is_ok());
    valid.then_some(()).ok_or(MESSAGE)
}
