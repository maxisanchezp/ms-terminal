//! The `mst` file command: forward a file to the running MS Terminal.
//!
//! The wire protocol is the same on every platform: one absolute path, one
//! acknowledgement byte (`1` opened, `0` failed, `2` busy). Only the
//! transport differs: a Unix socket on Unix, a named pipe on Windows.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::Duration;

#[cfg(unix)]
#[path = "cli/unix.rs"]
mod transport;
#[cfg(windows)]
#[path = "cli/windows.rs"]
mod transport;

#[allow(unused_imports)] // the `mst` binary only forwards
pub use transport::start_server;
#[cfg(windows)]
#[allow(unused_imports)] // each side of the pipe is used by one binary
pub use transport::{PromptReply, PromptServer, ask};

const MAX_PATH_BYTES: usize = 4096;
const QUEUE_CAPACITY: usize = 16;
const REQUEST_TIMEOUT: Duration = Duration::from_millis(500);
const RESPONSE_TIMEOUT: Duration = Duration::from_secs(5);

/// Why a path could not be forwarded to a running instance.
#[derive(Debug)]
pub enum ForwardError {
    /// Nothing is listening: no instance is running.
    NoServer(String),
    Failed(String),
}

impl ForwardError {
    pub fn into_message(self) -> String {
        match self {
            Self::NoServer(message) | Self::Failed(message) => message,
        }
    }
}

pub enum Launch {
    Primary,
    NewWindow,
    Forwarded,
}

pub fn spawn_window(directory: &std::path::Path) -> std::io::Result<()> {
    let mut child = std::process::Command::new(std::env::current_exe()?)
        .arg("--new-window")
        .current_dir(directory)
        .spawn()?;
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

/// Resolve the user's file argument into an absolute, canonical regular file.
pub fn resolve_file(path: OsString) -> Result<PathBuf, String> {
    let path = std::env::current_dir()
        .map_err(|error| error.to_string())?
        .join(PathBuf::from(path));
    let path = path
        .canonicalize()
        .map_err(|error| format!("Could not resolve {}: {error}", path.display()))?;
    #[cfg(windows)]
    let path = without_verbatim_prefix(path);
    if !path.is_file() || path.as_os_str().as_encoded_bytes().len() > MAX_PATH_BYTES {
        return Err("Expected a regular file with a supported path length".into());
    }
    Ok(path)
}

/// Hand an absolute path to the running instance and wait for its answer.
pub fn forward(path: &Path) -> Result<(), ForwardError> {
    match transport::send(path)? {
        b'1' => Ok(()),
        b'2' => Err(ForwardError::Failed(
            "MS Terminal is busy. Try again.".into(),
        )),
        _ => Err(ForwardError::Failed(
            "MS Terminal could not open the file".into(),
        )),
    }
}

pub fn dispatch_cli() -> Result<Launch, String> {
    let mut args = std::env::args_os().skip(1);
    let Some(first) = args.next() else {
        return Ok(Launch::Primary);
    };
    if first == "--new-window" && args.next().is_none() {
        return Ok(Launch::NewWindow);
    }
    if first != "--open" {
        return Err("Usage: mst <file>".into());
    }
    let path = args.next().ok_or("Usage: mst <file>")?;
    if args.next().is_some() {
        return Err("Usage: mst <file>".into());
    }
    let path = resolve_file(path)?;
    forward(&path)
        .map(|()| Launch::Forwarded)
        .map_err(ForwardError::into_message)
}

pub fn poll_interval() -> Duration {
    Duration::from_millis(100)
}

/// `canonicalize` yields `\\?\C:\...`; hand people the path they know.
#[cfg(windows)]
fn without_verbatim_prefix(path: PathBuf) -> PathBuf {
    match path.to_str().and_then(|text| text.strip_prefix(r"\\?\")) {
        Some(rest)
            if rest.len() < 260
                && matches!(rest.as_bytes(), [drive, b':', b'\\', ..] if drive.is_ascii_alphabetic()) =>
        {
            PathBuf::from(rest)
        }
        _ => path,
    }
}

#[cfg(all(test, windows))]
mod windows_tests {
    use super::*;

    #[test]
    fn drops_the_verbatim_prefix_only_for_plain_drive_paths() {
        let plain = |text: &str| without_verbatim_prefix(PathBuf::from(text));
        assert_eq!(plain(r"\\?\C:\a\b.txt"), PathBuf::from(r"C:\a\b.txt"));
        assert_eq!(
            plain(r"\\?\UNC\srv\share\a"),
            PathBuf::from(r"\\?\UNC\srv\share\a")
        );
        assert_eq!(plain(r"C:\a"), PathBuf::from(r"C:\a"));
    }
}
