//! Shared settings and theme, read by views.

use gpui_kit::Global;
use ms_config::Settings;
use ms_theme::ThemeDef;

/// The active settings and theme. Task 10 evolves this.
pub struct ShellConfig {
    pub settings: Settings,
    pub theme: ThemeDef,
}

impl Global for ShellConfig {}
