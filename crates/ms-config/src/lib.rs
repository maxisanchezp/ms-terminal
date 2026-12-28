//! Config directory discovery and `settings.json` loading.

pub mod loader;
pub mod paths;
pub mod settings;
pub mod watcher;

pub use loader::{LastGood, load_settings, read_config_file};
pub use paths::{
    KEYMAP_FILE, SETTINGS_FILE, THEMES_DIR, config_dir, config_dir_from, state_dir, state_dir_from,
    windows_dir_from,
};
pub use settings::{
    ConfigError, EditorSettings, NotificationSettings, Settings, SidebarPosition, UsageSettings,
    parse_settings,
};
pub use watcher::{ConfigChange, ConfigWatcher};
