//! Pure bookkeeping for one open file: what was last on disk and how to write
//! the buffer back.

use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::PathBuf;

use ms_files::{DiskState, LineEnding, to_disk_text};

pub fn hash_text(text: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    text.hash(&mut hasher);
    hasher.finish()
}

#[derive(Debug, Clone)]
pub struct BufferMeta {
    pub path: PathBuf,
    pub line_ending: LineEnding,
    /// Recorded from the load; read by Task 6's reload.
    #[allow(dead_code)]
    pub trailing_newline: bool,
    pub disk: DiskState,
    pub saved_hash: u64,
}

impl BufferMeta {
    /// `text` is the buffer as loaded (and so as last saved).
    pub fn new(
        path: PathBuf,
        line_ending: LineEnding,
        trailing_newline: bool,
        disk: DiskState,
        text: &str,
    ) -> Self {
        Self {
            path,
            line_ending,
            trailing_newline,
            disk,
            saved_hash: hash_text(text),
        }
    }

    /// True when `current_text` differs from what was last saved. Undoing back
    /// to the saved text is therefore clean again.
    pub fn is_dirty(&self, current_text: &str) -> bool {
        hash_text(current_text) != self.saved_hash
    }

    pub fn mark_saved(&mut self, text: &str, disk: DiskState) {
        self.saved_hash = hash_text(text);
        self.disk = disk;
    }

    /// The buffer text as written to disk: as-is (the editor never adds or
    /// removes a final newline), with `\n` converted to the file's line ending.
    pub fn disk_text(&self, text: &str) -> String {
        to_disk_text(text, self.line_ending)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn disk(len: u64) -> DiskState {
        DiskState { mtime: None, len }
    }

    fn meta(le: LineEnding, text: &str) -> BufferMeta {
        BufferMeta::new(
            PathBuf::from("/tmp/a.txt"),
            le,
            text.ends_with('\n'),
            disk(text.len() as u64),
            text,
        )
    }

    #[test]
    fn fresh_buffer_is_clean() {
        assert!(!meta(LineEnding::Lf, "a\n").is_dirty("a\n"));
    }

    #[test]
    fn edit_makes_dirty_and_undo_cleans() {
        let m = meta(LineEnding::Lf, "a\n");
        assert!(m.is_dirty("ab\n"));
        assert!(!m.is_dirty("a\n"));
    }

    #[test]
    fn mark_saved_resets() {
        let mut m = meta(LineEnding::Lf, "a\n");
        m.mark_saved("ab\n", disk(3));
        assert!(!m.is_dirty("ab\n"));
        assert!(m.is_dirty("a\n"));
        assert_eq!(m.disk, disk(3));
    }

    #[test]
    fn disk_text_applies_crlf() {
        let m = meta(LineEnding::CrLf, "a\r\n");
        assert_eq!(m.disk_text("a\nb\n"), "a\r\nb\r\n");
    }

    #[test]
    fn disk_text_never_adds_or_removes_a_final_newline() {
        let lf = meta(LineEnding::Lf, "a");
        assert_eq!(lf.disk_text("a\nb"), "a\nb");
        let crlf = meta(LineEnding::CrLf, "a");
        assert_eq!(crlf.disk_text("a\nb"), "a\r\nb");
        assert_eq!(lf.disk_text("a\n"), "a\n");
    }
}
