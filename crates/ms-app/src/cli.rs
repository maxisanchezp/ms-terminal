use std::io::{Read, Write};
use std::os::unix::ffi::OsStringExt;
use std::os::unix::fs::{FileTypeExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::Duration;

const MAX_PATH_BYTES: usize = 4096;

fn socket_path() -> Result<PathBuf, String> {
    let runtime = std::env::var_os("XDG_RUNTIME_DIR")
        .ok_or("XDG_RUNTIME_DIR is not set. Start MST from your desktop session.")?;
    let runtime = PathBuf::from(runtime);
    let metadata = std::fs::symlink_metadata(&runtime).map_err(|error| error.to_string())?;
    if !metadata.is_dir() || metadata.file_type().is_symlink() {
        return Err("XDG_RUNTIME_DIR must be a real directory".into());
    }
    if metadata.permissions().mode() & 0o077 != 0 {
        return Err("XDG_RUNTIME_DIR must not be accessible to other users".into());
    }
    Ok(runtime.join("ms-terminal.sock"))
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
    let mut stream = UnixStream::connect(socket_path()?)
        .map_err(|error| format!("Could not connect to MST. Is it running? ({error})"))?;
    stream
        .write_all(path.as_os_str().as_encoded_bytes())
        .map_err(|error| error.to_string())?;
    stream
        .shutdown(std::net::Shutdown::Write)
        .map_err(|error| error.to_string())?;
    Ok(Launch::Forwarded)
}

pub fn start_server() -> Result<Receiver<PathBuf>, String> {
    let path = socket_path()?;
    if let Some(parent) = path.parent() {
        if !parent.is_dir() {
            return Err("XDG_RUNTIME_DIR does not exist".into());
        }
    }
    match UnixListener::bind(&path) {
        Ok(listener) => {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))
                .map_err(|error| error.to_string())?;
            let (sender, receiver) = mpsc::channel();
            thread::spawn(move || accept_files(listener, sender));
            Ok(receiver)
        }
        Err(error) if error.kind() == std::io::ErrorKind::AddrInUse => {
            if UnixStream::connect(&path).is_ok() {
                return Err("Another MST instance is already listening".into());
            }
            let metadata = std::fs::symlink_metadata(&path).map_err(|error| error.to_string())?;
            if !metadata.file_type().is_socket() {
                return Err("The MST socket path is occupied by a non-socket file".into());
            }
            std::fs::remove_file(&path).map_err(|error| error.to_string())?;
            start_server()
        }
        Err(error) => Err(error.to_string()),
    }
}

fn accept_files(listener: UnixListener, sender: Sender<PathBuf>) {
    for connection in listener.incoming() {
        let Ok(stream) = connection else { continue };
        if stream
            .set_read_timeout(Some(Duration::from_millis(500)))
            .is_err()
        {
            continue;
        }
        let mut bytes = Vec::new();
        if stream
            .take((MAX_PATH_BYTES + 1) as u64)
            .read_to_end(&mut bytes)
            .is_ok()
            && !bytes.is_empty()
            && bytes.len() <= MAX_PATH_BYTES
        {
            let _ = sender.send(PathBuf::from(std::ffi::OsString::from_vec(bytes)));
        }
    }
}

pub fn poll_interval() -> Duration {
    Duration::from_millis(100)
}
