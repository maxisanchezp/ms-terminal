//! An SSH session and the SFTP channels opened over its connection.

use std::io;
use std::os::unix::fs::FileTypeExt as _;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant};

use smol::Timer;
use smol::process::Command;

use super::{ListError, RemotePath, direct, sftp, validate_destination};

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

    pub(super) fn with_destination(destination: String) -> io::Result<Self> {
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

    pub(crate) fn destination(&self) -> &str {
        &self.destination
    }

    pub(super) fn socket(&self) -> PathBuf {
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

    pub(super) async fn list(
        self: Arc<Self>,
        directory: Option<RemotePath>,
    ) -> Result<sftp::Listing, ListError> {
        self.list_when_connected(directory.as_ref())
            .await
            .map_err(|error| ListError::Failed(error.to_string()))
    }

    async fn list_when_connected(
        &self,
        directory: Option<&RemotePath>,
    ) -> io::Result<sftp::Listing> {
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
        directory: Option<&RemotePath>,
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
        async {
            let mut session = sftp::Session::open(
                child.stdin.take().expect("piped SSH stdin"),
                child.stdout.take().expect("piped SSH stdout"),
            )
            .await?;
            session.list(directory).await
        }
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

pub(super) fn master_args(socket: &Path) -> Vec<String> {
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

pub(super) fn ssh_program() -> Option<PathBuf> {
    let app = std::env::current_exe().ok()?.canonicalize().ok()?;
    which::which_all("ssh").ok()?.find(|path| {
        !direct::is_shim_path(path) && path.canonicalize().is_ok_and(|path| path != app)
    })
}
