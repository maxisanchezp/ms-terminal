use serde::{Deserialize, Serialize};
use std::fmt;

#[derive(Debug, Clone, PartialEq)]
pub enum ConfigError {
    Json(String),
    Invalid(String),
    Io(String),
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ConfigError::Json(m) => write!(f, "invalid JSON: {m}"),
            ConfigError::Invalid(m) => write!(f, "{m}"),
            ConfigError::Io(m) => write!(f, "I/O error: {m}"),
        }
    }
}

impl std::error::Error for ConfigError {}

#[derive(Deserialize, Serialize, Clone, Debug, PartialEq, Default)]
#[serde(default)]
pub struct UsageSettings {
    pub claude_limits_opt_in: bool,
}

#[derive(Deserialize, Serialize, Clone, Copy, Debug, PartialEq)]
#[serde(default)]
pub struct NotificationSettings {
    /// System notifications for a terminal tab that is not being looked at.
    pub enabled: bool,
    /// Play a sound with each notification.
    pub sound: bool,
    /// Notify when a long command ends.
    pub commands: bool,
    /// Notify when a command that ran at least this long ends; 0 never does.
    pub command_seconds: u32,
    /// Notify what programs report, AI agents among them.
    pub programs: bool,
    /// Notify when a program rings the terminal bell.
    pub bell: bool,
}

impl Default for NotificationSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            sound: true,
            commands: true,
            command_seconds: 10,
            programs: true,
            bell: true,
        }
    }
}

#[derive(Deserialize, Serialize, Clone, Copy, Debug, PartialEq)]
#[serde(default)]
pub struct EditorSettings {
    pub auto_save: bool,
    pub soft_wrap: bool,
    pub tab_size: u8,
    pub line_numbers: bool,
    pub minimap: bool,
}

impl Default for EditorSettings {
    fn default() -> Self {
        Self {
            auto_save: false,
            soft_wrap: false,
            tab_size: 4,
            line_numbers: true,
            minimap: true,
        }
    }
}

#[derive(Deserialize, Serialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum SidebarPosition {
    #[default]
    Left,
    Right,
}

#[derive(Deserialize, Serialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct Settings {
    pub theme: String,
    pub sidebar_position: SidebarPosition,
    pub explorer_show_hidden: bool,
    pub buffer_font_family: String,
    pub buffer_font_size: f32,
    pub terminal_font_family: String,
    pub terminal_font_size: f32,
    pub scrollback_lines: usize,
    pub cursor_blink: bool,
    pub allow_osc52_write: bool,
    pub usage: UsageSettings,
    pub editor: EditorSettings,
    pub notifications: NotificationSettings,
    /// Look for a newer release once a day.
    pub check_for_updates: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            theme: "ms-dark".into(),
            sidebar_position: SidebarPosition::Left,
            explorer_show_hidden: false,
            buffer_font_family: "monospace".into(),
            buffer_font_size: 14.0,
            terminal_font_family: "monospace".into(),
            terminal_font_size: 14.0,
            scrollback_lines: 10_000,
            cursor_blink: true,
            allow_osc52_write: false,
            usage: UsageSettings::default(),
            editor: EditorSettings::default(),
            notifications: NotificationSettings::default(),
            check_for_updates: true,
        }
    }
}

const FONT_SIZE_RANGE: std::ops::RangeInclusive<f32> = 6.0..=72.0;
const TAB_SIZE_RANGE: std::ops::RangeInclusive<u8> = 1..=16;
const MAX_SCROLLBACK_LINES: usize = 1_000_000;

/// Parse `settings.json` content, merging with defaults and validating ranges.
/// Empty or whitespace-only input yields the defaults.
pub fn parse_settings(json: &str) -> Result<Settings, ConfigError> {
    let json = if json.trim().is_empty() { "{}" } else { json };
    let settings: Settings =
        serde_json::from_str(json).map_err(|e| ConfigError::Json(e.to_string()))?;
    validate(&settings)?;
    Ok(settings)
}

fn validate(s: &Settings) -> Result<(), ConfigError> {
    for (name, size) in [
        ("buffer_font_size", s.buffer_font_size),
        ("terminal_font_size", s.terminal_font_size),
    ] {
        if !FONT_SIZE_RANGE.contains(&size) {
            return Err(ConfigError::Invalid(format!(
                "{name} must be between 6 and 72"
            )));
        }
    }
    if s.scrollback_lines > MAX_SCROLLBACK_LINES {
        return Err(ConfigError::Invalid(format!(
            "scrollback_lines must be at most {MAX_SCROLLBACK_LINES}"
        )));
    }
    if !TAB_SIZE_RANGE.contains(&s.editor.tab_size) {
        return Err(ConfigError::Invalid(
            "editor.tab_size must be between 1 and 16".into(),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn partial_settings_merge_with_defaults() {
        let s = parse_settings(r#"{"theme":"ms-light"}"#).unwrap();
        assert_eq!(s.theme, "ms-light");
        assert_eq!(s.terminal_font_size, 14.0);
        assert!(!s.usage.claude_limits_opt_in);
    }

    #[test]
    fn sidebar_position_defaults_to_left_and_accepts_right() {
        assert_eq!(
            parse_settings("{}").unwrap().sidebar_position,
            SidebarPosition::Left
        );
        assert_eq!(
            parse_settings(r#"{"sidebar_position":"right"}"#)
                .unwrap()
                .sidebar_position,
            SidebarPosition::Right
        );
        assert!(parse_settings(r#"{"sidebar_position":"bottom"}"#).is_err());
    }

    #[test]
    fn unknown_fields_are_ignored() {
        assert!(parse_settings(r#"{"future_option":1}"#).is_ok());
    }

    #[test]
    fn invalid_json_is_error() {
        assert!(matches!(parse_settings("{"), Err(ConfigError::Json(_))));
    }

    #[test]
    fn out_of_range_font_size_is_invalid() {
        assert!(matches!(
            parse_settings(r#"{"terminal_font_size":0}"#),
            Err(ConfigError::Invalid(_))
        ));
    }

    #[test]
    fn empty_file_is_defaults() {
        assert_eq!(parse_settings("").unwrap(), Settings::default());
        assert_eq!(parse_settings("  \n\t").unwrap(), Settings::default());
    }

    #[test]
    fn defaults_match_spec() {
        let d = Settings::default();
        assert_eq!(d.theme, "ms-dark");
        assert_eq!(d.buffer_font_family, "monospace");
        assert_eq!(d.buffer_font_size, 14.0);
        assert_eq!(d.terminal_font_family, "monospace");
        assert_eq!(d.scrollback_lines, 10_000);
        assert!(d.cursor_blink);
        assert!(!d.usage.claude_limits_opt_in);
    }

    #[test]
    fn invalid_messages_name_field_and_range() {
        let e = parse_settings(r#"{"terminal_font_size":0}"#).unwrap_err();
        assert_eq!(e.to_string(), "terminal_font_size must be between 6 and 72");
        let e = parse_settings(r#"{"buffer_font_size":100}"#).unwrap_err();
        assert_eq!(e.to_string(), "buffer_font_size must be between 6 and 72");
        let e = parse_settings(r#"{"scrollback_lines":1000001}"#).unwrap_err();
        assert_eq!(e.to_string(), "scrollback_lines must be at most 1000000");
    }

    #[test]
    fn boundaries_are_accepted() {
        let s = parse_settings(
            r#"{"terminal_font_size":6,"buffer_font_size":72,"scrollback_lines":1000000}"#,
        )
        .unwrap();
        assert_eq!(s.scrollback_lines, 1_000_000);
    }

    #[test]
    fn wrong_type_is_json_error() {
        assert!(matches!(
            parse_settings(r#"{"theme":5}"#),
            Err(ConfigError::Json(_))
        ));
    }

    #[test]
    fn editor_settings_defaults_and_validation() {
        let d = Settings::default().editor;
        assert!(!d.auto_save);
        assert!(!d.soft_wrap);
        assert_eq!(d.tab_size, 4);
        assert!(d.line_numbers);
        assert!(d.minimap);

        let off = parse_settings(r#"{"editor":{"minimap":false}}"#).unwrap();
        assert!(!off.editor.minimap);
        assert!(!off.editor.auto_save);
        assert_eq!(off.editor.tab_size, 4);
        assert!(off.editor.line_numbers);

        let s = parse_settings(r#"{"editor":{"soft_wrap":true}}"#).unwrap();
        assert!(s.editor.minimap);
        assert!(!s.editor.auto_save);
        assert!(
            parse_settings(r#"{"editor":{"auto_save":true}}"#)
                .unwrap()
                .editor
                .auto_save
        );
        assert!(s.editor.soft_wrap);
        assert_eq!(s.editor.tab_size, 4);
        assert!(s.editor.line_numbers);

        for bad in [0, 17] {
            let e = parse_settings(&format!(r#"{{"editor":{{"tab_size":{bad}}}}}"#)).unwrap_err();
            assert_eq!(e.to_string(), "editor.tab_size must be between 1 and 16");
            assert!(matches!(e, ConfigError::Invalid(_)));
        }
        assert_eq!(
            parse_settings(r#"{"editor":{"tab_size":16}}"#)
                .unwrap()
                .editor
                .tab_size,
            16
        );
    }
}
