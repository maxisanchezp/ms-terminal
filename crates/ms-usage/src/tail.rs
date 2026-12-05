//! Incremental reader for append-only line files.

use std::fs::File;
use std::io::{self, BufRead, BufReader, Seek, SeekFrom};
use std::os::unix::fs::MetadataExt;
use std::path::Path;

/// Where the last call stopped, and which file it was reading.
#[derive(Default)]
pub struct TailState {
    /// Byte offset of the first unconsumed byte.
    offset: u64,
    /// `(dev, ino)` of the file the offset belongs to; `None` before the first read.
    identity: Option<(u64, u64)>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum TailOutcome {
    Unchanged,
    Appended,
    /// The file shrank or was replaced: nothing was delivered and the offset is 0.
    /// Discard what was derived from this file and call again.
    Reset,
}

/// Delivers each complete line appended since the last call (without its `\n`).
/// A trailing partial line stays unconsumed until its `\n` arrives.
pub fn read_appended(
    path: &Path,
    state: &mut TailState,
    on_line: &mut dyn FnMut(&[u8]),
) -> io::Result<TailOutcome> {
    let file = File::open(path)?;
    let meta = file.metadata()?;
    let identity = (meta.dev(), meta.ino());
    let replaced = state.identity.is_some_and(|known| known != identity);
    state.identity = Some(identity);
    if replaced || meta.len() < state.offset {
        state.offset = 0;
        return Ok(TailOutcome::Reset);
    }
    if meta.len() == state.offset {
        return Ok(TailOutcome::Unchanged);
    }

    let mut reader = BufReader::new(file);
    reader.seek(SeekFrom::Start(state.offset))?;
    let mut buf = Vec::new();
    let mut delivered = false;
    loop {
        buf.clear();
        if reader.read_until(b'\n', &mut buf)? == 0 {
            break;
        }
        if buf.last() != Some(&b'\n') {
            break;
        }
        state.offset += buf.len() as u64;
        buf.pop();
        on_line(&buf);
        delivered = true;
    }
    Ok(if delivered {
        TailOutcome::Appended
    } else {
        TailOutcome::Unchanged
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::{self, OpenOptions};
    use std::io::Write;

    fn collect(path: &Path, state: &mut TailState) -> (TailOutcome, Vec<String>) {
        let mut lines = Vec::new();
        let outcome = read_appended(path, state, &mut |l| {
            lines.push(String::from_utf8_lossy(l).into_owned())
        })
        .unwrap();
        (outcome, lines)
    }

    fn append(path: &Path, text: &str) {
        let mut f = OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .unwrap();
        f.write_all(text.as_bytes()).unwrap();
    }

    #[test]
    fn delivers_complete_lines_and_keeps_partial() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.jsonl");
        let mut state = TailState::default();
        append(&path, "a\nb");
        let (outcome, lines) = collect(&path, &mut state);
        assert_eq!(outcome, TailOutcome::Appended);
        assert_eq!(lines, ["a"]);
        append(&path, "c\n");
        let (outcome, lines) = collect(&path, &mut state);
        assert_eq!(outcome, TailOutcome::Appended);
        assert_eq!(lines, ["bc"]);
    }

    #[test]
    fn unchanged_when_nothing_appended() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.jsonl");
        let mut state = TailState::default();
        append(&path, "a\n");
        collect(&path, &mut state);
        let (outcome, lines) = collect(&path, &mut state);
        assert_eq!(outcome, TailOutcome::Unchanged);
        assert!(lines.is_empty());
    }

    #[test]
    fn reset_when_truncated() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.jsonl");
        let mut state = TailState::default();
        append(&path, "aaaa\nbbbb\n");
        collect(&path, &mut state);
        fs::write(&path, "c\n").unwrap();
        let (outcome, lines) = collect(&path, &mut state);
        assert_eq!(outcome, TailOutcome::Reset);
        assert!(lines.is_empty());
        let (outcome, lines) = collect(&path, &mut state);
        assert_eq!(outcome, TailOutcome::Appended);
        assert_eq!(lines, ["c"]);
    }

    #[test]
    fn reset_when_replaced_by_rename() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.jsonl");
        let other = dir.path().join("b.jsonl");
        let mut state = TailState::default();
        append(&path, "a\n");
        collect(&path, &mut state);
        // Same size or larger, but a different inode.
        fs::write(&other, "x\ny\n").unwrap();
        fs::rename(&other, &path).unwrap();
        let (outcome, lines) = collect(&path, &mut state);
        assert_eq!(outcome, TailOutcome::Reset);
        assert!(lines.is_empty());
        let (_, lines) = collect(&path, &mut state);
        assert_eq!(lines, ["x", "y"]);
    }
}
