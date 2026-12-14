use std::fs::OpenOptions;
use std::io::{Read, Write};
use std::os::unix::ffi::OsStringExt;
use std::os::unix::fs::{FileTypeExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, SyncSender, TrySendError};
use std::thread;
use std::time::{Duration, Instant};

const MAX_PATH_BYTES: usize = 4096;
const QUEUE_CAPACITY: usize = 16;
const REQUEST_TIMEOUT: Duration = Duration::from_millis(500);
const RESPONSE_TIMEOUT: Duration = Duration::from_secs(5);

pub struct OpenRequest {
    pub path: PathBuf,
    stream: UnixStream,
}

impl OpenRequest {
    pub fn finish(mut self, opened: bool) {
        let _ = self.stream.write_all(if opened { b"1" } else { b"0" });
    }
}

fn socket_path() -> Result<PathBuf, String> {
    let runtime: PathBuf = runtime_directory()?.components().collect();
    let metadata = std::fs::symlink_metadata(&runtime).map_err(|error| error.to_string())?;
    if !runtime.is_absolute() || !metadata.is_dir() || metadata.file_type().is_symlink() {
        return Err("MST runtime path must be an absolute, real directory".into());
    }
    // SAFETY: geteuid has no arguments and returns the process effective UID.
    if metadata.uid() != unsafe { libc::geteuid() } || metadata.permissions().mode() & 0o077 != 0 {
        return Err("MST runtime directory must be owned by you and private".into());
    }
    Ok(runtime.join("ms-terminal.sock"))
}

fn runtime_directory() -> Result<PathBuf, String> {
    if let Some(directory) = std::env::var_os("XDG_RUNTIME_DIR").filter(|path| !path.is_empty()) {
        return Ok(directory.into());
    }
    #[cfg(target_os = "macos")]
    {
        return std::env::var_os("TMPDIR")
            .filter(|path| !path.is_empty())
            .map(PathBuf::from)
            .ok_or_else(|| "TMPDIR is not set. Start MST from your desktop session.".into());
    }
    #[cfg(not(target_os = "macos"))]
    Err("XDG_RUNTIME_DIR is not set. Start MST from your desktop session.".into())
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
    let path = PathBuf::from(path);
    let path = std::env::current_dir()
        .map_err(|error| error.to_string())?
        .join(path);
    let path = path
        .canonicalize()
        .map_err(|error| format!("Could not resolve {}: {error}", path.display()))?;
    if !path.is_file() || path.as_os_str().as_encoded_bytes().len() > MAX_PATH_BYTES {
        return Err("Expected a regular file with a supported path length".into());
    }
    let mut stream = UnixStream::connect(socket_path()?)
        .map_err(|error| format!("Could not connect to MST. Is it running? ({error})"))?;
    stream
        .set_read_timeout(Some(RESPONSE_TIMEOUT))
        .map_err(|e| e.to_string())?;
    stream
        .set_write_timeout(Some(REQUEST_TIMEOUT))
        .map_err(|e| e.to_string())?;
    stream
        .write_all(path.as_os_str().as_encoded_bytes())
        .map_err(|error| error.to_string())?;
    stream
        .shutdown(std::net::Shutdown::Write)
        .map_err(|error| error.to_string())?;
    let mut response = [0];
    stream
        .read_exact(&mut response)
        .map_err(|e| format!("MS Terminal did not acknowledge the request: {e}"))?;
    match response[0] {
        b'1' => Ok(Launch::Forwarded),
        b'2' => Err("MS Terminal is busy. Try again.".into()),
        _ => Err("MS Terminal could not open the file".into()),
    }
}

pub fn start_server() -> Result<Receiver<OpenRequest>, String> {
    let path = socket_path()?;
    let server_lock = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path.with_extension("lock"))
        .map_err(|error| error.to_string())?;
    if !server_lock
        .metadata()
        .map_err(|error| error.to_string())?
        .is_file()
    {
        return Err("The MST lock path is occupied by a non-regular file".into());
    }
    server_lock
        .try_lock()
        .map_err(|error| format!("Could not acquire the MST instance lock: {error}"))?;
    let listener = match UnixListener::bind(&path) {
        Ok(listener) => listener,
        Err(error) if error.kind() == std::io::ErrorKind::AddrInUse => {
            match UnixStream::connect(&path) {
                Ok(_) => return Err("Another MST instance is already listening".into()),
                Err(error) if error.kind() == std::io::ErrorKind::ConnectionRefused => {}
                Err(error) => return Err(error.to_string()),
            }
            let metadata = std::fs::symlink_metadata(&path).map_err(|error| error.to_string())?;
            if !metadata.file_type().is_socket() {
                return Err("The MST socket path is occupied by a non-socket file".into());
            }
            std::fs::remove_file(&path).map_err(|error| error.to_string())?;
            UnixListener::bind(&path).map_err(|error| error.to_string())?
        }
        Err(error) => return Err(error.to_string()),
    };
    std::fs::set_permissions(path, PermissionsExt::from_mode(0o600))
        .map_err(|error| error.to_string())?;
    let (sender, receiver) = mpsc::sync_channel(QUEUE_CAPACITY);
    thread::spawn(move || {
        accept_files(listener, sender);
        drop(server_lock);
    });
    Ok(receiver)
}

fn accept_files(listener: UnixListener, sender: SyncSender<OpenRequest>) {
    for mut stream in listener.incoming().flatten() {
        if stream.set_write_timeout(Some(REQUEST_TIMEOUT)).is_err() {
            continue;
        }
        let Ok(path) = read_path(&mut stream) else {
            let _ = stream.write_all(b"0");
            continue;
        };
        match sender.try_send(OpenRequest { path, stream }) {
            Ok(()) => {}
            Err(TrySendError::Full(mut request)) => {
                let _ = request.stream.write_all(b"2");
            }
            Err(TrySendError::Disconnected(_)) => return,
        }
    }
}

fn read_path(stream: &mut UnixStream) -> std::io::Result<PathBuf> {
    let deadline = Instant::now() + REQUEST_TIMEOUT;
    let mut bytes = Vec::new();
    let mut chunk = [0; 1024];
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(std::io::ErrorKind::TimedOut.into());
        }
        stream.set_read_timeout(Some(remaining))?;
        let count = stream.read(&mut chunk)?;
        if count == 0 {
            break;
        }
        if bytes.len() + count > MAX_PATH_BYTES {
            return Err(std::io::ErrorKind::InvalidData.into());
        }
        bytes.extend_from_slice(&chunk[..count]);
    }
    let path = PathBuf::from(std::ffi::OsString::from_vec(bytes));
    if !path.is_absolute() {
        return Err(std::io::ErrorKind::InvalidData.into());
    }
    Ok(path)
}

pub fn poll_interval() -> Duration {
    Duration::from_millis(100)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_absolute_paths_and_acknowledges_the_open_request() {
        let (mut client, mut server) = UnixStream::pair().unwrap();
        client.write_all("/tmp/espacios y á".as_bytes()).unwrap();
        client.shutdown(std::net::Shutdown::Write).unwrap();
        let path = read_path(&mut server).unwrap();
        assert_eq!(path, PathBuf::from("/tmp/espacios y á"));
        OpenRequest {
            path,
            stream: server,
        }
        .finish(true);
        let mut status = [0];
        client.read_exact(&mut status).unwrap();
        assert_eq!(status, *b"1");

        let (mut client, mut server) = UnixStream::pair().unwrap();
        client.write_all(b"relative.txt").unwrap();
        client.shutdown(std::net::Shutdown::Write).unwrap();
        assert_eq!(
            read_path(&mut server).unwrap_err().kind(),
            std::io::ErrorKind::InvalidData
        );
    }
}
