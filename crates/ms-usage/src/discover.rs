//! Directory walk shared by the providers that read `*.jsonl` session logs.

use std::io;
use std::path::{Path, PathBuf};

/// Claude's `<slug>/<session>/subagents/<agent>.jsonl` and Codex's `YYYY/MM/DD/<file>`
/// both fit in four levels, counting the root as level 1.
const MAX_DEPTH: usize = 4;

pub(crate) fn discover(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) -> io::Result<()> {
    for entry in std::fs::read_dir(dir)? {
        let Ok(entry) = entry else { continue };
        let path = entry.path();
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if kind.is_dir() {
            if depth < MAX_DEPTH {
                // A subdirectory that vanished or is unreadable is not fatal.
                let _ = discover(&path, depth + 1, out);
            }
        } else if kind.is_file() && path.extension().is_some_and(|e| e == "jsonl") {
            out.push(path);
        }
    }
    Ok(())
}
