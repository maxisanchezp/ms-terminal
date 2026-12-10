use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::Path;
use std::time::SystemTime;

/// Snapshot of a file's metadata, used to detect changes on disk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DiskState {
    pub mtime: Option<SystemTime>,
    pub len: u64,
}

impl DiskState {
    pub fn read(path: &Path) -> std::io::Result<DiskState> {
        Ok(Self::from_metadata(&std::fs::metadata(path)?))
    }

    pub(crate) fn from_metadata(meta: &std::fs::Metadata) -> Self {
        Self {
            mtime: meta.modified().ok(),
            len: meta.len(),
        }
    }

    /// True when the length differs, or both mtimes are known and differ.
    pub fn differs(&self, other: &DiskState) -> bool {
        if self.len != other.len {
            return true;
        }
        matches!((self.mtime, other.mtime), (Some(a), Some(b)) if a != b)
    }
}

/// Hash of raw file bytes. A same-length rewrite within one mtime tick is
/// invisible to `DiskState`; this is what catches it.
pub fn hash_bytes(bytes: &[u8]) -> u64 {
    let mut hasher = DefaultHasher::new();
    bytes.hash(&mut hasher);
    hasher.finish()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn hash_differs_for_same_length_content() {
        assert_ne!(hash_bytes(b"abc"), hash_bytes(b"abd"));
    }

    #[test]
    fn hash_is_stable_for_equal_bytes() {
        assert_eq!(hash_bytes(b"same"), hash_bytes(b"same"));
    }

    #[test]
    fn disk_state_detects_change() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("f");
        std::fs::write(&p, "one").unwrap();
        let before = DiskState::read(&p).unwrap();
        assert!(!before.differs(&DiskState::read(&p).unwrap()));
        std::fs::write(&p, "three").unwrap();
        assert!(before.differs(&DiskState::read(&p).unwrap()));
    }

    #[test]
    fn mtime_difference_with_same_len_differs() {
        let t = SystemTime::UNIX_EPOCH;
        let a = DiskState {
            mtime: Some(t),
            len: 3,
        };
        let b = DiskState {
            mtime: Some(t + Duration::from_secs(1)),
            len: 3,
        };
        assert!(a.differs(&b));
    }

    #[test]
    fn missing_mtime_compares_len_only() {
        let a = DiskState {
            mtime: None,
            len: 3,
        };
        let b = DiskState {
            mtime: Some(SystemTime::UNIX_EPOCH),
            len: 3,
        };
        assert!(!a.differs(&b));
        assert!(!b.differs(&a));
        assert!(a.differs(&DiskState { len: 4, ..b }));
    }
}
