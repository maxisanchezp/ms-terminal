//! Debounced hot-reload watcher for the config directory.

use std::path::Path;
use std::sync::mpsc::{RecvTimeoutError, Sender, channel};
use std::thread;
use std::time::{Duration, Instant};

use notify::{Event, RecommendedWatcher, RecursiveMode, Watcher};

use crate::paths::{KEYMAP_FILE, SETTINGS_FILE, THEMES_DIR};
use crate::settings::ConfigError;

const DEBOUNCE: Duration = Duration::from_millis(150);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfigChange {
    Settings,
    Keymap,
    Themes,
}

impl ConfigChange {
    const ALL: [ConfigChange; 3] = [
        ConfigChange::Settings,
        ConfigChange::Keymap,
        ConfigChange::Themes,
    ];

    fn index(self) -> usize {
        self as usize
    }
}

/// Keeps the filesystem watcher alive; dropping it stops watching and lets the
/// debounce thread exit.
pub struct ConfigWatcher {
    _watcher: RecommendedWatcher,
}

impl ConfigWatcher {
    /// Watch `dir` (created if missing) non-recursively, plus `dir/themes` if it
    /// exists. `on_change` runs on the debounce thread, 150 ms after the last
    /// event of its kind.
    pub fn spawn(
        dir: &Path,
        on_change: impl Fn(ConfigChange) + Send + 'static,
    ) -> Result<ConfigWatcher, ConfigError> {
        std::fs::create_dir_all(dir).map_err(|e| ConfigError::Io(e.to_string()))?;

        let (tx, rx) = channel::<ConfigChange>();
        let themes_dir = dir.join(THEMES_DIR);
        let mut watcher = notify::recommended_watcher(move |res: notify::Result<Event>| {
            if let Ok(event) = res {
                forward(&event, &themes_dir, &tx);
            }
        })
        .map_err(io_err)?;

        watcher
            .watch(dir, RecursiveMode::NonRecursive)
            .map_err(io_err)?;
        let themes = dir.join(THEMES_DIR);
        if themes.is_dir() {
            watcher
                .watch(&themes, RecursiveMode::NonRecursive)
                .map_err(io_err)?;
        }

        thread::spawn(move || debounce_loop(&rx, &on_change));
        Ok(ConfigWatcher { _watcher: watcher })
    }
}

fn io_err(e: notify::Error) -> ConfigError {
    ConfigError::Io(e.to_string())
}

fn classify(path: &Path, themes_dir: &Path) -> Option<ConfigChange> {
    // The directory itself appearing (or vanishing) shows up as an event on `dir`.
    if path == themes_dir || path.parent() == Some(themes_dir) {
        return Some(ConfigChange::Themes);
    }
    match path.file_name()?.to_str()? {
        SETTINGS_FILE => Some(ConfigChange::Settings),
        KEYMAP_FILE => Some(ConfigChange::Keymap),
        _ => None,
    }
}

fn forward(event: &Event, themes_dir: &Path, tx: &Sender<ConfigChange>) {
    for path in &event.paths {
        if let Some(change) = classify(path, themes_dir) {
            let _ = tx.send(change);
        }
    }
}

/// Trailing debounce: each kind fires `DEBOUNCE` after its last event. Exits
/// when every sender is gone (the notify watcher was dropped).
fn debounce_loop(rx: &std::sync::mpsc::Receiver<ConfigChange>, on_change: &impl Fn(ConfigChange)) {
    let mut deadline: [Option<Instant>; 3] = [None; 3];
    loop {
        let next = deadline.iter().flatten().min().copied();
        let received = match next {
            Some(t) => rx.recv_timeout(t.saturating_duration_since(Instant::now())),
            None => rx.recv().map_err(|_| RecvTimeoutError::Disconnected),
        };
        match received {
            Ok(change) => deadline[change.index()] = Some(Instant::now() + DEBOUNCE),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
        let now = Instant::now();
        for change in ConfigChange::ALL {
            if deadline[change.index()].is_some_and(|t| t <= now) {
                deadline[change.index()] = None;
                on_change(change);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn creating_the_themes_dir_is_a_themes_change() {
        let dir = Path::new("/cfg");
        let themes = dir.join(THEMES_DIR);
        assert_eq!(classify(&themes, &themes), Some(ConfigChange::Themes));
    }

    #[test]
    fn classifies_known_files_and_ignores_others() {
        let themes = Path::new("/cfg/themes");
        assert_eq!(
            classify(Path::new("/cfg/settings.json"), themes),
            Some(ConfigChange::Settings)
        );
        assert_eq!(
            classify(Path::new("/cfg/themes/x.json"), themes),
            Some(ConfigChange::Themes)
        );
        assert_eq!(classify(Path::new("/cfg/other"), themes), None);
    }
}
