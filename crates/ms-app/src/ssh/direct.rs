//! Link interactive OpenSSH commands in a local tab to that tab's Explorer.

use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::io::{self, IsTerminal as _, Read as _, Write as _};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

use gpui_kit::*;
use smol::io::{AsyncReadExt as _, AsyncWriteExt as _};
use smol::net::unix::UnixListener;

use super::{SshConnection, master_args, ssh_program};
use crate::terminal::TerminalView;

const BRIDGE_DIR: &str = "MS_TERMINAL_SSH_BRIDGE_DIR";
const BRIDGE_PREFIX: &str = "mst-bridge-";
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(2);
const MAX_DESTINATION: usize = 1024;

pub(crate) struct Bridge {
    directory: tempfile::TempDir,
    listener: UnixListener,
}

impl Bridge {
    pub(crate) fn new() -> io::Result<Self> {
        let directory = tempfile::Builder::new()
            .prefix(BRIDGE_PREFIX)
            .tempdir_in("/tmp")?;
        let listener = UnixListener::bind(directory.path().join("bridge"))?;
        std::os::unix::fs::symlink(std::env::current_exe()?, directory.path().join("ssh"))?;
        Ok(Self {
            directory,
            listener,
        })
    }

    pub(crate) fn environment(&self) -> HashMap<String, String> {
        let path = self.directory.path().to_str().expect("ASCII bridge path");
        let inherited = std::env::var("PATH").unwrap_or_default();
        HashMap::from([
            (BRIDGE_DIR.to_owned(), path.to_owned()),
            ("PATH".to_owned(), format!("{path}:{inherited}")),
        ])
    }

    pub(crate) fn serve(self, window: &mut Window, cx: &mut Context<TerminalView>) -> Task<()> {
        cx.spawn_in(window, async move |terminal, cx| {
            // Keep the private listener and executable shim alive for this tab.
            let Self {
                directory: _directory,
                listener,
            } = self;
            while let Ok((mut client, _)) = listener.accept().await {
                let Ok(connection) = smol::future::or(read_request(&mut client), async {
                    smol::Timer::after(HANDSHAKE_TIMEOUT).await;
                    Err(io::ErrorKind::TimedOut.into())
                })
                .await
                else {
                    continue;
                };
                let connection = Arc::new(connection);
                let socket = connection.socket();
                if terminal
                    .update_in(cx, |terminal, _, cx| {
                        terminal.begin_direct_ssh(connection, cx)
                    })
                    .is_err()
                {
                    break;
                }
                // Acknowledge only after the parser and Explorer are ready.
                let sent = client
                    .write_all(socket.as_os_str().as_encoded_bytes())
                    .await
                    .is_ok()
                    && client.write_all(b"\n").await.is_ok();
                if sent {
                    let mut done = [0];
                    let _ = client.read(&mut done).await;
                }
                if terminal
                    .update_in(cx, |terminal, _, cx| terminal.end_direct_ssh(cx))
                    .is_err()
                {
                    break;
                }
                let _ = client.write_all(b"\n").await;
            }
        })
    }
}

pub(super) fn is_shim_path(path: &Path) -> bool {
    path.parent().is_some_and(|directory| {
        directory.parent() == Some(Path::new("/tmp"))
            && directory.file_name().is_some_and(|name| {
                name.as_encoded_bytes()
                    .starts_with(BRIDGE_PREFIX.as_bytes())
            })
    })
}

async fn read_request(client: &mut smol::net::unix::UnixStream) -> io::Result<SshConnection> {
    let mut length = [0; 2];
    client.read_exact(&mut length).await?;
    let length = usize::from(u16::from_be_bytes(length));
    if !(1..=MAX_DESTINATION).contains(&length) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut bytes = vec![0; length];
    client.read_exact(&mut bytes).await?;
    let destination = String::from_utf8(bytes).map_err(|_| io::ErrorKind::InvalidData)?;
    if destination.chars().any(char::is_control) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    SshConnection::with_destination(destination)
}

/// The temporary symlink is named `ssh`; all other names enter the normal app.
pub(crate) fn run_shim() -> Option<i32> {
    let mut args = std::env::args_os();
    if Path::new(&args.next()?).file_name()? != "ssh" {
        return None;
    }
    let Some(program) = ssh_program() else {
        eprintln!("ssh: OpenSSH client not found");
        return Some(127);
    };
    let args: Vec<_> = args.collect();
    let mut command = Command::new(program);
    command.env_remove(BRIDGE_DIR);
    let status = match interactive_destination(&args)
        .filter(|_| foreground_terminal())
        .and_then(|host| handshake(host).ok())
    {
        Some((mut bridge, socket)) => {
            let integrate = supports_shell_integration(&command, &args);
            command.args(master_args(&socket));
            if integrate {
                command.arg("-t");
            }
            command.args(&args);
            if integrate {
                command.arg(ms_term_core::ssh_shell_command());
            }
            let status = command.spawn().and_then(wait_for_ssh);
            // The local prompt resumes after the Explorer returns to local mode.
            if bridge.shutdown(Shutdown::Write).is_ok() {
                let _ = bridge.read(&mut [0]);
            }
            status
        }
        None => Err(command.args(&args).exec()),
    };
    Some(status.unwrap_or_else(|error| {
        eprintln!("ssh: {error}");
        255
    }))
}

/// Respect effective SSH configuration, including aliases with custom remote
/// commands or sessions that do not request an interactive terminal.
fn supports_shell_integration(command: &Command, args: &[OsString]) -> bool {
    let Ok(output) = Command::new(command.get_program())
        .arg("-G")
        .args(args)
        .stderr(std::process::Stdio::null())
        .output()
    else {
        return false;
    };
    output.status.success()
        && String::from_utf8_lossy(&output.stdout)
            .lines()
            .all(|line| match line.split_once(' ') {
                Some(("remotecommand", value)) => value == "none",
                Some(("requesttty", value)) => matches!(value, "auto" | "yes" | "true" | "force"),
                Some(("sessiontype", value)) => value == "default",
                Some(("stdinnull", value)) => value != "yes",
                _ => true,
            })
}

fn foreground_terminal() -> bool {
    // SAFETY: these functions query the controlling TTY and current process group.
    io::stdin().is_terminal()
        && io::stdout().is_terminal()
        && unsafe { libc::tcgetpgrp(libc::STDIN_FILENO) == libc::getpgrp() }
}

fn handshake(destination: &str) -> io::Result<(UnixStream, PathBuf)> {
    let directory = std::env::var_os(BRIDGE_DIR).ok_or(io::ErrorKind::NotFound)?;
    let mut stream = UnixStream::connect(Path::new(&directory).join("bridge"))?;
    stream.set_read_timeout(Some(HANDSHAKE_TIMEOUT))?;
    stream.set_write_timeout(Some(HANDSHAKE_TIMEOUT))?;
    stream.write_all(&(destination.len() as u16).to_be_bytes())?;
    stream.write_all(destination.as_bytes())?;
    let mut line = String::new();
    use std::io::BufRead as _;
    io::BufReader::new(&mut stream).read_line(&mut line)?;
    let socket = line
        .strip_suffix('\n')
        .filter(|path| !path.is_empty())
        .ok_or(io::ErrorKind::InvalidData)?;
    Ok((stream, PathBuf::from(socket)))
}

fn wait_for_ssh(child: std::process::Child) -> io::Result<i32> {
    loop {
        let mut status = 0;
        // SAFETY: the shim alone waits for its child, and status is writable.
        if unsafe { libc::waitpid(child.id() as _, &mut status, libc::WUNTRACED) } < 0 {
            let error = io::Error::last_os_error();
            if error.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(error);
        }
        if libc::WIFSTOPPED(status) {
            // Allow the interactive shell to suspend and resume the SSH job.
            // SAFETY: SIGSTOP targets only the shim. The shell resumes its group.
            unsafe { libc::raise(libc::SIGSTOP) };
        } else if libc::WIFEXITED(status) {
            return Ok(libc::WEXITSTATUS(status));
        } else if libc::WIFSIGNALED(status) {
            return Ok(128 + libc::WTERMSIG(status));
        }
    }
}

/// Install a mux only for a foreground login. Commands, forwarding-only modes
/// and invocations with explicit mux configuration retain their original args.
fn interactive_destination(args: &[OsString]) -> Option<&str> {
    let mut args = args.iter();
    let mut host = None;
    while let Some(arg) = args.next() {
        let arg = arg.to_str()?;
        if arg == "--" {
            let host = match host {
                Some(host) => host,
                None => args.next()?.to_str()?,
            };
            return args.next().is_none().then_some(host).and_then(destination);
        }
        let Some(flags) = arg.strip_prefix('-') else {
            if host.replace(arg).is_some() {
                return None;
            }
            continue;
        };
        if flags.is_empty() {
            return None;
        }
        for (index, flag) in flags.char_indices() {
            match flag {
                '4' | '6' | 'A' | 'a' | 'C' | 'g' | 'K' | 'k' | 'q' | 't' | 'v' | 'X' | 'x'
                | 'Y' | 'y' => {}
                'B' | 'b' | 'c' | 'D' | 'E' | 'e' | 'F' | 'I' | 'i' | 'J' | 'L' | 'l' | 'm'
                | 'o' | 'P' | 'p' | 'R' | 'w' => {
                    let value = &flags[index + 1..];
                    let value = if value.is_empty() {
                        args.next()?.as_os_str()
                    } else {
                        OsStr::new(value)
                    };
                    if flag == 'o' && conflicts_with_tracking(value.to_str()?) {
                        return None;
                    }
                    break;
                }
                _ => return None,
            }
        }
    }
    host.and_then(destination)
}

fn conflicts_with_tracking(option: &str) -> bool {
    let key = option
        .trim_start()
        .split(|c: char| c == '=' || c.is_ascii_whitespace())
        .next()
        .unwrap_or("");
    [
        "ControlMaster",
        "ControlPath",
        "ControlPersist",
        "ForkAfterAuthentication",
        "RemoteCommand",
        "RequestTTY",
        "SessionType",
        "StdinNull",
    ]
    .iter()
    .any(|option| key.eq_ignore_ascii_case(option))
}

fn destination(host: &str) -> Option<&str> {
    (!host.starts_with('-')
        && !host.is_empty()
        && host.len() <= MAX_DESTINATION
        && !host.chars().any(char::is_control))
    .then_some(host)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;

    #[test]
    fn shell_integration_respects_effective_ssh_configuration() {
        let Some(program) = ssh_program() else {
            return;
        };
        let config = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(
            config.path(),
            "Host custom\n  RemoteCommand tmux attach\nHost no-tty\n  RequestTTY no\n",
        )
        .unwrap();
        let command = Command::new(program);
        for (host, expected) in [("plain", true), ("custom", false), ("no-tty", false)] {
            let args = [
                OsString::from("-F"),
                config.path().as_os_str().to_owned(),
                OsString::from(host),
            ];
            assert_eq!(
                supports_shell_integration(&command, &args),
                expected,
                "{host}"
            );
        }
    }

    #[test]
    fn only_interactive_logins_get_a_control_socket() {
        let destination = |args: &[&str]| {
            let args: Vec<_> = args.iter().map(OsString::from).collect();
            interactive_destination(&args).map(str::to_owned)
        };
        assert_eq!(
            destination(&["-vt", "-p2222", "-i", "key", "-J", "bastion", "user@dev"]).as_deref(),
            Some("user@dev")
        );
        assert_eq!(
            destination(&["--", "ssh://user@dev:2222"]).as_deref(),
            Some("ssh://user@dev:2222")
        );
        assert_eq!(destination(&["dev", "-p", "2222"]).as_deref(), Some("dev"));
        for args in [
            &["dev", "ls"][..],
            &["-N", "dev"],
            &["-S", "/tmp/existing", "dev"],
            &["-oControlPath=/tmp/existing", "dev"],
            &["-o", "SessionType none", "dev"],
            &["-p"],
        ] {
            assert_eq!(destination(args), None, "{args:?}");
        }
    }
}
