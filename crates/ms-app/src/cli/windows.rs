//! The `mst` transport on Windows: a named pipe, one per user and logon
//! session, readable and writable only by the current user.
//!
//! The protocol matches the Unix socket: the client sends one absolute path
//! (UTF-8 here) and reads one acknowledgement byte. A pipe has no half-close,
//! so the pipe runs in message mode and the path is exactly one message.

use std::io;
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::sync::mpsc::{self, Receiver, SyncSender, TrySendError};
use std::thread;
use std::time::Duration;

use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_FILE_NOT_FOUND, ERROR_IO_PENDING, ERROR_MORE_DATA, ERROR_OPERATION_ABORTED,
    ERROR_PIPE_BUSY, ERROR_PIPE_CONNECTED, GENERIC_READ, GENERIC_WRITE, GetLastError, HANDLE,
    INVALID_HANDLE_VALUE, LocalFree, WAIT_OBJECT_0,
};
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows_sys::Win32::Security::{
    GetTokenInformation, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER,
    TokenUser,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, FlushFileBuffers,
    OPEN_EXISTING, PIPE_ACCESS_DUPLEX, ReadFile, SECURITY_ANONYMOUS, SECURITY_SQOS_PRESENT,
    WriteFile,
};
use windows_sys::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows_sys::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_MESSAGE,
    PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_MESSAGE, PIPE_UNLIMITED_INSTANCES, PIPE_WAIT,
    SetNamedPipeHandleState, WaitNamedPipeW,
};
use windows_sys::Win32::System::RemoteDesktop::ProcessIdToSessionId;
use windows_sys::Win32::System::Threading::{
    CreateEventW, GetCurrentProcess, GetCurrentProcessId, OpenProcessToken, WaitForSingleObject,
};

use super::{ForwardError, MAX_PATH_BYTES, QUEUE_CAPACITY, REQUEST_TIMEOUT, RESPONSE_TIMEOUT};

/// Wait this long for a busy pipe (every instance is serving a client).
const BUSY_WAIT_MS: u32 = 500;
const BUSY_ATTEMPTS: u32 = 4;

/// An owned kernel handle.
struct Handle(HANDLE);

// SAFETY: a kernel handle may be used and closed from any thread.
unsafe impl Send for Handle {}

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: the handle is owned and closed once.
        unsafe { CloseHandle(self.0) };
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}

fn last_error() -> io::Error {
    io::Error::last_os_error()
}

/// The current user's SID in its `S-1-5-...` string form.
fn current_user_sid() -> io::Result<String> {
    let mut token: HANDLE = null_mut();
    // SAFETY: the out pointer is valid; GetCurrentProcess is a pseudo handle.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
        return Err(last_error());
    }
    let token = Handle(token);
    let mut length = 0;
    // SAFETY: the first call only reports the required buffer size.
    unsafe { GetTokenInformation(token.0, TokenUser, null_mut(), 0, &mut length) };
    let mut buffer = vec![0u64; (length as usize).div_ceil(8).max(1)];
    // SAFETY: the buffer holds at least `length` bytes and is 8-byte aligned.
    let ok = unsafe {
        GetTokenInformation(
            token.0,
            TokenUser,
            buffer.as_mut_ptr().cast(),
            length,
            &mut length,
        )
    };
    if ok == 0 {
        return Err(last_error());
    }
    // SAFETY: on success the buffer starts with a TOKEN_USER.
    let sid = unsafe { (*buffer.as_ptr().cast::<TOKEN_USER>()).User.Sid };
    let mut text: *mut u16 = null_mut();
    // SAFETY: `sid` is valid while `buffer` lives; `text` is LocalAlloc'd.
    if unsafe { ConvertSidToStringSidW(sid, &mut text) } == 0 {
        return Err(last_error());
    }
    // SAFETY: `text` is a NUL-terminated UTF-16 string we free exactly once.
    let sid = unsafe {
        let mut end = 0;
        while *text.add(end) != 0 {
            end += 1;
        }
        let sid = String::from_utf16_lossy(std::slice::from_raw_parts(text, end));
        LocalFree(text.cast());
        sid
    };
    Ok(sid)
}

/// The pipe of this user in this logon session:
/// `\\.\pipe\ms-terminal-<user SID>-<session id>`.
pub fn pipe_name() -> Result<String, String> {
    let sid = current_user_sid().map_err(|error| format!("Could not identify you: {error}"))?;
    let mut session = 0;
    // SAFETY: the out pointer is valid.
    if unsafe { ProcessIdToSessionId(GetCurrentProcessId(), &mut session) } == 0 {
        return Err(format!(
            "Could not identify your logon session: {}",
            last_error()
        ));
    }
    Ok(format!(r"\\.\pipe\ms-terminal-{sid}-{session}"))
}

/// A protected DACL with one entry: full access for `sid` and nobody else.
fn sddl_for(sid: &str) -> String {
    format!("D:P(A;;GA;;;{sid})")
}

/// An absolute security descriptor allocated by the system.
struct SecurityDescriptor(PSECURITY_DESCRIPTOR);

// SAFETY: the descriptor is immutable after creation.
unsafe impl Send for SecurityDescriptor {}

impl SecurityDescriptor {
    fn only_current_user() -> io::Result<Self> {
        let sddl = wide(&sddl_for(&current_user_sid()?));
        let mut descriptor: PSECURITY_DESCRIPTOR = null_mut();
        // SAFETY: `sddl` is NUL-terminated; the out pointer is valid.
        let ok = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl.as_ptr(),
                SDDL_REVISION_1,
                &mut descriptor,
                null_mut(),
            )
        };
        if ok == 0 {
            return Err(last_error());
        }
        Ok(Self(descriptor))
    }
}

impl Drop for SecurityDescriptor {
    fn drop(&mut self) {
        // SAFETY: allocated by the system with LocalAlloc, freed once.
        unsafe { LocalFree(self.0) };
    }
}

/// One end of a pipe, opened for overlapped I/O so every wait has a timeout.
struct Pipe(Handle);

/// Run one overlapped call and wait at most `timeout` for it.
fn overlapped(
    handle: HANDLE,
    timeout: Duration,
    start: impl FnOnce(*mut OVERLAPPED) -> i32,
) -> io::Result<u32> {
    // SAFETY: a manual-reset, unnamed event.
    let event = Handle(unsafe { CreateEventW(null(), 1, 0, null()) });
    if event.0.is_null() {
        return Err(last_error());
    }
    // SAFETY: OVERLAPPED is plain data; all-zero is its documented initial state.
    let mut state: OVERLAPPED = unsafe { std::mem::zeroed() };
    state.hEvent = event.0;
    let mut transferred = 0;
    if start(&mut state) == 0 {
        // SAFETY: reads the calling thread's last error.
        match unsafe { GetLastError() } {
            ERROR_PIPE_CONNECTED => return Ok(0),
            ERROR_IO_PENDING => {}
            code => return Err(io::Error::from_raw_os_error(code as i32)),
        }
        let millis = u32::try_from(timeout.as_millis())
            .unwrap_or(u32::MAX)
            .min(u32::MAX - 1);
        // SAFETY: the event is valid for the call.
        if unsafe { WaitForSingleObject(event.0, millis) } != WAIT_OBJECT_0 {
            // The operation borrows `state`: cancel it and wait for it to end
            // before `state` goes out of scope.
            // SAFETY: `state` is the pending operation on `handle`.
            unsafe { CancelIoEx(handle, &state) };
            // SAFETY: as above; this wait returns once the cancel completes.
            return if unsafe { GetOverlappedResult(handle, &state, &mut transferred, 1) } != 0 {
                Ok(transferred)
            } else if unsafe { GetLastError() } == ERROR_OPERATION_ABORTED {
                Err(io::ErrorKind::TimedOut.into())
            } else {
                Err(last_error())
            };
        }
    }
    // SAFETY: the operation has completed, so this does not block.
    if unsafe { GetOverlappedResult(handle, &state, &mut transferred, 0) } == 0 {
        return Err(last_error());
    }
    Ok(transferred)
}

impl Pipe {
    fn raw(&self) -> HANDLE {
        self.0.0
    }

    /// Read one message of at most `limit` bytes.
    fn read_message(&self, limit: usize, timeout: Duration) -> io::Result<Vec<u8>> {
        let mut buffer = vec![0u8; limit + 1];
        let length = buffer.len() as u32;
        let result = overlapped(self.raw(), timeout, |state| {
            // SAFETY: the buffer outlives the call; `overlapped` waits for it.
            unsafe {
                ReadFile(
                    self.raw(),
                    buffer.as_mut_ptr().cast(),
                    length,
                    null_mut(),
                    state,
                )
            }
        });
        match result {
            Ok(count) if count as usize <= limit => {
                buffer.truncate(count as usize);
                Ok(buffer)
            }
            Ok(_) => Err(io::ErrorKind::InvalidData.into()),
            Err(error) if error.raw_os_error() == Some(ERROR_MORE_DATA as i32) => {
                Err(io::ErrorKind::InvalidData.into())
            }
            Err(error) => Err(error),
        }
    }

    /// Write `data` as one message.
    fn write_message(&self, data: &[u8], timeout: Duration) -> io::Result<()> {
        let length = u32::try_from(data.len()).map_err(|_| io::ErrorKind::InvalidInput)?;
        let written = overlapped(self.raw(), timeout, |state| {
            // SAFETY: the data outlives the call; `overlapped` waits for it.
            unsafe { WriteFile(self.raw(), data.as_ptr().cast(), length, null_mut(), state) }
        })?;
        if written == length {
            Ok(())
        } else {
            Err(io::ErrorKind::WriteZero.into())
        }
    }

    /// Answer with one byte, then keep the pipe open until the client has
    /// read it. The wait is on a thread: a client that never reads must not
    /// stall the caller.
    fn reply(self, byte: u8) {
        if self.write_message(&[byte], REQUEST_TIMEOUT).is_err() {
            return;
        }
        let _ = thread::Builder::new()
            .name("mst-reply".into())
            .spawn(move || {
                // SAFETY: the handle is valid until `self` drops.
                unsafe {
                    FlushFileBuffers(self.raw());
                    DisconnectNamedPipe(self.raw());
                }
            });
    }
}

fn create_instance(name: &[u16], security: &SecurityDescriptor, first: bool) -> io::Result<Pipe> {
    let attributes = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: security.0,
        bInheritHandle: 0,
    };
    let mut open_mode = PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED;
    if first {
        // Fails when the name exists, so nobody else can hold it before us.
        open_mode |= FILE_FLAG_FIRST_PIPE_INSTANCE;
    }
    // SAFETY: `name` is NUL-terminated and `attributes` outlives the call.
    let handle = unsafe {
        CreateNamedPipeW(
            name.as_ptr(),
            open_mode,
            PIPE_TYPE_MESSAGE | PIPE_READMODE_MESSAGE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            PIPE_UNLIMITED_INSTANCES,
            512,
            8192,
            0,
            &attributes,
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        return Err(last_error());
    }
    Ok(Pipe(Handle(handle)))
}

/// The server side: always keeps one unconnected instance ready, so a client
/// never finds the name missing between two requests.
struct Listener {
    name: Vec<u16>,
    security: SecurityDescriptor,
    next: Pipe,
}

impl Listener {
    fn bind(name: &str) -> io::Result<Self> {
        let name = wide(name);
        let security = SecurityDescriptor::only_current_user()?;
        let next = create_instance(&name, &security, true)?;
        Ok(Self {
            name,
            security,
            next,
        })
    }

    /// Block until a client connects. Errs only when the pipe cannot be
    /// served any more.
    fn accept(&mut self) -> io::Result<Pipe> {
        loop {
            let connected = overlapped(self.next.raw(), Duration::MAX, |state| {
                // SAFETY: `state` outlives the call; `overlapped` waits for it.
                unsafe { ConnectNamedPipe(self.next.raw(), state) }
            });
            if connected.is_ok() {
                break;
            }
            // SAFETY: the instance is valid; reset it for the next client.
            unsafe { DisconnectNamedPipe(self.next.raw()) };
        }
        let fresh = create_instance(&self.name, &self.security, false)?;
        Ok(std::mem::replace(&mut self.next, fresh))
    }
}

pub struct OpenRequest {
    pub path: PathBuf,
    pipe: Pipe,
}

impl OpenRequest {
    pub fn finish(self, opened: bool) {
        self.pipe.reply(if opened { b'1' } else { b'0' });
    }
}

pub fn start_server() -> Result<Receiver<OpenRequest>, String> {
    let listener = Listener::bind(&pipe_name()?).map_err(|error| {
        format!("Could not create the MST pipe (is another instance running?): {error}")
    })?;
    let (sender, receiver) = mpsc::sync_channel(QUEUE_CAPACITY);
    thread::Builder::new()
        .name("mst-pipe".into())
        .spawn(move || accept_files(listener, sender))
        .map_err(|error| error.to_string())?;
    Ok(receiver)
}

fn accept_files(mut listener: Listener, sender: SyncSender<OpenRequest>) {
    while let Ok(pipe) = listener.accept() {
        let Ok(path) = read_path(&pipe) else {
            pipe.reply(b'0');
            continue;
        };
        match sender.try_send(OpenRequest { path, pipe }) {
            Ok(()) => {}
            Err(TrySendError::Full(request)) => request.pipe.reply(b'2'),
            Err(TrySendError::Disconnected(_)) => return,
        }
    }
}

fn read_path(pipe: &Pipe) -> io::Result<PathBuf> {
    let bytes = pipe.read_message(MAX_PATH_BYTES, REQUEST_TIMEOUT)?;
    let path = PathBuf::from(
        String::from_utf8(bytes).map_err(|_| io::Error::from(io::ErrorKind::InvalidData))?,
    );
    if !path.is_absolute() {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(path)
}

fn connect(name: &str) -> Result<Pipe, ForwardError> {
    let wide_name = wide(name);
    for _ in 0..BUSY_ATTEMPTS {
        // SAFETY: `wide_name` is NUL-terminated. Anonymous impersonation
        // keeps a hostile server from acting as us.
        let handle = unsafe {
            CreateFileW(
                wide_name.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                0,
                null(),
                OPEN_EXISTING,
                FILE_FLAG_OVERLAPPED | SECURITY_SQOS_PRESENT | SECURITY_ANONYMOUS,
                null_mut(),
            )
        };
        if handle != INVALID_HANDLE_VALUE {
            let pipe = Pipe(Handle(handle));
            let mode = PIPE_READMODE_MESSAGE;
            // SAFETY: the handle is a connected pipe; `mode` outlives the call.
            if unsafe { SetNamedPipeHandleState(pipe.raw(), &mode, null(), null()) } == 0 {
                return Err(ForwardError::Failed(last_error().to_string()));
            }
            return Ok(pipe);
        }
        // SAFETY: reads the calling thread's last error.
        match unsafe { GetLastError() } {
            ERROR_FILE_NOT_FOUND => {
                return Err(ForwardError::NoServer(
                    "Could not connect to MST. Is it running?".into(),
                ));
            }
            // SAFETY: `wide_name` is NUL-terminated.
            ERROR_PIPE_BUSY => unsafe {
                WaitNamedPipeW(wide_name.as_ptr(), BUSY_WAIT_MS);
            },
            code => {
                return Err(ForwardError::Failed(
                    io::Error::from_raw_os_error(code as i32).to_string(),
                ));
            }
        }
    }
    Err(ForwardError::Failed(
        "MS Terminal is busy. Try again.".into(),
    ))
}

fn send_to(name: &str, path: &Path) -> Result<u8, ForwardError> {
    let text = path
        .to_str()
        .ok_or_else(|| ForwardError::Failed("The file path is not valid Unicode".into()))?;
    let pipe = connect(name)?;
    pipe.write_message(text.as_bytes(), REQUEST_TIMEOUT)
        .map_err(|error| ForwardError::Failed(error.to_string()))?;
    let response = pipe.read_message(1, RESPONSE_TIMEOUT).map_err(|error| {
        ForwardError::Failed(format!(
            "MS Terminal did not acknowledge the request: {error}"
        ))
    })?;
    response
        .first()
        .copied()
        .ok_or_else(|| ForwardError::Failed("MS Terminal sent an empty answer".into()))
}

/// Send one absolute path to the running instance and return its ack byte.
pub fn send(path: &Path) -> Result<u8, ForwardError> {
    send_to(&pipe_name().map_err(ForwardError::Failed)?, path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;
    use std::sync::atomic::{AtomicU32, Ordering};

    fn unique_name() -> String {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        format!(
            r"\\.\pipe\ms-terminal-test-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        )
    }

    fn serve(name: &str) -> Receiver<OpenRequest> {
        let listener = Listener::bind(name).unwrap();
        let (sender, receiver) = mpsc::sync_channel(QUEUE_CAPACITY);
        thread::spawn(move || accept_files(listener, sender));
        receiver
    }

    #[test]
    fn forwards_an_absolute_path_and_acknowledges_the_open_request() {
        let name = unique_name();
        let requests = serve(&name);
        let client = thread::spawn({
            let name = name.clone();
            move || send_to(&name, Path::new(r"C:\Users\ana\espacios y á.txt"))
        });
        let request = requests.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(
            request.path,
            PathBuf::from(r"C:\Users\ana\espacios y á.txt")
        );
        request.finish(true);
        assert_eq!(client.join().unwrap().unwrap(), b'1');
    }

    #[test]
    fn a_failed_open_is_acknowledged_with_zero() {
        let name = unique_name();
        let requests = serve(&name);
        let client = thread::spawn({
            let name = name.clone();
            move || send_to(&name, Path::new(r"C:\a.txt"))
        });
        requests
            .recv_timeout(Duration::from_secs(5))
            .unwrap()
            .finish(false);
        assert_eq!(client.join().unwrap().unwrap(), b'0');
    }

    #[test]
    fn rejects_relative_paths() {
        let name = unique_name();
        let requests = serve(&name);
        assert_eq!(send_to(&name, Path::new("relative.txt")).unwrap(), b'0');
        assert!(requests.try_recv().is_err());
    }

    #[test]
    fn rejects_non_utf8_paths_on_both_sides() {
        let name = unique_name();
        let requests = serve(&name);
        let unpaired = OsString::from_wide(&[u16::from(b'C'), u16::from(b':'), 0xD800]);
        assert!(matches!(
            send_to(&name, Path::new(&unpaired)),
            Err(ForwardError::Failed(_))
        ));
        let raw = connect(&name).unwrap();
        raw.write_message(b"C:\\\xff", REQUEST_TIMEOUT).unwrap();
        assert_eq!(raw.read_message(1, RESPONSE_TIMEOUT).unwrap(), b"0");
        assert!(requests.try_recv().is_err());
    }

    #[test]
    fn rejects_oversized_requests() {
        let name = unique_name();
        let _requests = serve(&name);
        let raw = connect(&name).unwrap();
        let mut long = br"C:\".to_vec();
        long.resize(MAX_PATH_BYTES + 1, b'a');
        raw.write_message(&long, REQUEST_TIMEOUT).unwrap();
        assert_eq!(raw.read_message(1, RESPONSE_TIMEOUT).unwrap(), b"0");
    }

    #[test]
    fn a_second_server_cannot_take_the_same_name() {
        let name = unique_name();
        let _first = Listener::bind(&name).unwrap();
        assert!(Listener::bind(&name).is_err());
    }

    #[test]
    fn nothing_is_listening_means_no_server() {
        assert!(matches!(
            send_to(&unique_name(), Path::new(r"C:\a.txt")),
            Err(ForwardError::NoServer(_))
        ));
    }

    #[test]
    fn the_pipe_name_carries_the_user_sid_and_the_session() {
        let name = pipe_name().unwrap();
        let sid = current_user_sid().unwrap();
        assert!(sid.starts_with("S-1-"), "{sid}");
        assert!(name.starts_with(r"\\.\pipe\ms-terminal-"), "{name}");
        assert!(name.contains(&sid), "{name}");
        let session = name.rsplit('-').next().unwrap();
        assert!(session.parse::<u32>().is_ok(), "{name}");
    }

    #[test]
    fn the_dacl_names_only_the_current_user() {
        assert_eq!(
            sddl_for("S-1-5-21-1-2-3-1001"),
            "D:P(A;;GA;;;S-1-5-21-1-2-3-1001)"
        );
    }
}
