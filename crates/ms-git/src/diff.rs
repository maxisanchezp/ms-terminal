//! Patch text for one file.

use std::ffi::OsStr;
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

        let (out, hit_cap) =
            self.git()
                .run_capped(&self.top, &args, None, None, MAX_PATCH_BYTES, ok_codes)?;
        Ok(make_patch(out.stdout, hit_cap))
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
    let mut text = String::from_utf8_lossy(&bytes).into_owned();
    if text.len() > MAX_PATCH_BYTES {
        // Invalid bytes expanded to U+FFFD; cut again on a line boundary.
        let keep = text.as_bytes()[..MAX_PATCH_BYTES]
            .iter()
            .rposition(|&b| b == b'\n')
            .map_or(0, |i| i + 1);
        text.truncate(keep);
        truncated = true;
    }
    Patch { text, truncated }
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
                truncated: false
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
