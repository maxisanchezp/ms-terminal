use crate::paths::SETTINGS_FILE;
use crate::settings::{ConfigError, Settings, parse_settings};
use std::fmt::Display;
use std::path::Path;

/// Read `dir/name`. A missing file is `Ok(None)`; any other read error is `Err(Io)`.
pub fn read_config_file(dir: &Path, name: &str) -> Result<Option<String>, ConfigError> {
    let path = dir.join(name);
    match std::fs::read_to_string(&path) {
        Ok(text) => Ok(Some(text)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(ConfigError::Io(format!("{}: {e}", path.display()))),
    }
}

/// Load settings from `dir`. A missing file yields the defaults.
pub fn load_settings(dir: &Path) -> Result<Settings, ConfigError> {
    match read_config_file(dir, SETTINGS_FILE)? {
        None => Ok(Settings::default()),
        Some(text) => parse_settings(&text),
    }
}

/// Holds the last value that loaded successfully, plus the latest load error.
#[derive(Debug)]
pub struct LastGood<T> {
    current: T,
    last_error: Option<String>,
}

impl<T: PartialEq> LastGood<T> {
    pub fn new(initial: T) -> Self {
        Self {
            current: initial,
            last_error: None,
        }
    }

    /// Apply a load result. `Ok` replaces the current value (returns true if it
    /// changed) and clears any stale error; `Err` keeps the current value and
    /// records the message.
    pub fn apply(&mut self, result: Result<T, impl Display>) -> bool {
        match result {
            Ok(v) => {
                self.last_error = None;
                let changed = v != self.current;
                self.current = v;
                changed
            }
            Err(e) => {
                self.last_error = Some(e.to_string());
                false
            }
        }
    }

    pub fn get(&self) -> &T {
        &self.current
    }

    pub fn take_error(&mut self) -> Option<String> {
        self.last_error.take()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn missing_file_is_none() {
        let d = tempfile::tempdir().unwrap();
        assert_eq!(read_config_file(d.path(), "settings.json").unwrap(), None);
    }

    #[test]
    fn existing_file_is_read() {
        let d = tempfile::tempdir().unwrap();
        fs::write(d.path().join("settings.json"), "{}").unwrap();
        assert_eq!(
            read_config_file(d.path(), "settings.json")
                .unwrap()
                .as_deref(),
            Some("{}")
        );
    }

    #[test]
    fn missing_settings_are_defaults() {
        let d = tempfile::tempdir().unwrap();
        assert_eq!(load_settings(d.path()).unwrap(), Settings::default());
    }

    #[test]
    fn valid_settings_file_is_parsed() {
        let d = tempfile::tempdir().unwrap();
        fs::write(d.path().join("settings.json"), r#"{"theme":"x"}"#).unwrap();
        assert_eq!(load_settings(d.path()).unwrap().theme, "x");
    }

    #[test]
    fn bad_settings_file_is_error() {
        let d = tempfile::tempdir().unwrap();
        fs::write(d.path().join("settings.json"), "{").unwrap();
        assert!(matches!(load_settings(d.path()), Err(ConfigError::Json(_))));
    }

    #[test]
    fn unreadable_file_is_io_error_with_path() {
        let d = tempfile::tempdir().unwrap();
        fs::create_dir(d.path().join("settings.json")).unwrap();
        match load_settings(d.path()) {
            Err(ConfigError::Io(m)) => assert!(m.contains("settings.json"), "{m}"),
            other => panic!("expected Io, got {other:?}"),
        }
    }

    #[test]
    fn last_good_keeps_value_on_error() {
        let mut lg = LastGood::new(1);
        assert!(lg.apply(Ok::<_, String>(2)));
        assert!(!lg.apply(Err::<i32, _>("broken".to_string())));
        assert_eq!(*lg.get(), 2);
        assert_eq!(lg.take_error().as_deref(), Some("broken"));
        assert_eq!(lg.take_error(), None);
    }

    #[test]
    fn last_good_unchanged_value_returns_false() {
        let mut lg = LastGood::new(1);
        assert!(!lg.apply(Ok::<_, String>(1)));
    }

    #[test]
    fn last_good_ok_clears_stale_error() {
        let mut lg = LastGood::new(1);
        lg.apply(Err::<i32, _>("broken".to_string()));
        lg.apply(Ok::<_, String>(1));
        assert_eq!(lg.take_error(), None);
    }
}
