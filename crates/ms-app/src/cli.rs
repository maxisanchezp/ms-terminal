use std::io::{Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::Duration;

fn socket_path() -> Result<PathBuf, String> {
    let runtime = std::env::var_os("XDG_RUNTIME_DIR")
        .ok_or("XDG_RUNTIME_DIR is not set. Start MST from your desktop session.")?;
    Ok(PathBuf::from(runtime).join("ms-terminal.sock"))
}

pub fn dispatch_cli() -> Result<bool, String> {
    let mut args = std::env::args_os().skip(1);
    let Some(first) = args.next() else {
        return Ok(false);
    };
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
    let path = path.canonicalize().map_err(|error| {
        format!("Could not resolve {}: {error}", path.display())
    })?;
    let mut stream = UnixStream::connect(socket_path()?)
        .map_err(|error| format!("Could not connect to MST. Is it running? ({error})"))?;
    stream
        .write_all(path.as_os_str().as_encoded_bytes())
        .map_err(|error| error.to_string())?;
    stream.shutdown(std::net::Shutdown::Write).map_err(|error| error.to_string())?;
    Ok(true)
}

pub fn start_server() -> Result<Receiver<PathBuf>, String> {
    let path = socket_path()?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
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
            std::fs::remove_file(&path).map_err(|error| error.to_string())?;
            start_server()
        }
        Err(error) => Err(error.to_string()),
    }
}

fn accept_files(listener: UnixListener, sender: Sender<PathBuf>) {
    for connection in listener.incoming() {
        let Ok(mut stream) = connection else { continue };
        let mut bytes = Vec::new();
        if stream.read_to_end(&mut bytes).is_ok()
            && let Ok(path) = String::from_utf8(bytes)
        {
            let _ = sender.send(PathBuf::from(path));
        }
    }
}

pub fn poll_interval() -> Duration {
    Duration::from_millis(100)
}
