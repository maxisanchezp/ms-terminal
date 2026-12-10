//! Live application state: settings, keymap and themes, each with its last good
//! value, plus the file helpers behind theme persistence and "open settings".

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

use gpui_kit::Global;
use ms_config::{
    ConfigError, KEYMAP_FILE, LastGood, SETTINGS_FILE, Settings, THEMES_DIR, load_settings,
    read_config_file,
};
use ms_keymap::{CommandRegistry, Keymap, KeymapError};
use ms_theme::{ThemeDef, ThemeSet, load_user_theme_files};

use crate::metrics::FamilyCache;

/// The active settings, keymap, themes and theme. Read by the router, the
/// palette and the terminals; updated by the config reload loop.
pub struct AppState {
    /// Saves share this lock from path lookup to completion. Explorer renames
    /// hold it exclusively until all open editors have adopted the new path.
    pub editor_paths: std::rc::Rc<smol::lock::RwLock<()>>,
    pub settings: LastGood<Settings>,
    pub keymap: LastGood<Keymap>,
    pub themes: ThemeSet,
    pub registry: CommandRegistry,
    /// The theme in effect (may be a palette preview, not yet confirmed).
    pub theme: ThemeDef,
    /// What `settings.json` last parsed to; reloads are compared against it so
    /// an in-memory change (font zoom) survives an unrelated file edit.
    file_settings: Settings,
    /// Theme per file name from the last good load of each `themes/*.json`.
    theme_files: HashMap<String, ThemeDef>,
    /// Resolved mono families per requested name; cleared on a settings reload.
    /// A `RefCell` so the render path can fill it through `&App`.
    pub family_cache: RefCell<FamilyCache>,
    /// The unknown theme name already reported, so it is notified once per
    /// distinct bad name rather than on every reload.
    reported_theme: Option<String>,
}

impl Global for AppState {}

/// Result of one reload: whether the value changed, and notification texts.
#[derive(Debug, Default, PartialEq)]
pub struct Reload {
    pub changed: bool,
    pub notes: Vec<String>,
}

/// `"<file>: <error> — keeping previous <what>"`.
fn keeping_previous(file: &str, error: &str, what: &str) -> String {
    format!("{file}: {error} — keeping previous {what}")
}

/// Defaults plus the user's `keymap.json` text, if any.
fn build_keymap(user: Option<&str>) -> Result<Keymap, KeymapError> {
    let defaults = Keymap::defaults();
    match user {
        None => Ok(defaults),
        Some(text) => Keymap::with_user_overrides(&defaults, text),
    }
}

fn load_keymap(dir: &Path) -> Result<Keymap, String> {
    let text = read_config_file(dir, KEYMAP_FILE).map_err(|e| e.to_string())?;
    build_keymap(text.as_deref()).map_err(|e| e.to_string())
}

impl AppState {
    /// Load everything from `dir` (defaults where it is missing or broken).
    /// Also returns the notification texts for whatever failed.
    pub fn load(dir: Option<&Path>) -> (Self, Vec<String>) {
        let mut registry = CommandRegistry::with_builtin_commands();
        crate::actions::register_commands(&mut registry);
        let settings = Settings::default();
        let theme = ThemeSet::new(Vec::new())
            .get_or_default(&settings.theme)
            .clone();
        let mut state = Self {
            editor_paths: Default::default(),
            file_settings: settings.clone(),
            theme_files: HashMap::new(),
            family_cache: RefCell::default(),
            reported_theme: None,
            settings: LastGood::new(settings),
            keymap: LastGood::new(Keymap::defaults()),
            themes: ThemeSet::new(Vec::new()),
            registry,
            theme,
        };
        let Some(dir) = dir else {
            return (state, Vec::new());
        };
        // Themes first, so settings can tell a user theme from an unknown one.
        let mut notes = state.reload_themes(dir).notes;
        notes.extend(state.reload_settings(dir).notes);
        notes.extend(state.reload_keymap(dir).notes);
        (state, notes)
    }

    /// Re-read `settings.json`. On a change the active theme and startup font
    /// size follow it; a broken file keeps the previous settings.
    pub fn reload_settings(&mut self, dir: &Path) -> Reload {
        let result = load_settings(dir).map(|mut next| {
            let previous_file = std::mem::replace(&mut self.file_settings, next.clone());
            if next.terminal_font_size == previous_file.terminal_font_size {
                // The file did not touch the size: keep the zoomed one.
                next.terminal_font_size = self.settings.get().terminal_font_size;
            }
            if next.buffer_font_size == previous_file.buffer_font_size {
                next.buffer_font_size = self.settings.get().buffer_font_size;
            }
            next
        });
        let changed = self.settings.apply(result);
        // The font may have changed on disk or been installed: resolve again.
        self.family_cache.borrow_mut().clear();
        let mut notes: Vec<String> = self
            .settings
            .take_error()
            .map(|e| keeping_previous(SETTINGS_FILE, &e, "settings"))
            .into_iter()
            .collect();
        notes.extend(self.unknown_theme_note());
        if changed {
            let settings = self.settings.get();
            self.theme = self.themes.get_or_default(&settings.theme).clone();
        }
        Reload { changed, notes }
    }

    /// Re-read `keymap.json` (a missing file means the defaults). A broken file
    /// keeps the previous keymap; actions that are not commands are warned about.
    pub fn reload_keymap(&mut self, dir: &Path) -> Reload {
        let changed = self.keymap.apply(load_keymap(dir));
        let mut notes: Vec<String> = Vec::new();
        match self.keymap.take_error() {
            Some(e) => notes.push(keeping_previous(KEYMAP_FILE, &e, "keymap")),
            None => {
                let unknown = self.keymap.get().unknown_actions(&self.registry);
                if !unknown.is_empty() {
                    notes.push(format!(
                        "{KEYMAP_FILE}: unknown actions: {}",
                        unknown.join(", ")
                    ));
                }
            }
        }
        Reload { changed, notes }
    }

    pub fn theme_source(&self) -> Option<&str> {
        self.theme_files
            .iter()
            .filter(|(_, theme)| theme.name == self.theme.name)
            .map(|(file, _)| file.as_str())
            .max()
    }

    /// Rebuild the theme set from `themes/` and re-select the active theme by
    /// name. Files that fail to load are reported in one note.
    pub fn reload_themes(&mut self, dir: &Path) -> Reload {
        let (good, failed) = load_user_theme_files(&dir.join(THEMES_DIR));
        let errors: Vec<String> = failed.iter().map(|(f, e)| format!("{f}: {e}")).collect();
        // Good files replace their entry, broken files keep the last good one,
        // files that are gone drop out.
        let mut files: HashMap<String, ThemeDef> = good.into_iter().collect();
        for (file, _) in &failed {
            if let Some(previous) = self.theme_files.remove(file) {
                files.insert(file.clone(), previous);
            }
        }
        self.theme_files = files;
        let mut ordered: Vec<(&String, &ThemeDef)> = self.theme_files.iter().collect();
        ordered.sort_by_key(|(file, _)| *file);
        self.themes = ThemeSet::new(ordered.into_iter().map(|(_, t)| t.clone()).collect());
        let theme = self
            .themes
            .get_or_default(&self.settings.get().theme)
            .clone();
        let changed = theme != self.theme;
        self.theme = theme;
        let mut notes = if errors.is_empty() {
            Vec::new()
        } else {
            vec![format!("{} — keeping previous themes", errors.join("; "))]
        };
        notes.extend(self.unknown_theme_note());
        Reload { changed, notes }
    }

    /// "Unknown theme '<name>' — using ms-dark" the first time the configured
    /// theme is not in the set; silent for the same name until it becomes
    /// valid again. The effective theme already falls back to ms-dark.
    fn unknown_theme_note(&mut self) -> Option<String> {
        let name = self.settings.get().theme.clone();
        if self.themes.names().contains(&name) {
            self.reported_theme = None;
            return None;
        }
        if self.reported_theme.as_deref() == Some(name.as_str()) {
            return None;
        }
        let note = format!("Unknown theme '{name}' — using ms-dark");
        self.reported_theme = Some(name);
        Some(note)
    }

    /// Change the theme name in memory (the file is written separately).
    pub fn set_theme_name(&mut self, name: &str) {
        let mut next = self.settings.get().clone();
        next.theme = name.to_string();
        self.settings.apply(Ok::<_, String>(next));
    }

    /// Apply a step or reset against the configured size of the focused pane.
    pub fn zoom(&mut self, pane: FontPane, delta: Option<f32>) {
        let mut next = self.settings.get().clone();
        let (size, configured) = match pane {
            FontPane::Terminal => (
                &mut next.terminal_font_size,
                self.file_settings.terminal_font_size,
            ),
            FontPane::Editor => (
                &mut next.buffer_font_size,
                self.file_settings.buffer_font_size,
            ),
        };
        *size = delta.map_or(configured, |delta| {
            crate::workspace_model::zoomed(*size, delta)
        });
        self.settings.apply(Ok::<_, String>(next));
    }
}

#[derive(Clone, Copy)]
pub enum FontPane {
    Editor,
    Terminal,
}

/// Set only `"theme"` in `dir/settings.json`, keeping every other key and the
/// key order. Creates the file if missing; refuses to touch invalid JSON.
/// Saved with `ms_files::atomic_write` (temp file, fsync, rename).
pub fn write_setting_theme(dir: &Path, name: &str) -> Result<(), ConfigError> {
    edit_settings_file(dir, |map| {
        map.insert("theme".into(), name.into());
        Ok(())
    })
}

pub fn write_auto_save(dir: &Path, enabled: bool) -> Result<(), ConfigError> {
    write_preference(dir, Some("editor"), "auto_save", enabled.into())
}

pub fn write_preference(
    dir: &Path,
    section: Option<&str>,
    key: &str,
    value: serde_json::Value,
) -> Result<(), ConfigError> {
    edit_settings_file(dir, |map| {
        let target = match section {
            Some(section) => map
                .entry(section)
                .or_insert_with(|| serde_json::json!({}))
                .as_object_mut()
                .ok_or_else(|| ConfigError::Invalid(format!("{section} must be an object")))?,
            None => map,
        };
        target.insert(key.into(), value);
        Ok(())
    })
}

fn edit_settings_file(
    dir: &Path,
    edit: impl FnOnce(&mut serde_json::Map<String, serde_json::Value>) -> Result<(), ConfigError>,
) -> Result<(), ConfigError> {
    let path = dir.join(SETTINGS_FILE);
    let io = |e: std::io::Error| ConfigError::Io(format!("{}: {e}", path.display()));
    let mut value = match read_config_file(dir, SETTINGS_FILE)? {
        Some(text) if !text.trim().is_empty() => {
            serde_json::from_str(&text).map_err(|e| ConfigError::Json(e.to_string()))?
        }
        _ => serde_json::Value::Object(Default::default()),
    };
    let serde_json::Value::Object(map) = &mut value else {
        return Err(ConfigError::Invalid(
            "settings.json must be a JSON object".into(),
        ));
    };
    edit(map)?;
    let text =
        serde_json::to_string_pretty(&value).map_err(|e| ConfigError::Json(e.to_string()))?;
    std::fs::create_dir_all(dir).map_err(io)?;
    ms_files::atomic_write(&path, (text + "\n").as_bytes()).map_err(io)
}

/// Return the editable source, making a uniquely named user copy on request
/// or when the current theme is bundled in the binary.
pub fn editable_theme(
    dir: &Path,
    state: &AppState,
    duplicate: bool,
) -> Result<(PathBuf, Option<String>), String> {
    use std::io::Write;
    let themes = dir.join(THEMES_DIR);
    let raw = if let Some(source) = state.theme_source() {
        let path = themes.join(source);
        if !duplicate {
            return Ok((path, None));
        }
        std::fs::read_to_string(path).map_err(|e| e.to_string())?
    } else {
        ms_theme::bundled_theme_json(&state.theme.name)
            .ok_or("Cannot find the current theme")?
            .to_owned()
    };
    ms_theme::parse_theme(&raw).map_err(|e| e.to_string())?;
    let mut json: serde_json::Value = serde_json::from_str(&raw).map_err(|e| e.to_string())?;
    std::fs::create_dir_all(&themes).map_err(|e| e.to_string())?;
    let names = state.themes.names();
    for n in 1u32.. {
        let name = if n == 1 {
            "custom-theme".to_owned()
        } else {
            format!("custom-theme-{n}")
        };
        if names.contains(&name) {
            continue;
        }
        let path = themes.join(format!("{name}.json"));
        json["name"] = name.clone().into();
        let content = serde_json::to_string_pretty(&json).map_err(|e| e.to_string())?;
        match std::fs::File::create_new(&path) {
            Ok(mut file) => {
                if let Err(e) = writeln!(file, "{content}") {
                    let _ = std::fs::remove_file(&path);
                    return Err(e.to_string());
                }
                return Ok((path, Some(name)));
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e.to_string()),
        }
    }
    Err("No available theme filename".into())
}

/// Make sure `dir/name` exists, creating the directory and the file (with
/// `empty_content`) if needed. Never overwrites. Returns the file's path.
pub fn ensure_config_file(
    dir: &Path,
    name: &str,
    empty_content: &str,
) -> Result<PathBuf, ConfigError> {
    let path = dir.join(name);
    let io = |e: std::io::Error| ConfigError::Io(format!("{}: {e}", path.display()));
    std::fs::create_dir_all(dir).map_err(io)?;
    if !path.exists() {
        std::fs::write(&path, empty_content).map_err(io)?;
    }
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn ks(s: &str) -> ms_keymap::Keystroke {
        s.parse().unwrap()
    }

    fn resolve<'a>(state: &'a AppState, key: &str) -> Option<&'a str> {
        state.keymap.get().resolve(&ks(key), &["Workspace"])
    }

    #[test]
    fn theme_copy_is_editable_and_preserves_previous_copies() {
        let dir = tempfile::tempdir().unwrap();
        let (mut state, _) = AppState::load(Some(dir.path()));
        let (path, name) = editable_theme(dir.path(), &state, false).unwrap();
        let name = name.unwrap();
        write_setting_theme(dir.path(), &name).unwrap();
        state.reload_themes(dir.path());
        state.reload_settings(dir.path());
        assert_eq!(state.theme.name, name);
        assert_eq!(
            editable_theme(dir.path(), &state, false).unwrap(),
            (path.clone(), None)
        );
        let before = fs::read(&path).unwrap();
        let (copy, _) = editable_theme(dir.path(), &state, true).unwrap();
        assert_ne!(copy, path);
        assert_eq!(fs::read(path).unwrap(), before);
    }

    #[test]
    fn auto_save_toggle_persists_and_preserves_other_settings() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(SETTINGS_FILE);
        std::fs::write(&file, r#"{"editor":{"tab_size":8},"custom":"keep"}"#).unwrap();
        for enabled in [true, false] {
            write_auto_save(dir.path(), enabled).unwrap();
            let (state, _) = AppState::load(Some(dir.path()));
            assert_eq!(state.settings.get().editor.auto_save, enabled);
            assert_eq!(state.settings.get().editor.tab_size, 8);
            let json: serde_json::Value =
                serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
            assert_eq!(json["custom"], "keep");
        }
    }

    #[test]
    fn write_theme_preserves_other_keys() {
        let d = tempfile::tempdir().unwrap();
        fs::write(
            d.path().join("settings.json"),
            r#"{"terminal_font_size":16}"#,
        )
        .unwrap();
        write_setting_theme(d.path(), "ms-midnight").unwrap();
        let s = ms_config::load_settings(d.path()).unwrap();
        assert_eq!(
            (s.theme.as_str(), s.terminal_font_size),
            ("ms-midnight", 16.0)
        );
    }

    #[test]
    fn write_theme_keeps_key_order() {
        let d = tempfile::tempdir().unwrap();
        fs::write(
            d.path().join("settings.json"),
            r#"{"scrollback_lines":5,"theme":"a","cursor_blink":false}"#,
        )
        .unwrap();
        write_setting_theme(d.path(), "b").unwrap();
        let text = fs::read_to_string(d.path().join("settings.json")).unwrap();
        assert!(text.contains(r#""theme": "b""#), "{text}");
        let at = |k: &str| text.find(k).unwrap();
        assert!(at("scrollback_lines") < at("\"theme\"") && at("\"theme\"") < at("cursor_blink"));
    }

    #[test]
    fn write_theme_creates_file() {
        let d = tempfile::tempdir().unwrap();
        write_setting_theme(d.path(), "ms-midnight").unwrap();
        assert_eq!(
            ms_config::load_settings(d.path()).unwrap().theme,
            "ms-midnight"
        );
        assert!(!d.path().join("settings.json.tmp").exists());
    }

    #[test]
    fn write_theme_refuses_to_clobber_invalid_json() {
        let d = tempfile::tempdir().unwrap();
        fs::write(d.path().join("settings.json"), "{").unwrap();
        let err = write_setting_theme(d.path(), "x").unwrap_err();
        assert!(matches!(err, ConfigError::Json(_)));
        assert_eq!(
            fs::read_to_string(d.path().join("settings.json")).unwrap(),
            "{"
        );
    }

    #[cfg(unix)]
    #[test]
    fn write_theme_writes_through_a_symlink_and_keeps_mode() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        let real = d.path().join("real");
        fs::create_dir(&real).unwrap();
        fs::write(real.join("settings.json"), "{}").unwrap();
        fs::set_permissions(
            real.join("settings.json"),
            fs::Permissions::from_mode(0o600),
        )
        .unwrap();
        let link = d.path().join("settings.json");
        std::os::unix::fs::symlink(real.join("settings.json"), &link).unwrap();
        write_setting_theme(d.path(), "ms-midnight").unwrap();
        assert!(
            fs::symlink_metadata(&link)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        let target = real.join("settings.json");
        assert!(fs::read_to_string(&target).unwrap().contains("ms-midnight"));
        assert_eq!(
            fs::metadata(&target).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }

    #[test]
    fn zoom_survives_an_unrelated_settings_write() {
        let d = tempfile::tempdir().unwrap();
        let (mut state, _) = AppState::load(Some(d.path()));
        state.zoom(FontPane::Terminal, Some(6.0));
        write_setting_theme(d.path(), "ms-midnight").unwrap();
        state.reload_settings(d.path());
        assert_eq!(state.settings.get().terminal_font_size, 20.0);
        assert_eq!(state.settings.get().theme, "ms-midnight");
        assert_eq!(state.file_settings.terminal_font_size, 14.0);
    }

    #[test]
    fn file_font_change_overrides_zoom_and_updates_startup_size() {
        let d = tempfile::tempdir().unwrap();
        let (mut state, _) = AppState::load(Some(d.path()));
        state.zoom(FontPane::Terminal, Some(6.0));
        fs::write(
            d.path().join("settings.json"),
            r#"{"terminal_font_size":18}"#,
        )
        .unwrap();
        state.reload_settings(d.path());
        assert_eq!(state.settings.get().terminal_font_size, 18.0);
        assert_eq!(state.file_settings.terminal_font_size, 18.0);
    }

    #[test]
    fn editor_zoom_and_reset_are_independent_from_terminal_zoom() {
        let d = tempfile::tempdir().unwrap();
        let (mut state, _) = AppState::load(Some(d.path()));
        state.zoom(FontPane::Terminal, Some(-2.0));
        state.zoom(FontPane::Editor, Some(4.0));
        state.reload_settings(d.path());
        assert_eq!(state.settings.get().buffer_font_size, 18.0);
        assert_eq!(state.settings.get().terminal_font_size, 12.0);
        fs::write(d.path().join("settings.json"), r#"{"buffer_font_size":16}"#).unwrap();
        state.reload_settings(d.path());
        state.zoom(FontPane::Editor, Some(1.0));
        state.zoom(FontPane::Editor, None);
        assert_eq!(state.settings.get().buffer_font_size, 16.0);
        assert_eq!(state.settings.get().terminal_font_size, 12.0);
        state.zoom(FontPane::Terminal, None);
        assert_eq!(state.settings.get().terminal_font_size, 14.0);
        assert_eq!(state.settings.get().buffer_font_size, 16.0);
    }

    #[test]
    fn write_theme_refuses_non_object() {
        let d = tempfile::tempdir().unwrap();
        fs::write(d.path().join("settings.json"), "[]").unwrap();
        assert!(write_setting_theme(d.path(), "x").is_err());
        assert_eq!(
            fs::read_to_string(d.path().join("settings.json")).unwrap(),
            "[]"
        );
    }

    #[test]
    fn ensure_config_file_creates_dir_and_file_but_never_overwrites() {
        let d = tempfile::tempdir().unwrap();
        let dir = d.path().join("nested");
        let path = ensure_config_file(&dir, "keymap.json", "[]").unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "[]");
        fs::write(&path, "[1]").unwrap();
        ensure_config_file(&dir, "keymap.json", "[]").unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "[1]");
    }

    #[test]
    fn load_from_empty_dir_gives_defaults_without_notes() {
        let d = tempfile::tempdir().unwrap();
        let (state, notes) = AppState::load(Some(d.path()));
        assert!(notes.is_empty(), "{notes:?}");
        assert_eq!(state.settings.get(), &Settings::default());
        assert_eq!(
            resolve(&state, "ctrl-shift-p"),
            Some("command_palette::Toggle")
        );
    }

    #[test]
    fn keymap_edit_applies_and_broken_edit_keeps_previous() {
        let d = tempfile::tempdir().unwrap();
        let (mut state, _) = AppState::load(Some(d.path()));
        fs::write(
            d.path().join("keymap.json"),
            r#"[{"bindings":{"ctrl-shift-k":"command_palette::Toggle"}}]"#,
        )
        .unwrap();
        let r = state.reload_keymap(d.path());
        assert!(r.changed && r.notes.is_empty());
        assert_eq!(
            resolve(&state, "ctrl-shift-k"),
            Some("command_palette::Toggle")
        );

        fs::write(d.path().join("keymap.json"), "{ not json").unwrap();
        let r = state.reload_keymap(d.path());
        assert!(!r.changed);
        assert_eq!(r.notes.len(), 1);
        assert!(r.notes[0].starts_with("keymap.json: "), "{}", r.notes[0]);
        assert!(
            r.notes[0].ends_with(" — keeping previous keymap"),
            "{}",
            r.notes[0]
        );
        assert_eq!(
            resolve(&state, "ctrl-shift-k"),
            Some("command_palette::Toggle")
        );
    }

    #[test]
    fn deleted_keymap_file_goes_back_to_defaults() {
        let d = tempfile::tempdir().unwrap();
        fs::write(
            d.path().join("keymap.json"),
            r#"[{"bindings":{"ctrl-shift-k":"command_palette::Toggle"}}]"#,
        )
        .unwrap();
        let (mut state, _) = AppState::load(Some(d.path()));
        fs::remove_file(d.path().join("keymap.json")).unwrap();
        assert!(state.reload_keymap(d.path()).changed);
        assert_eq!(resolve(&state, "ctrl-shift-k"), None);
    }

    #[test]
    fn unknown_actions_are_listed_in_one_note() {
        let d = tempfile::tempdir().unwrap();
        fs::write(
            d.path().join("keymap.json"),
            r#"[{"bindings":{"ctrl-1":"nope::One","ctrl-2":"nope::Two"}}]"#,
        )
        .unwrap();
        let (_, notes) = AppState::load(Some(d.path()));
        assert_eq!(notes.len(), 1, "{notes:?}");
        assert!(notes[0].contains("nope::One") && notes[0].contains("nope::Two"));
    }

    #[test]
    fn settings_edit_changes_theme_and_font_and_broken_edit_keeps_them() {
        let d = tempfile::tempdir().unwrap();
        let (mut state, _) = AppState::load(Some(d.path()));
        fs::write(
            d.path().join("settings.json"),
            r#"{"theme":"ms-midnight","terminal_font_size":20}"#,
        )
        .unwrap();
        let r = state.reload_settings(d.path());
        assert!(r.changed && r.notes.is_empty());
        assert_eq!(state.theme.name, "ms-midnight");
        assert_eq!(state.file_settings.terminal_font_size, 20.0);

        fs::write(d.path().join("settings.json"), "{").unwrap();
        let r = state.reload_settings(d.path());
        assert!(!r.changed);
        assert!(r.notes[0].starts_with("settings.json: "), "{}", r.notes[0]);
        assert!(r.notes[0].ends_with(" — keeping previous settings"));
        assert_eq!(state.settings.get().terminal_font_size, 20.0);
        assert_eq!(state.theme.name, "ms-midnight");
    }

    #[test]
    fn reloading_identical_settings_reports_no_change() {
        let d = tempfile::tempdir().unwrap();
        let (mut state, _) = AppState::load(Some(d.path()));
        write_setting_theme(d.path(), "ms-midnight").unwrap();
        state.set_theme_name("ms-midnight");
        assert!(!state.reload_settings(d.path()).changed);
    }

    #[test]
    fn themes_reload_adds_user_theme_and_reports_bad_files_once() {
        let d = tempfile::tempdir().unwrap();
        let (mut state, _) = AppState::load(Some(d.path()));
        let themes = d.path().join("themes");
        fs::create_dir(&themes).unwrap();
        let dark = ms_theme::bundled_themes().remove(0);
        assert_eq!(dark.name, "ms-dark");
        fs::write(
            themes.join("copy.json"),
            include_str!("../../ms-theme/themes/ms-dark.json")
                .replace("\"ms-dark\"", "\"my-copy\""),
        )
        .unwrap();
        fs::write(themes.join("a.json"), "{").unwrap();
        fs::write(themes.join("b.json"), "[]").unwrap();
        let r = state.reload_themes(d.path());
        assert!(state.themes.names().contains(&"my-copy".to_string()));
        assert_eq!(r.notes.len(), 1, "{:?}", r.notes);
        assert!(r.notes[0].contains("a.json") && r.notes[0].contains("b.json"));
        assert!(r.notes[0].ends_with(" — keeping previous themes"));
    }

    fn themes_with_user_file(d: &Path) -> AppState {
        let (mut state, _) = AppState::load(Some(d));
        let themes = d.join("themes");
        fs::create_dir(&themes).unwrap();
        fs::write(
            themes.join("good.json"),
            include_str!("../../ms-theme/themes/ms-dark.json")
                .replace("\"ms-dark\"", "\"my-copy\""),
        )
        .unwrap();
        state.set_theme_name("my-copy");
        assert!(state.reload_themes(d).notes.is_empty());
        assert_eq!(state.theme.name, "my-copy");
        state
    }

    #[test]
    fn broken_active_theme_file_keeps_previous_theme() {
        let d = tempfile::tempdir().unwrap();
        let mut state = themes_with_user_file(d.path());
        let before = state.theme.clone();
        fs::write(d.path().join("themes/good.json"), "{").unwrap();
        let r = state.reload_themes(d.path());
        assert_eq!(state.theme, before);
        assert!(!r.changed);
        assert_eq!(r.notes.len(), 1, "{:?}", r.notes);
        assert!(r.notes[0].contains("good.json"));
    }

    #[test]
    fn empty_active_theme_file_keeps_previous_theme() {
        let d = tempfile::tempdir().unwrap();
        let mut state = themes_with_user_file(d.path());
        let before = state.theme.clone();
        fs::write(d.path().join("themes/good.json"), "").unwrap();
        let r = state.reload_themes(d.path());
        assert_eq!(state.theme, before);
        assert!(state.themes.names().contains(&"my-copy".to_string()));
        assert_eq!(r.notes.len(), 1, "{:?}", r.notes);
    }

    #[test]
    fn deleted_theme_file_is_removed() {
        let d = tempfile::tempdir().unwrap();
        let mut state = themes_with_user_file(d.path());
        fs::remove_file(d.path().join("themes/good.json")).unwrap();
        let r = state.reload_themes(d.path());
        // Only the unknown-theme note: no file failed to load.
        assert_eq!(
            r.notes,
            vec!["Unknown theme 'my-copy' — using ms-dark".to_string()]
        );
        assert!(!state.themes.names().contains(&"my-copy".to_string()));
    }

    const UNKNOWN: &str = "Unknown theme 'nope' — using ms-dark";

    #[test]
    fn unknown_theme_notifies_once_and_falls_back_to_ms_dark() {
        let d = tempfile::tempdir().unwrap();
        fs::write(d.path().join("settings.json"), r#"{"theme":"nope"}"#).unwrap();
        let (mut state, notes) = AppState::load(Some(d.path()));
        assert_eq!(notes, vec![UNKNOWN.to_string()]);
        assert_eq!(state.theme.name, "ms-dark");
        // An unrelated setting changing, or the themes reloading, stays quiet.
        fs::write(
            d.path().join("settings.json"),
            r#"{"theme":"nope","scrollback_lines":5}"#,
        )
        .unwrap();
        let r = state.reload_settings(d.path());
        assert!(r.changed && r.notes.is_empty(), "{:?}", r.notes);
        assert!(state.reload_themes(d.path()).notes.is_empty());
        assert!(state.reload_settings(d.path()).notes.is_empty());
    }

    #[test]
    fn each_distinct_bad_theme_name_notifies_and_a_good_one_rearms() {
        let d = tempfile::tempdir().unwrap();
        let (mut state, _) = AppState::load(Some(d.path()));
        let set = |state: &mut AppState, name: &str| {
            fs::write(
                d.path().join("settings.json"),
                format!(r#"{{"theme":"{name}"}}"#),
            )
            .unwrap();
            state.reload_settings(d.path()).notes
        };
        assert_eq!(set(&mut state, "nope"), vec![UNKNOWN.to_string()]);
        assert_eq!(
            set(&mut state, "other"),
            vec!["Unknown theme 'other' — using ms-dark".to_string()]
        );
        assert!(set(&mut state, "ms-midnight").is_empty());
        assert_eq!(set(&mut state, "nope"), vec![UNKNOWN.to_string()]);
    }

    #[test]
    fn user_theme_named_in_settings_is_not_reported_at_load() {
        let d = tempfile::tempdir().unwrap();
        fs::write(d.path().join("settings.json"), r#"{"theme":"my-copy"}"#).unwrap();
        fs::create_dir(d.path().join("themes")).unwrap();
        fs::write(
            d.path().join("themes/copy.json"),
            include_str!("../../ms-theme/themes/ms-dark.json")
                .replace("\"ms-dark\"", "\"my-copy\""),
        )
        .unwrap();
        let (state, notes) = AppState::load(Some(d.path()));
        assert!(notes.is_empty(), "{notes:?}");
        assert_eq!(state.theme.name, "my-copy");
    }

    #[test]
    fn settings_reload_clears_the_family_cache() {
        let d = tempfile::tempdir().unwrap();
        let (mut state, _) = AppState::load(Some(d.path()));
        state.family_cache.borrow_mut().insert("a", "x".into());
        state.reload_settings(d.path());
        assert!(state.family_cache.borrow().get("a").is_none());
    }
}
