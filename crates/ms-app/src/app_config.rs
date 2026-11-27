//! Shared settings, theme and keymap, read by views.

use gpui_kit::Global;
use ms_config::Settings;
use ms_keymap::{CommandRegistry, Keymap};
use ms_theme::{ThemeDef, ThemeSet};

/// The active settings, theme and keymap. Task 10 adds hot reload.
pub struct ShellConfig {
    pub settings: Settings,
    pub theme: ThemeDef,
    /// Bundled and user themes, for the theme picker.
    pub themes: ThemeSet,
    pub keymap: Keymap,
    pub registry: CommandRegistry,
}

impl Global for ShellConfig {}

/// Defaults plus the user's `keymap.json` text, if any. A parse error yields the
/// defaults and the error message.
pub fn keymap_from_user_text(user: Option<&str>) -> (Keymap, Option<String>) {
    let defaults = Keymap::defaults();
    match user {
        None => (defaults, None),
        Some(text) => match Keymap::with_user_overrides(&defaults, text) {
            Ok(km) => (km, None),
            Err(e) => (defaults, Some(e.to_string())),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ks(s: &str) -> ms_keymap::Keystroke {
        s.parse().unwrap()
    }

    #[test]
    fn no_user_file_gives_defaults() {
        let (km, err) = keymap_from_user_text(None);
        assert!(err.is_none());
        assert_eq!(
            km.resolve(&ks("ctrl-shift-p"), &["Workspace"]),
            Some("command_palette::Toggle")
        );
    }

    #[test]
    fn user_override_applies() {
        let (km, err) =
            keymap_from_user_text(Some(r#"[{"bindings":{"ctrl-k":"workspace::Quit"}}]"#));
        assert!(err.is_none());
        assert_eq!(
            km.resolve(&ks("ctrl-k"), &["Workspace"]),
            Some("workspace::Quit")
        );
    }

    #[test]
    fn invalid_user_file_falls_back_to_defaults_with_error() {
        let (km, err) = keymap_from_user_text(Some("{ not json"));
        assert!(err.is_some());
        assert_eq!(
            km.resolve(&ks("ctrl-shift-p"), &["Workspace"]),
            Some("command_palette::Toggle")
        );
    }
}
