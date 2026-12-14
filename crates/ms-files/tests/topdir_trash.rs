//! Run with MS_TEST_TRASH_MOUNT set to a disposable writable mount root and
//! XDG_DATA_HOME on a different filesystem.
#![cfg(all(unix, not(target_os = "macos")))]

use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::PathBuf;

use ms_files::{TrashDir, move_to_trash};

#[test]
#[ignore = "requires a writable throwaway mount distinct from XDG_DATA_HOME"]
fn for_path_places_trash_on_the_source_device() {
    let top = PathBuf::from(std::env::var_os("MS_TEST_TRASH_MOUNT").expect("test mount"))
        .canonicalize()
        .unwrap();
    let home = PathBuf::from(std::env::var_os("XDG_DATA_HOME").expect("test data home"));
    assert_ne!(
        top.metadata().unwrap().dev(),
        home.metadata().unwrap().dev()
    );
    assert_ne!(
        top.metadata().unwrap().dev(),
        top.parent()
            .expect("mount parent")
            .metadata()
            .unwrap()
            .dev()
    );
    let project = tempfile::tempdir_in(&top).unwrap();
    let source = project.path().join(project.path().file_name().unwrap());
    let expected = format!("Path={}", source.strip_prefix(&top).unwrap().display());
    let mut pairs = Vec::new();
    for content in ["first", "second"] {
        std::fs::write(&source, content).unwrap();
        let target = move_to_trash(&source, &TrashDir::for_path(&source).unwrap()).unwrap();
        assert!(target.starts_with(&top));
        let trash = target.parent().unwrap().parent().unwrap();
        assert_eq!(
            trash.metadata().unwrap().permissions().mode() & 0o777,
            0o700
        );
        let info = trash.join("info").join(format!(
            "{}.trashinfo",
            target.file_name().unwrap().to_str().unwrap()
        ));
        assert!(
            std::fs::read_to_string(&info)
                .unwrap()
                .lines()
                .any(|line| line == expected)
        );
        pairs.push((target, info, content));
    }
    assert_ne!(pairs[0].0, pairs[1].0);
    for (file, info, expected) in pairs {
        assert_eq!(std::fs::read_to_string(&file).unwrap(), expected);
        std::fs::remove_file(file).unwrap();
        std::fs::remove_file(info).unwrap();
    }
}
