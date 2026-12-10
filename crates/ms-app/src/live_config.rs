//! Hot reload: a filesystem watcher thread feeds a channel, and a main-thread
//! task applies each change to `AppState` and the UI (map section 8).

use std::path::{Path, PathBuf};

use gpui_kit::component::WindowExt as _;
use gpui_kit::component::notification::Notification;
use gpui_kit::*;
use ms_config::{ConfigChange, ConfigWatcher, THEMES_DIR};

use crate::app_state::AppState;
use crate::editor::apply_settings_to_all;
use crate::input_router::TerminalRegistry;
use crate::theme_apply::apply_theme;

/// Show each text as a notification on the first window.
pub fn push_notes(notes: Vec<String>, cx: &mut App) {
    let Some(window) = cx.try_global::<crate::MainWindow>().map(|w| w.0) else {
        return;
    };
    for note in notes {
        let _ = window.update(cx, |_, window, cx| {
            window.push_notification(Notification::warning(note), cx);
        });
    }
}

fn spawn_watcher(
    dir: &Path,
    tx: &smol::channel::Sender<ConfigChange>,
) -> Result<ConfigWatcher, String> {
    let tx = tx.clone();
    ConfigWatcher::spawn(dir, move |change| {
        // Unbounded: never blocks the debounce thread; Closed means the app is gone.
        let _ = tx.try_send(change);
    })
    .map_err(|e| format!("config watcher: {e} — live reload is off"))
}

/// Start watching `dir`. Call once the window is open: watcher failures are
/// shown as a notification.
pub fn start(dir: PathBuf, cx: &mut App) {
    let (tx, rx) = smol::channel::unbounded();
    let mut watching_themes = dir.join(THEMES_DIR).is_dir();
    let mut watcher = spawn_watcher(&dir, &tx);
    if let Err(message) = &watcher {
        push_notes(vec![message.clone()], cx);
    }
    cx.spawn(async move |cx| {
        while let Ok(change) = rx.recv().await {
            let mut notes = Vec::new();
            // `themes/` appeared after startup: the old watcher does not cover
            // it, so start a new one (the reload below picks up what it missed).
            if change == ConfigChange::Themes && !watching_themes && dir.join(THEMES_DIR).is_dir() {
                match spawn_watcher(&dir, &tx) {
                    Ok(new) => {
                        watcher = Ok(new);
                        watching_themes = true;
                    }
                    Err(message) => notes.push(message),
                }
            }
            cx.update(|cx| {
                notes.extend(apply(change, &dir, cx));
                push_notes(notes, cx);
            });
        }
        drop(watcher);
    })
    .detach();
}

/// Reload what changed and refresh the UI. Returns notification texts.
pub(crate) fn apply(change: ConfigChange, dir: &Path, cx: &mut App) -> Vec<String> {
    let state = cx.global_mut::<AppState>();
    let (reload, restyle) = match change {
        ConfigChange::Settings => {
            let r = state.reload_settings(dir);
            let changed = r.changed;
            (r, changed)
        }
        ConfigChange::Keymap => (state.reload_keymap(dir), false),
        ConfigChange::Themes => (state.reload_themes(dir), true),
    };
    if restyle {
        let (theme, settings) = (state.theme.clone(), state.settings.get().clone());
        apply_theme(&theme, &settings, cx);
        // Terminals re-read theme and font on render and resize their grid.
        TerminalRegistry::notify_all(cx);
    }
    if change == ConfigChange::Settings && reload.changed {
        apply_settings_to_all(cx);
    }
    if change == ConfigChange::Keymap && reload.changed {
        cx.refresh_windows();
    }
    reload.notes
}
