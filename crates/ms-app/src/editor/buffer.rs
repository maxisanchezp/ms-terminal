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
    pub trailing_newline: bool,
    /// Metadata of the file when it was last loaded or saved.
    pub disk: DiskState,
    /// Hash of the file's bytes then (`None` when it was not hashed). With
    /// `disk` this is "what we last knew to be on disk".
    pub disk_hash: Option<u64>,
    /// Hash of the buffer text that matches the disk.
    pub saved_hash: u64,
}

impl BufferMeta {
    /// `text` is the buffer as loaded (and so as last saved).
    pub fn new(
        path: PathBuf,
        line_ending: LineEnding,
        trailing_newline: bool,
        disk: DiskState,
        disk_hash: Option<u64>,
        text: &str,
    ) -> Self {
        Self {
            path,
            line_ending,
            trailing_newline,
            disk,
            disk_hash,
            saved_hash: hash_text(text),
        }
    }

    /// True when `current_text` differs from what was last saved. Undoing back
    /// to the saved text is therefore clean again.
    pub fn is_dirty(&self, current_text: &str) -> bool {
        hash_text(current_text) != self.saved_hash
    }

    pub fn mark_saved(&mut self, text: &str, disk: DiskState, disk_hash: Option<u64>) {
        self.saved_hash = hash_text(text);
        self.disk = disk;
        self.disk_hash = disk_hash;
    }

    /// Accept what is on disk as the known state without touching the buffer
    /// ("Keep mine", or a `touch` that changed nothing).
    pub fn adopt_disk(&mut self, disk: DiskState, disk_hash: Option<u64>) {
        self.disk = disk;
        self.disk_hash = disk_hash;
    }

    /// The buffer now holds exactly `text` as loaded from disk.
    pub fn replace_loaded(
        &mut self,
        line_ending: LineEnding,
        trailing_newline: bool,
        disk: DiskState,
        disk_hash: Option<u64>,
        text: &str,
    ) {
        self.line_ending = line_ending;
        self.trailing_newline = trailing_newline;
        self.mark_saved(text, disk, disk_hash);
    }

    /// The buffer text as written to disk: as-is (the editor never adds or
    /// removes a final newline), with `\n` converted to the file's line ending.
    pub fn disk_text(&self, text: &str) -> String {
        to_disk_text(text, self.line_ending)
    }
}

/// `(line, column)` of byte `offset` in `text`, both 0-based, the column
/// counted in chars. An offset past the end or inside a char is clamped.
pub fn line_col(text: &str, offset: usize) -> (usize, usize) {
    let mut end = offset.min(text.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    let before = &text[..end];
    let line = before.matches('\n').count();
    let line_start = before.rfind('\n').map_or(0, |i| i + 1);
    (line, before[line_start..].chars().count())
}

/// Byte offset of `(line, column)` in `text`, clamped: a line past the end
/// gives the end of the text, a column past the end of its line gives the line end.
pub fn offset_at(text: &str, line: usize, col: usize) -> usize {
    let mut start = 0;
    for _ in 0..line {
        match text[start..].find('\n') {
            Some(i) => start += i + 1,
            None => return text.len(),
        }
    }
    let line_text = &text[start..];
    let line_len = line_text.find('\n').unwrap_or(line_text.len());
    let within = line_text[..line_len]
        .char_indices()
        .nth(col)
        .map_or(line_len, |(i, _)| i);
    start + within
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
            Some(1),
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
        m.mark_saved("ab\n", disk(3), Some(2));
        assert!(!m.is_dirty("ab\n"));
        assert!(m.is_dirty("a\n"));
        assert_eq!(m.disk, disk(3));
        assert_eq!(m.disk_hash, Some(2));
    }

    #[test]
    fn adopt_disk_keeps_buffer_dirty() {
        let mut m = meta(LineEnding::Lf, "a\n");
        m.adopt_disk(disk(9), Some(7));
        assert!(m.is_dirty("changed\n"));
        assert_eq!((m.disk, m.disk_hash), (disk(9), Some(7)));
    }

    #[test]
    fn replace_loaded_is_clean_and_updates_endings() {
        let mut m = meta(LineEnding::Lf, "a\n");
        m.replace_loaded(LineEnding::CrLf, false, disk(5), Some(3), "x\ny");
        assert!(!m.is_dirty("x\ny"));
        assert_eq!(m.line_ending, LineEnding::CrLf);
        assert!(!m.trailing_newline);
        assert_eq!(m.disk_text("x\ny"), "x\r\ny");
    }

    #[test]
    fn line_col_counts_chars_per_line() {
        let t = "ab\ncdé\nf";
        assert_eq!(line_col(t, 0), (0, 0));
        assert_eq!(line_col(t, 2), (0, 2));
        assert_eq!(line_col(t, 3), (1, 0));
        assert_eq!(line_col(t, 7), (1, 3)); // after é (2 bytes)
        assert_eq!(line_col(t, t.len()), (2, 1));
    }

    #[test]
    fn line_col_clamps_past_end_and_inside_a_char() {
        assert_eq!(line_col("ab", 99), (0, 2));
        assert_eq!(line_col("é", 1), (0, 0));
    }

    #[test]
    fn offset_at_inverts_line_col() {
        let t = "ab\ncdé\nf";
        for off in [0, 1, 2, 3, 5, 7, 8, 9] {
            let (l, c) = line_col(t, off);
            assert_eq!(offset_at(t, l, c), off, "offset {off}");
        }
    }

    #[test]
    fn offset_at_clamps_column_to_line_end() {
        assert_eq!(offset_at("ab\ncd", 0, 99), 2);
        assert_eq!(offset_at("ab\ncd", 1, 99), 5);
    }

    #[test]
    fn offset_at_clamps_line_to_end_of_text() {
        assert_eq!(offset_at("ab\ncd", 9, 0), 5);
        assert_eq!(offset_at("", 3, 3), 0);
    }

    #[test]
    fn reload_keeps_caret_line_when_text_shrinks() {
        // Caret on line 2, col 1 of the old text; the new text has 2 lines.
        let old = "a\nb\ncd";
        let (l, c) = line_col(old, 5);
        assert_eq!((l, c), (2, 1));
        assert_eq!(offset_at("a\nb", l, c), 3);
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
