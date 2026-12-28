//! The read-only subset of SFTP v3 used by the remote directory browser.

use std::io;

use smol::io::{AsyncReadExt as _, AsyncWriteExt as _};
use smol::process::{ChildStdin, ChildStdout};

use super::RemotePath;

const INIT: u8 = 1;
const VERSION: u8 = 2;
const CLOSE: u8 = 4;
const OPEN_DIR: u8 = 11;
const READ_DIR: u8 = 12;
const REAL_PATH: u8 = 16;
const STATUS: u8 = 101;
const HANDLE: u8 = 102;
const NAME: u8 = 104;
const EOF: u32 = 1;

const MAX_PACKET: usize = 256 * 1024;
const MAX_PATH: usize = 16 * 1024;
const MAX_ENTRIES: usize = 2_000;

pub(super) struct Entry {
    pub name: Vec<u8>,
    pub directory: bool,
}

pub(super) struct Listing {
    pub directory: RemotePath,
    pub entries: Vec<Entry>,
    pub truncated: bool,
}

/// One SFTP channel; it can list any number of directories.
pub(super) struct Session {
    input: ChildStdin,
    output: ChildStdout,
    request_id: u32,
}

impl Session {
    pub(super) async fn open(input: ChildStdin, output: ChildStdout) -> io::Result<Self> {
        let mut sftp = Self {
            input,
            output,
            request_id: 0,
        };
        sftp.send(INIT, 3, &[]).await?;
        let version = sftp.receive().await?;
        let (kind, mut data) = header(&version)?;
        if kind != VERSION || number(&mut data)? != 3 {
            return Err(invalid());
        }
        Ok(sftp)
    }

    /// The home directory when `directory` is `None`.
    pub(super) async fn list(&mut self, directory: Option<&RemotePath>) -> io::Result<Listing> {
        list(self, directory.map_or(b".", RemotePath::as_bytes)).await
    }
}

async fn list(sftp: &mut Session, directory: &[u8]) -> io::Result<Listing> {
    let response = sftp.request(REAL_PATH, directory).await?;
    let mut data = expect(&response, NAME)?;
    if number(&mut data)? != 1 {
        return Err(invalid());
    }
    let path = string(&mut data)?;
    if path.len() > MAX_PATH {
        return Err(invalid());
    }
    let directory = RemotePath::new(path.to_vec()).ok_or_else(invalid)?;

    let response = sftp.request(OPEN_DIR, path).await?;
    let handle = string(&mut expect(&response, HANDLE)?)?;
    let mut entries = Vec::new();
    let truncated = loop {
        let response = sftp.request(READ_DIR, handle).await?;
        let (kind, mut data) = header(&response)?;
        if kind == STATUS && number(&mut data)? == EOF {
            break false;
        }
        let mut data = expect(&response, NAME)?;
        for _ in 0..number(&mut data)? {
            let filename = string(&mut data)?;
            string(&mut data)?; // longname, formatted by the server for display
            let permissions = permissions(&mut data)?;
            if filename.is_empty()
                || filename.len() > MAX_PATH
                || filename.contains(&b'/')
                || filename.contains(&0)
            {
                return Err(invalid());
            }
            if filename == b"." || filename == b".." {
                continue;
            }
            entries.push(Entry {
                name: filename.to_vec(),
                directory: permissions & 0o170000 == 0o040000,
            });
        }
        if entries.len() > MAX_ENTRIES {
            entries.truncate(MAX_ENTRIES);
            break true;
        }
    };
    sftp.request(CLOSE, handle).await?;
    entries.sort_unstable_by(|a, b| b.directory.cmp(&a.directory).then(a.name.cmp(&b.name)));
    Ok(Listing {
        directory,
        entries,
        truncated,
    })
}

impl Session {
    async fn send(&mut self, kind: u8, id: u32, data: &[u8]) -> io::Result<()> {
        let mut packet = Vec::with_capacity(9 + data.len());
        packet.extend_from_slice(&(5 + data.len() as u32).to_be_bytes());
        packet.push(kind);
        packet.extend_from_slice(&id.to_be_bytes());
        packet.extend_from_slice(data);
        self.input.write_all(&packet).await?;
        self.input.flush().await
    }

    async fn receive(&mut self) -> io::Result<Vec<u8>> {
        let mut length = [0; 4];
        self.output.read_exact(&mut length).await?;
        let length = u32::from_be_bytes(length) as usize;
        if !(5..=MAX_PACKET).contains(&length) {
            return Err(invalid());
        }
        let mut packet = vec![0; length];
        self.output.read_exact(&mut packet).await?;
        Ok(packet)
    }

    async fn request(&mut self, kind: u8, value: &[u8]) -> io::Result<Vec<u8>> {
        if value.len() > MAX_PACKET - 9 {
            return Err(invalid());
        }
        self.request_id = self.request_id.wrapping_add(1);
        let mut payload = Vec::with_capacity(4 + value.len());
        payload.extend_from_slice(&(value.len() as u32).to_be_bytes());
        payload.extend_from_slice(value);
        self.send(kind, self.request_id, &payload).await?;
        let mut response = self.receive().await?;
        if response[1..5] != self.request_id.to_be_bytes() {
            return Err(invalid());
        }
        response.drain(1..5);
        Ok(response)
    }
}

fn header(packet: &[u8]) -> io::Result<(u8, &[u8])> {
    packet
        .split_first()
        .map(|(&kind, data)| (kind, data))
        .ok_or_else(invalid)
}

fn expect(packet: &[u8], expected: u8) -> io::Result<&[u8]> {
    let (kind, mut data) = header(packet)?;
    if kind == expected {
        return Ok(data);
    }
    if kind == STATUS {
        return Err(match number(&mut data)? {
            2 => io::Error::from(io::ErrorKind::NotFound),
            3 => io::Error::from(io::ErrorKind::PermissionDenied),
            code => io::Error::other(format!("SFTP server error ({code})")),
        });
    }
    Err(invalid())
}

fn take<'a>(data: &mut &'a [u8], bytes: usize) -> io::Result<&'a [u8]> {
    let (value, rest) = data.split_at_checked(bytes).ok_or_else(invalid)?;
    *data = rest;
    Ok(value)
}

fn number(data: &mut &[u8]) -> io::Result<u32> {
    Ok(u32::from_be_bytes(take(data, 4)?.try_into().unwrap()))
}

fn string<'a>(data: &mut &'a [u8]) -> io::Result<&'a [u8]> {
    let length = number(data)? as usize;
    take(data, length)
}

fn permissions(data: &mut &[u8]) -> io::Result<u32> {
    let flags = number(data)?;
    if flags & 1 != 0 {
        take(data, 8)?; // size
    }
    if flags & 2 != 0 {
        take(data, 8)?; // uid and gid
    }
    let permissions = if flags & 4 != 0 { number(data)? } else { 0 };
    if flags & 8 != 0 {
        take(data, 8)?; // access and modification times
    }
    if flags & 0x8000_0000 != 0 {
        for _ in 0..number(data)? {
            string(data)?;
            string(data)?;
        }
    }
    Ok(permissions)
}

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "Invalid SFTP response")
}
