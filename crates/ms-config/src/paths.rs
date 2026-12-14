use std::ffi::OsStr;
use std::path::{Path, PathBuf};

pub const SETTINGS_FILE: &str = "settings.json";
pub const KEYMAP_FILE: &str = "keymap.json";
pub const THEMES_DIR: &str = "themes";

const APP_DIR: &str = "ms-terminal";

/// Pure resolution of the config directory. An empty or relative
/// `XDG_CONFIG_HOME` or `HOME` is treated as unset (the XDG spec requires
/// absolute paths).
pub fn config_dir_from(xdg_config_home: Option<&OsStr>, home: Option<&OsStr>) -> Option<PathBuf> {
    if let Some(xdg) = xdg_config_home {
        let xdg = Path::new(xdg);
        if xdg.is_absolute() {
            return Some(xdg.join(APP_DIR));
        }
    }
    let home = Path::new(home?);
    home.is_absolute()
        .then(|| home.join(".config").join(APP_DIR))
}

/// Config directory for the current process environment.
pub fn config_dir() -> Option<PathBuf> {
    config_dir_from(
        platform_base("XDG_CONFIG_HOME", "Library/Application Support").as_deref(),
        std::env::var_os("HOME").as_deref(),
    )
}

/// Pure resolution of the state directory (`XDG_STATE_HOME`, falling back to
/// `$HOME/.local/state`). Empty or relative values are treated as unset.
pub fn state_dir_from(xdg_state_home: Option<&OsStr>, home: Option<&OsStr>) -> Option<PathBuf> {
    if let Some(xdg) = xdg_state_home {
        let xdg = Path::new(xdg);
        if xdg.is_absolute() {
            return Some(xdg.join(APP_DIR));
        }
    }
    let home = Path::new(home?);
    home.is_absolute()
        .then(|| home.join(".local").join("state").join(APP_DIR))
}

/// State directory for the current process environment.
pub fn state_dir() -> Option<PathBuf> {
    state_dir_from(
        platform_base("XDG_STATE_HOME", "Library/Application Support").as_deref(),
        std::env::var_os("HOME").as_deref(),
    )
}

fn platform_base(variable: &str, macos_base: &str) -> Option<std::ffi::OsString> {
    let override_path = std::env::var_os(variable).filter(|path| Path::new(path).is_absolute());
    if cfg!(target_os = "macos") && override_path.is_none() {
        let home = PathBuf::from(std::env::var_os("HOME")?);
        return home
            .is_absolute()
            .then(|| home.join(macos_base).into_os_string());
    }
    override_path
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn state_dir_rules() {
        assert_eq!(
            state_dir_from(Some("/x".as_ref()), Some("/h".as_ref())),
            Some("/x/ms-terminal".into())
        );
        assert_eq!(
            state_dir_from(Some("".as_ref()), Some("/h".as_ref())),
            Some("/h/.local/state/ms-terminal".into())
        );
        assert_eq!(
            state_dir_from(Some("rel/st".as_ref()), Some("/h".as_ref())),
            Some("/h/.local/state/ms-terminal".into())
        );
        assert_eq!(state_dir_from(None, Some("".as_ref())), None);
        assert_eq!(state_dir_from(None, Some("rel/home".as_ref())), None);
        assert_eq!(state_dir_from(None, None), None);
    }

    #[test]
    fn xdg_wins_then_home_fallback() {
        assert_eq!(
            config_dir_from(Some("/x".as_ref()), Some("/h".as_ref())),
            Some("/x/ms-terminal".into())
        );
        assert_eq!(
            config_dir_from(Some("".as_ref()), Some("/h".as_ref())),
            Some("/h/.config/ms-terminal".into())
        );
        assert_eq!(config_dir_from(None, None), None);
    }

    #[test]
    fn empty_or_relative_home_is_unset() {
        assert_eq!(config_dir_from(None, Some("".as_ref())), None);
        assert_eq!(config_dir_from(None, Some("rel/home".as_ref())), None);
        assert_eq!(config_dir_from(Some("".as_ref()), Some("".as_ref())), None);
    }

    #[test]
    fn relative_xdg_is_ignored() {
        assert_eq!(
            config_dir_from(Some("rel/cfg".as_ref()), Some("/h".as_ref())),
            Some("/h/.config/ms-terminal".into())
        );
    }
}
