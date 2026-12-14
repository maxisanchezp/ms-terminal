use crate::disk::{DiskState, hash_bytes};
use std::fs::{File, Metadata, OpenOptions};
use std::io::{self, Read};
use std::path::Path;

/// Files larger than this open as a read-only notice.
pub const MAX_EDIT_BYTES: u64 = 4 * 1024 * 1024;

/// How many leading bytes are scanned for a NUL byte.
const BINARY_SNIFF_BYTES: usize = 8192;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineEnding {
    Lf,
    CrLf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Loaded {
    Text {
        /// Content with `\r\n` normalised to `\n`.
        text: String,
        line_ending: LineEnding,
        trailing_newline: bool,
    },
    Binary,
    TooLarge {
        bytes: u64,
    },
    NotUtf8,
}

/// Classify raw file bytes. Pure: no I/O.
pub fn classify(bytes: &[u8]) -> Loaded {
    let head = &bytes[..bytes.len().min(BINARY_SNIFF_BYTES)];
    if head.contains(&0) {
        return Loaded::Binary;
    }
    let Ok(raw) = std::str::from_utf8(bytes) else {
        return Loaded::NotUtf8;
    };
    let lf_total = bytes.iter().filter(|&&b| b == b'\n').count();
    let crlf = raw.matches("\r\n").count();
    let crlf_style = lf_total > 0 && crlf * 2 >= lf_total;
    Loaded::Text {
        text: raw.replace("\r\n", "\n"),
        line_ending: if crlf_style {
            LineEnding::CrLf
        } else {
            LineEnding::Lf
        },
        trailing_newline: bytes.ends_with(b"\n"),
    }
}

/// Load `path`, checking the size before reading the content. Non-regular
/// files (FIFOs, devices, directories) are rejected before any open.
pub fn load_file(path: &Path) -> std::io::Result<(Loaded, DiskState)> {
    load_file_hashed(path).map(|(loaded, state, _)| (loaded, state))
}

/// Like [`load_file`], also returning the hash of the raw bytes read (`None`
/// when the file was too large to read).
pub fn load_file_hashed(path: &Path) -> std::io::Result<(Loaded, DiskState, Option<u64>)> {
    let state = regular_state(&std::fs::metadata(path)?)?;
    if state.len > MAX_EDIT_BYTES {
        return Ok((Loaded::TooLarge { bytes: state.len }, state, None));
    }
    let (file, state) = open_regular(path)?;
    match read_capped(file, MAX_EDIT_BYTES)? {
        None => Ok((
            Loaded::TooLarge {
                bytes: state.len.max(MAX_EDIT_BYTES + 1),
            },
            state,
            None,
        )),
        Some(bytes) => Ok((classify(&bytes), state, Some(hash_bytes(&bytes)))),
    }
}

/// What is on disk right now: its metadata and, for files small enough to
/// edit, the hash of its bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Observed {
    pub state: DiskState,
    pub hash: Option<u64>,
}

/// Stat and hash `path`. `Ok(None)` when it does not exist. A file that
/// cannot be read still yields its metadata (hash `None`).
pub fn observe(path: &Path) -> std::io::Result<Option<Observed>> {
    let metadata = match std::fs::metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let state = regular_state(&metadata)?;
    if state.len > MAX_EDIT_BYTES {
        return Ok(Some(Observed { state, hash: None }));
    }
    let (file, state) = match open_regular(path) {
        Ok(opened) => opened,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
            return Ok(Some(Observed { state, hash: None }));
        }
        Err(e) => return Err(e),
    };
    let hash = read_capped(file, MAX_EDIT_BYTES)
        .ok()
        .flatten()
        .map(|bytes| hash_bytes(&bytes));
    Ok(Some(Observed { state, hash }))
}

fn regular_state(metadata: &Metadata) -> io::Result<DiskState> {
    if !metadata.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "not a regular file",
        ));
    }
    Ok(DiskState::from_metadata(metadata))
}

fn open_regular(path: &Path) -> io::Result<(File, DiskState)> {
    // The entry may have changed since the early size/type check.
    let mut options = OpenOptions::new();
    options.read(true);
    // O_NONBLOCK | O_NOCTTY: opening a FIFO or terminal must not block. Windows
    // has no FIFOs in the file system, so it needs no equivalent.
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::custom_flags(
        &mut options,
        libc::O_NONBLOCK | libc::O_NOCTTY,
    );
    let file = options.open(path)?;
    let state = regular_state(&file.metadata()?)?;
    Ok((file, state))
}

/// Read a bounded prefix of a regular file and report its full size.
pub fn read_file_prefix(path: &Path, limit: u64) -> io::Result<(Vec<u8>, u64)> {
    let (file, state) = open_regular(path)?;
    let mut bytes = Vec::new();
    file.take(limit).read_to_end(&mut bytes)?;
    Ok((bytes, state.len))
}

/// Read at most `limit + 1` bytes of the already validated file.
fn read_capped(file: File, limit: u64) -> io::Result<Option<Vec<u8>>> {
    let mut bytes = Vec::new();
    file.take(limit + 1).read_to_end(&mut bytes)?;
    Ok((bytes.len() as u64 <= limit).then_some(bytes))
}

/// Convert editor text (`\n` only) back to the on-disk line ending. Never
/// adds or removes a final newline.
pub fn to_disk_text(text: &str, le: LineEnding) -> String {
    match le {
        LineEnding::Lf => text.to_owned(),
        LineEnding::CrLf => text.replace('\n', "\r\n"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nul_in_head_is_binary() {
        assert_eq!(classify(b"ab\0cd"), Loaded::Binary);
    }

    #[test]
    fn nul_after_head_is_not_binary() {
        let mut b = vec![b'a'; BINARY_SNIFF_BYTES];
        b.push(0);
        assert!(matches!(classify(&b), Loaded::Text { .. }));
    }

    #[test]
    fn invalid_utf8_is_not_utf8() {
        assert_eq!(classify(&[0xff, 0xfe, b'a']), Loaded::NotUtf8);
    }

    #[test]
    fn crlf_detected_and_normalised() {
        let Loaded::Text {
            text,
            line_ending,
            trailing_newline,
        } = classify(b"a\r\nb\r\n")
        else {
            panic!()
        };
        assert_eq!(
            (text.as_str(), line_ending, trailing_newline),
            ("a\nb\n", LineEnding::CrLf, true)
        );
    }

    #[test]
    fn no_newlines_is_lf() {
        let Loaded::Text {
            line_ending,
            trailing_newline,
            ..
        } = classify(b"abc")
        else {
            panic!()
        };
        assert_eq!((line_ending, trailing_newline), (LineEnding::Lf, false));
    }

    #[test]
    fn half_crlf_counts_as_crlf_but_less_does_not() {
        let Loaded::Text { line_ending, .. } = classify(b"a\r\nb\n") else {
            panic!()
        };
        assert_eq!(line_ending, LineEnding::CrLf);
        let Loaded::Text { line_ending, .. } = classify(b"a\r\nb\nc\nd\n") else {
            panic!()
        };
        assert_eq!(line_ending, LineEnding::Lf);
    }

    #[test]
    fn lone_cr_is_kept() {
        let Loaded::Text { text, .. } = classify(b"a\rb\r\nc") else {
            panic!()
        };
        assert_eq!(text, "a\rb\nc");
    }

    #[test]
    fn no_trailing_newline_kept() {
        let Loaded::Text {
            text,
            trailing_newline,
            ..
        } = classify(b"a\nb")
        else {
            panic!()
        };
        assert!(!trailing_newline);
        assert_eq!(to_disk_text(&text, LineEnding::Lf), "a\nb");
    }

    #[test]
    fn crlf_round_trip() {
        assert_eq!(to_disk_text("a\nb\n", LineEnding::CrLf), "a\r\nb\r\n");
        assert_eq!(to_disk_text("a\nb", LineEnding::CrLf), "a\r\nb");
    }

    #[test]
    fn too_large_is_not_read() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("big");
        let f = std::fs::File::create(&p).unwrap();
        f.set_len(MAX_EDIT_BYTES + 1).unwrap();
        let (loaded, state) = load_file(&p).unwrap();
        assert_eq!(
            loaded,
            Loaded::TooLarge {
                bytes: MAX_EDIT_BYTES + 1
            }
        );
        assert_eq!(state.len, MAX_EDIT_BYTES + 1);
    }

    #[test]
    fn load_file_reads_text_and_state() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("a.txt");
        std::fs::write(&p, "hi\n").unwrap();
        let (loaded, state) = load_file(&p).unwrap();
        assert!(matches!(loaded, Loaded::Text { ref text, .. } if text == "hi\n"));
        assert_eq!(state.len, 3);
    }

    #[cfg(unix)]
    #[test]
    fn fifo_is_rejected_without_blocking() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("pipe");
        let status = std::process::Command::new("mkfifo")
            .arg(&p)
            .status()
            .unwrap();
        assert!(status.success());
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let initial = load_file(&p).unwrap_err();
            let opened = open_regular(&p).unwrap_err();
            let _ = tx.send((initial, opened));
        });
        let res = rx
            .recv_timeout(std::time::Duration::from_secs(2))
            .expect("load_file blocked on a FIFO");
        for err in [res.0, res.1] {
            assert_eq!(err.kind(), std::io::ErrorKind::InvalidInput);
            assert_eq!(err.to_string(), "not a regular file");
        }
    }

    #[test]
    fn directory_is_rejected() {
        let d = tempfile::tempdir().unwrap();
        let err = load_file(d.path()).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidInput);
    }

    #[test]
    fn read_is_capped_when_file_grows_after_stat() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("grew");
        std::fs::write(&p, b"abcdefgh").unwrap();
        // read_capped is what load_file uses after the stat.
        assert_eq!(read_capped(File::open(&p).unwrap(), 3).unwrap(), None);
        assert_eq!(
            read_capped(File::open(&p).unwrap(), 8).unwrap(),
            Some(b"abcdefgh".to_vec())
        );
    }

    #[test]
    fn load_missing_file_errors() {
        let d = tempfile::tempdir().unwrap();
        assert!(load_file(&d.path().join("nope")).is_err());
    }

    #[test]
    fn hashed_load_returns_hash_of_raw_bytes() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("a.txt");
        std::fs::write(&p, "a\r\nb\r\n").unwrap();
        let (_, _, hash) = load_file_hashed(&p).unwrap();
        assert_eq!(hash, Some(hash_bytes(b"a\r\nb\r\n")));
    }

    #[test]
    fn hashed_load_of_too_large_has_no_hash() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("big");
        std::fs::File::create(&p)
            .unwrap()
            .set_len(MAX_EDIT_BYTES + 1)
            .unwrap();
        assert_eq!(load_file_hashed(&p).unwrap().2, None);
    }

    #[test]
    fn observe_missing_is_none() {
        let d = tempfile::tempdir().unwrap();
        assert_eq!(observe(&d.path().join("nope")).unwrap(), None);
    }

    #[test]
    fn observe_same_len_rewrite_changes_hash() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("a");
        std::fs::write(&p, "abc").unwrap();
        let one = observe(&p).unwrap().unwrap();
        std::fs::write(&p, "abd").unwrap();
        let two = observe(&p).unwrap().unwrap();
        assert_eq!(one.state.len, two.state.len);
        assert_ne!(one.hash, two.hash);
    }

    #[test]
    fn observe_rejects_directory() {
        let d = tempfile::tempdir().unwrap();
        assert!(observe(d.path()).is_err());
    }
}
