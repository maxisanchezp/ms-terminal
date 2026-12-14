use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::rename_no_replace;

/// Copy or move an existing item into a directory without replacing any item.
/// A copy is staged on the destination volume so interrupted directory copies
/// never show up under the final name.
pub fn transfer_to(source: &Path, directory: &Path, moving: bool) -> io::Result<PathBuf> {
    let name = source.file_name().ok_or(io::ErrorKind::InvalidInput)?;
    let parent = directory.canonicalize()?;
    let destination = parent.join(name);
    let source_parent = source
        .parent()
        .ok_or(io::ErrorKind::InvalidInput)?
        .canonicalize()?;
    let source = source_parent.join(name);
    let kind = source.symlink_metadata()?.file_type();
    if source == destination || (kind.is_dir() && parent.starts_with(&source)) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Source and destination overlap",
        ));
    }
    if moving {
        match rename_no_replace(&source, &destination) {
            Ok(()) => return Ok(destination),
            Err(error) if error.kind() == io::ErrorKind::CrossesDevices => {}
            Err(error) => return Err(error),
        }
    }
    if destination.symlink_metadata().is_ok() {
        return Err(io::ErrorKind::AlreadyExists.into());
    }
    let staging = tempfile::Builder::new()
        .prefix(".ms-terminal-copy-")
        .tempdir_in(parent)?;
    let staged = staging.path().join("item");
    copy_entry(&source, &staged)?;
    rename_no_replace(&staged, &destination)?;
    if moving {
        remove_original(&source, kind).map_err(|error| {
            io::Error::new(
                error.kind(),
                format!(
                    "Copied to {}, but could not finish removing the source: {error}",
                    destination.display()
                ),
            )
        })?;
    }
    Ok(destination)
}

fn copy_entry(source: &Path, destination: &Path) -> io::Result<()> {
    let metadata = source.symlink_metadata()?;
    let kind = metadata.file_type();
    if kind.is_symlink() {
        let target = fs::read_link(source)?;
        #[cfg(unix)]
        return std::os::unix::fs::symlink(target, destination);
        #[cfg(windows)]
        {
            use std::os::windows::fs::{FileTypeExt, symlink_dir, symlink_file};
            return if kind.is_symlink_dir() {
                symlink_dir(target, destination)
            } else {
                symlink_file(target, destination)
            };
        }
    }
    if kind.is_dir() {
        fs::create_dir(destination)?;
        for entry in fs::read_dir(source)? {
            let entry = entry?;
            copy_entry(&entry.path(), &destination.join(entry.file_name()))?;
        }
        Ok(())
    } else if kind.is_file() {
        fs::copy(source, destination).map(|_| ())
    } else {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            format!("Unsupported file type: {}", source.display()),
        ))
    }
}

fn remove_original(source: &Path, kind: fs::FileType) -> io::Result<()> {
    if kind.is_dir() {
        return fs::remove_dir_all(source);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::FileTypeExt;
        if kind.is_symlink_dir() {
            return fs::remove_dir(source);
        }
    }
    fs::remove_file(source)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copies_trees_and_never_replaces_an_existing_entry() {
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("source");
        let target = root.path().join("target");
        fs::create_dir_all(source.join("nested")).unwrap();
        fs::create_dir(&target).unwrap();
        fs::write(source.join("nested/a"), "original").unwrap();
        let destination = transfer_to(&source, &target, false).unwrap();
        fs::write(source.join("nested/a"), "changed").unwrap();
        assert_eq!(
            transfer_to(&source, &target, false).unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
        assert_eq!(
            fs::read_to_string(destination.join("nested/a")).unwrap(),
            "original"
        );
        assert_eq!(fs::read_dir(&target).unwrap().count(), 1);
        assert!(transfer_to(&source, &source.join("nested"), false).is_err());
    }

    #[test]
    fn moves_the_source_to_the_new_directory() {
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("file");
        let into = root.path().join("into");
        fs::create_dir(&into).unwrap();
        fs::write(&source, "content").unwrap();
        let moved = transfer_to(&source, &into, true).unwrap();
        assert!(!source.exists());
        assert_eq!(fs::read_to_string(moved).unwrap(), "content");
    }

    #[cfg(unix)]
    #[test]
    fn copies_symlinks_without_following_them() {
        let root = tempfile::tempdir().unwrap();
        let link = root.path().join("link");
        let target = root.path().join("target");
        fs::create_dir(&target).unwrap();
        std::os::unix::fs::symlink("missing", &link).unwrap();
        let copied = transfer_to(&link, &target, false).unwrap();
        assert_eq!(copied.read_link().unwrap(), PathBuf::from("missing"));
    }
}
