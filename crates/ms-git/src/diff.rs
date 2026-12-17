//! Patch text for one file.

use std::ffi::OsStr;
use std::ops::Range;
use std::path::Path;

use crate::{GitError, Repo};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiffSide {
    Unstaged,
    Staged,
    Untracked,
}

pub const MAX_PATCH_BYTES: usize = 2 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Patch {
    /// Lossy UTF-8.
    pub text: String,
    pub truncated: bool,
    lossless: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HunkAction {
    Stage,
    Unstage,
    Discard,
}

#[derive(Debug)]
pub struct DiffHunk {
    pub original: Range<usize>,
    pub modified: Range<usize>,
    bytes: Range<usize>,
}

impl Patch {
    /// Only complete, regular-file text patches between the same paths can be
    /// applied in pieces. File operations still go through the changes panel.
    pub fn hunks(&self) -> Vec<DiffHunk> {
        if self.truncated || !self.lossless {
            return Vec::new();
        }
        let Some(header_end) = self.text.find("\n@@ ").map(|offset| offset + 1) else {
            return Vec::new();
        };
        let mut header = self.text[..header_end].lines();
        let valid = header
            .next()
            .is_some_and(|line| line.starts_with("diff --git "))
            && header.next().is_some_and(|line| {
                line.starts_with("index ")
                    && (line.ends_with(" 100644") || line.ends_with(" 100755"))
            })
            && header.next().is_some_and(|line| line.starts_with("--- "))
            && header.next().is_some_and(|line| line.starts_with("+++ "))
            && header.next().is_none();
        if !valid || self.text[header_end..].contains("\ndiff --git ") {
            return Vec::new();
        }

        let mut hunks: Vec<DiffHunk> = Vec::new();
        let mut offset = header_end;
        for line in self.text[header_end..].split_inclusive('\n') {
            if let Some(header) = line.strip_prefix("@@ ") {
                let mut fields = header.split_ascii_whitespace();
                let ranges = fields.next().and_then(|old| {
                    Some((hunk_range(old, '-')?, hunk_range(fields.next()?, '+')?))
                });
                let Some((original, modified)) = ranges else {
                    return Vec::new();
                };
                if let Some(previous) = hunks.last_mut() {
                    previous.bytes.end = offset;
                }
                hunks.push(DiffHunk {
                    original,
                    modified,
                    bytes: offset..self.text.len(),
                });
            }
            offset += line.len();
        }
        hunks
    }
}

fn hunk_range(field: &str, sign: char) -> Option<Range<usize>> {
    let field = field.strip_prefix(sign)?;
    let (start, count) = field.split_once(',').unwrap_or((field, "1"));
    let start: usize = start.parse().ok()?;
    Some(start..start.checked_add(count.parse().ok()?)?)
}

impl Repo {
    pub fn diff(&self, path: &Path, side: DiffSide) -> Result<Patch, GitError> {
        let o = |s: &'static str| OsStr::new(s);
        let mut args: Vec<&OsStr> = Vec::new();
        let ok_codes: &[i32] = match side {
            DiffSide::Unstaged => {
                args.extend([
                    o("--no-optional-locks"),
                    o("diff"),
                    o("--no-color"),
                    o("--no-ext-diff"),
                    o("--no-textconv"),
                ]);
                &[0]
            }
            DiffSide::Staged => {
                args.extend([
                    o("--no-optional-locks"),
                    o("diff"),
                    o("--no-color"),
                    o("--no-ext-diff"),
                    o("--no-textconv"),
                    o("--cached"),
                ]);
                &[0]
            }
            DiffSide::Untracked => {
                args.extend([
                    o("diff"),
                    o("--no-color"),
                    o("--no-ext-diff"),
                    o("--no-textconv"),
                    o("--no-index"),
                    o("--"),
                    o("/dev/null"),
                ]);
                &[0, 1]
            }
        };
        if side != DiffSide::Untracked {
            args.push(o("--"));
        }
        args.push(path.as_os_str());

        args.insert(0, o("--literal-pathspecs"));
        let (out, hit_cap) =
            self.git()
                .run_capped(&self.top, &args, None, None, MAX_PATCH_BYTES, ok_codes)?;
        Ok(make_patch(out.stdout, hit_cap))
    }

    /// Apply the hunk only while the repository still produces the patch the
    /// user saw. Git validates the context again as it applies the one hunk.
    pub fn apply_hunk(
        &self,
        path: &Path,
        shown: &Patch,
        index: usize,
        action: HunkAction,
    ) -> Result<(), GitError> {
        let side = match action {
            HunkAction::Stage | HunkAction::Discard => DiffSide::Unstaged,
            HunkAction::Unstage => DiffSide::Staged,
        };
        let current = self.diff(path, side)?;
        let hunks = current.hunks();
        let Some(hunk) = hunks.get(index).filter(|_| current == *shown) else {
            return Err(GitError::Failed {
                code: None,
                stderr: "This change is out of date. Review the latest diff and try again.".into(),
            });
        };
        let mut patch = current.text[..hunks[0].bytes.start].to_owned();
        patch.push_str(&current.text[hunk.bytes.clone()]);
        let flags: &[&str] = match action {
            HunkAction::Stage => &["--cached"],
            HunkAction::Unstage => &["--cached", "--reverse"],
            HunkAction::Discard => &["--reverse"],
        };
        let args = ["apply", "--whitespace=nowarn"]
            .into_iter()
            .chain(flags.iter().copied())
            .chain(["-"])
            .map(OsStr::new)
            .collect::<Vec<_>>();
        self.git()
            .run(&self.top, &args, Some(patch.as_bytes()), None)
            .map(drop)
    }
}

/// Cuts at the last `\n` within the cap. `bytes` may hold more than the cap.
fn make_patch(mut bytes: Vec<u8>, hit_cap: bool) -> Patch {
    let mut truncated = hit_cap || bytes.len() > MAX_PATCH_BYTES;
    if truncated {
        bytes.truncate(MAX_PATCH_BYTES);
        let keep = bytes.iter().rposition(|&b| b == b'\n').map_or(0, |i| i + 1);
        bytes.truncate(keep);
    }
    let text = String::from_utf8_lossy(&bytes);
    let lossless = matches!(&text, std::borrow::Cow::Borrowed(_));
    let mut text = text.into_owned();
    if text.len() > MAX_PATCH_BYTES {
        // Invalid bytes expanded to U+FFFD; cut again on a line boundary.
        let keep = text.as_bytes()[..MAX_PATCH_BYTES]
            .iter()
            .rposition(|&b| b == b'\n')
            .map_or(0, |i| i + 1);
        text.truncate(keep);
        truncated = true;
    }
    Patch {
        text,
        truncated,
        lossless,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_patch_is_untouched() {
        let p = make_patch(b"a\nb\n".to_vec(), false);
        assert_eq!(
            p,
            Patch {
                text: "a\nb\n".into(),
                truncated: false,
                lossless: true,
            }
        );
    }

    #[test]
    fn long_patch_is_cut_at_last_newline() {
        let mut bytes = vec![b'x'; MAX_PATCH_BYTES - 5];
        bytes.push(b'\n');
        bytes.extend(std::iter::repeat_n(b'y', 100));
        let p = make_patch(bytes, true);
        assert!(p.truncated);
        assert_eq!(p.text.len(), MAX_PATCH_BYTES - 4);
        assert!(p.text.ends_with('\n'));
    }

    #[test]
    fn expanded_invalid_bytes_stay_under_cap() {
        let mut bytes = Vec::new();
        while bytes.len() < MAX_PATCH_BYTES - 10 {
            bytes.extend_from_slice(b"\xff\xff\xff\n");
        }
        let p = make_patch(bytes, false);
        assert!(p.text.len() <= MAX_PATCH_BYTES);
        assert!(p.text.ends_with('\n'));
    }
}
