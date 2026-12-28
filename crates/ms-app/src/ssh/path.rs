//! Paths on the server. They are POSIX whatever this system is, and need not
//! be valid Unicode.

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RemotePath(Vec<u8>);

impl RemotePath {
    /// An absolute path without NUL bytes, or `None`.
    pub(crate) fn new(mut bytes: Vec<u8>) -> Option<Self> {
        if !bytes.starts_with(b"/") || bytes.contains(&0) {
            return None;
        }
        while bytes.len() > 1 && bytes.ends_with(b"/") {
            bytes.pop();
        }
        Some(Self(bytes))
    }

    pub(crate) fn as_bytes(&self) -> &[u8] {
        &self.0
    }

    pub(crate) fn parent(&self) -> Option<Self> {
        let slash = self.0.iter().rposition(|&b| b == b'/')?;
        (self.0.len() > 1).then(|| Self(self.0[..slash.max(1)].to_vec()))
    }

    /// `name` is one entry of this directory.
    pub(crate) fn join(&self, name: &[u8]) -> Self {
        let mut bytes = self.0.clone();
        if !bytes.ends_with(b"/") {
            bytes.push(b'/');
        }
        bytes.extend_from_slice(name);
        Self(bytes)
    }

    pub(crate) fn file_name(&self) -> Option<&[u8]> {
        self.0
            .rsplit(|&b| b == b'/')
            .next()
            .filter(|name| !name.is_empty())
    }
}

/// `bytes` as text safe to show.
pub(super) fn display(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes)
        .chars()
        .map(|c| if c.is_control() { '\u{fffd}' } else { c })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;

    fn path(text: &str) -> RemotePath {
        RemotePath::new(text.into()).unwrap()
    }

    #[test]
    fn walks_posix_paths() {
        assert_eq!(path("/home/ana/").as_bytes(), b"/home/ana");
        assert_eq!(path("/home/ana").parent(), Some(path("/home")));
        assert_eq!(path("/home").parent(), Some(path("/")));
        assert_eq!(path("/").parent(), None);
        assert_eq!(path("/").join(b"etc"), path("/etc"));
        // A backslash is part of a name, not a separator.
        assert_eq!(path("/a").join(b"b\\c").file_name(), Some(&b"b\\c"[..]));
        assert_eq!(path("/").file_name(), None);
        assert_eq!(RemotePath::new(b"relative".to_vec()), None);
        assert_eq!(RemotePath::new(b"/a\0b".to_vec()), None);
    }
}
