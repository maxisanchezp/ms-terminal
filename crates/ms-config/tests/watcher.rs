use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;

use ms_config::{ConfigChange, ConfigWatcher};

fn watch(dir: &std::path::Path) -> (ConfigWatcher, Receiver<ConfigChange>) {
    let (tx, rx) = channel();
    let w = ConfigWatcher::spawn(dir, move |c| {
        let _ = tx.send(c);
    })
    .unwrap();
    (w, rx)
}

#[test]
fn writing_settings_emits_one_settings_change() {
    let dir = tempfile::tempdir().unwrap();
    let (_w, rx) = watch(dir.path());
    std::fs::write(dir.path().join("settings.json"), "{}").unwrap();
    std::fs::write(dir.path().join("settings.json"), r#"{"theme":"x"}"#).unwrap();
    assert!(matches!(
        rx.recv_timeout(Duration::from_secs(3)).unwrap(),
        ConfigChange::Settings
    ));
    assert!(
        rx.recv_timeout(Duration::from_millis(500)).is_err(),
        "debounced into one event"
    );
}

#[test]
fn writing_keymap_emits_keymap_change() {
    let dir = tempfile::tempdir().unwrap();
    let (_w, rx) = watch(dir.path());
    std::fs::write(dir.path().join("keymap.json"), "[]").unwrap();
    assert!(matches!(
        rx.recv_timeout(Duration::from_secs(3)).unwrap(),
        ConfigChange::Keymap
    ));
    assert!(rx.recv_timeout(Duration::from_millis(500)).is_err());
}

#[test]
fn unrelated_file_emits_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let (_w, rx) = watch(dir.path());
    std::fs::write(dir.path().join("notes.txt"), "hi").unwrap();
    assert!(rx.recv_timeout(Duration::from_secs(1)).is_err());
}

#[test]
fn missing_dir_is_created() {
    let dir = tempfile::tempdir().unwrap();
    let nested = dir.path().join("nested");
    let _w = ConfigWatcher::spawn(&nested, |_| {}).unwrap();
    assert!(nested.is_dir());
}

#[test]
fn atomic_rename_over_settings_counts_as_settings() {
    let dir = tempfile::tempdir().unwrap();
    let (_w, rx) = watch(dir.path());
    let tmp = dir.path().join("settings.json.tmp");
    std::fs::write(&tmp, "{}").unwrap();
    std::fs::rename(&tmp, dir.path().join("settings.json")).unwrap();
    assert!(matches!(
        rx.recv_timeout(Duration::from_secs(3)).unwrap(),
        ConfigChange::Settings
    ));
    assert!(rx.recv_timeout(Duration::from_millis(500)).is_err());
}

#[test]
fn temp_and_swap_files_are_ignored() {
    let dir = tempfile::tempdir().unwrap();
    let (_w, rx) = watch(dir.path());
    std::fs::write(dir.path().join("settings.json.tmp"), "{}").unwrap();
    std::fs::write(dir.path().join(".settings.json.swp"), "x").unwrap();
    assert!(rx.recv_timeout(Duration::from_secs(1)).is_err());
}

#[test]
fn theme_file_emits_themes_change() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("themes")).unwrap();
    let (_w, rx) = watch(dir.path());
    std::fs::write(dir.path().join("themes").join("dark.json"), "{}").unwrap();
    assert!(matches!(
        rx.recv_timeout(Duration::from_secs(3)).unwrap(),
        ConfigChange::Themes
    ));
}

#[test]
fn missing_themes_dir_is_not_created() {
    let dir = tempfile::tempdir().unwrap();
    let _w = ConfigWatcher::spawn(dir.path(), |_| {}).unwrap();
    assert!(!dir.path().join("themes").exists());
}

#[test]
fn dropping_watcher_stops_events_and_releases_callback() {
    let dir = tempfile::tempdir().unwrap();
    let (tx, rx) = channel::<ConfigChange>();
    let w = ConfigWatcher::spawn(dir.path(), move |c| {
        let _ = tx.send(c);
    })
    .unwrap();
    drop(w);
    // The callback (and its sender) is dropped once the debounce thread exits.
    assert!(
        matches!(
            rx.recv_timeout(Duration::from_secs(3)),
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected)
        ),
        "debounce thread must exit and drop the callback"
    );
}
