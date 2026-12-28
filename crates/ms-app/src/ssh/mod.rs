//! The read-only Explorer of an SSH session, and how it reaches the server.
//!
//! On Linux and macOS it shares the terminal's connection through OpenSSH's
//! multiplexing. Windows OpenSSH has none, so there it keeps a connection of
//! its own.

#[cfg(unix)]
mod direct;
mod explorer;
mod path;
mod sftp;
#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;

#[cfg(unix)]
pub(crate) use direct::{Bridge, run_shim};
pub(crate) use explorer::RemoteExplorer;
pub(crate) use path::RemotePath;
#[cfg(unix)]
pub(crate) use unix::SshConnection;
#[cfg(windows)]
pub(crate) use windows::SshConnection;

/// Why a directory could not be listed.
pub(crate) enum ListError {
    /// The server wants a password or a passphrase for this connection.
    #[cfg(windows)]
    SignIn(String),
    Failed(String),
}

/// A question `ssh` has for the user, such as a password.
#[cfg(windows)]
pub(crate) struct Prompt {
    pub text: String,
    /// `None` cancels.
    pub reply: smol::channel::Sender<Option<String>>,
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
    // Windows names may hold a domain, as in DOMAIN\user.
    let user_name = |b: u8| name(b) || (cfg!(windows) && b == b'\\');
    let valid = user.is_none_or(|user| !user.starts_with('-') && user.bytes().all(user_name))
        && !host.is_empty()
        && !host.starts_with('-')
        && (host.bytes().all(name) || address.parse::<std::net::Ipv6Addr>().is_ok());
    valid.then_some(()).ok_or(MESSAGE)
}
