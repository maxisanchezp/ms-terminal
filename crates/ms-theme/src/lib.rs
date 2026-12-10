//! Theme model, bundled dark themes and user theme loading.

use std::path::Path;

use ms_config::ConfigError;
use ms_term_core::{Palette, Rgb8};
use serde::Deserialize;

/// Colours for the application chrome.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct UiColors {
    pub background: Rgb8,
    pub panel: Rgb8,
    pub border: Rgb8,
    pub foreground: Rgb8,
    pub muted_foreground: Rgb8,
    pub selection: Rgb8,
    pub accent: Rgb8,
}

/// Syntax highlight colours for the editor.
#[derive(Clone, Debug, PartialEq)]
pub struct SyntaxColors {
    pub keyword: Rgb8,
    pub string: Rgb8,
    pub comment: Rgb8,
    pub function: Rgb8,
    /// JSON key `"type"`.
    pub ty: Rgb8,
    pub number: Rgb8,
    pub constant: Rgb8,
    pub variable: Rgb8,
    pub operator: Rgb8,
    pub punctuation: Rgb8,
    pub property: Rgb8,
    pub tag: Rgb8,
    pub attribute: Rgb8,
    /// Render comments in italics. JSON key `"comment_italic"`, default true.
    pub comment_italic: bool,
}

/// A complete theme: chrome colours, terminal palette and syntax colours.
#[derive(Clone, Debug, PartialEq)]
pub struct ThemeDef {
    pub name: String,
    pub glass: bool,
    pub ui: UiColors,
    pub terminal: Palette,
    pub selection: Rgb8,
    pub syntax: SyntaxColors,
}

#[derive(Deserialize)]
struct RawTheme {
    name: String,
    #[serde(default)]
    glass: bool,
    ui: RawUi,
    terminal: RawTerminal,
    syntax: Option<RawSyntax>,
}

/// Every colour is optional here so a missing key can be reported as
/// `syntax.<key>` rather than as a serde field error.
#[derive(Deserialize)]
struct RawSyntax {
    keyword: Option<String>,
    string: Option<String>,
    comment: Option<String>,
    function: Option<String>,
    #[serde(rename = "type")]
    ty: Option<String>,
    number: Option<String>,
    constant: Option<String>,
    variable: Option<String>,
    operator: Option<String>,
    punctuation: Option<String>,
    property: Option<String>,
    tag: Option<String>,
    attribute: Option<String>,
    #[serde(default = "default_true")]
    comment_italic: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Deserialize)]
struct RawUi {
    background: String,
    panel: String,
    border: String,
    foreground: String,
    muted_foreground: String,
    selection: String,
    accent: String,
}

#[derive(Deserialize)]
struct RawTerminal {
    foreground: String,
    background: String,
    cursor: String,
    selection: String,
    ansi: Vec<String>,
}

fn colour(field: &str, value: &str) -> Result<Rgb8, ConfigError> {
    let bad = || ConfigError::Invalid(format!("{field}: expected #rrggbb, got {value:?}"));
    let digits = value.strip_prefix('#').ok_or_else(bad)?;
    if digits.len() != 6 || !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(bad());
    }
    let v = u32::from_str_radix(digits, 16).map_err(|_| bad())?;
    Ok(Rgb8 {
        r: (v >> 16) as u8,
        g: (v >> 8) as u8,
        b: v as u8,
    })
}

fn syntax_colour(key: &str, value: &Option<String>) -> Result<Rgb8, ConfigError> {
    let field = format!("syntax.{key}");
    match value {
        Some(v) => colour(&field, v),
        None => Err(ConfigError::Invalid(format!("{field}: missing"))),
    }
}

fn parse_syntax(r: &RawSyntax) -> Result<SyntaxColors, ConfigError> {
    Ok(SyntaxColors {
        keyword: syntax_colour("keyword", &r.keyword)?,
        string: syntax_colour("string", &r.string)?,
        comment: syntax_colour("comment", &r.comment)?,
        function: syntax_colour("function", &r.function)?,
        ty: syntax_colour("type", &r.ty)?,
        number: syntax_colour("number", &r.number)?,
        constant: syntax_colour("constant", &r.constant)?,
        variable: syntax_colour("variable", &r.variable)?,
        operator: syntax_colour("operator", &r.operator)?,
        punctuation: syntax_colour("punctuation", &r.punctuation)?,
        property: syntax_colour("property", &r.property)?,
        tag: syntax_colour("tag", &r.tag)?,
        attribute: syntax_colour("attribute", &r.attribute)?,
        comment_italic: r.comment_italic,
    })
}

/// `ms-dark`'s syntax colours, used by themes that have no `"syntax"` key.
fn ms_dark_syntax() -> SyntaxColors {
    let raw: RawTheme = serde_json::from_str(include_str!("../themes/ms-dark.json"))
        .expect("bundled theme is valid");
    parse_syntax(&raw.syntax.expect("ms-dark has syntax")).expect("bundled theme is valid")
}

/// Parse and validate a theme from JSON.
pub fn parse_theme(json: &str) -> Result<ThemeDef, ConfigError> {
    let raw: RawTheme = serde_json::from_str(json).map_err(|e| ConfigError::Json(e.to_string()))?;
    let u = &raw.ui;
    let t = &raw.terminal;
    if t.ansi.len() != 16 {
        return Err(ConfigError::Invalid(format!(
            "terminal.ansi: expected 16 entries, got {}",
            t.ansi.len()
        )));
    }
    let mut ansi = [Rgb8 { r: 0, g: 0, b: 0 }; 16];
    for (i, c) in t.ansi.iter().enumerate() {
        ansi[i] = colour(&format!("terminal.ansi[{i}]"), c)?;
    }
    Ok(ThemeDef {
        name: raw.name,
        glass: raw.glass,
        ui: UiColors {
            background: colour("ui.background", &u.background)?,
            panel: colour("ui.panel", &u.panel)?,
            border: colour("ui.border", &u.border)?,
            foreground: colour("ui.foreground", &u.foreground)?,
            muted_foreground: colour("ui.muted_foreground", &u.muted_foreground)?,
            selection: colour("ui.selection", &u.selection)?,
            accent: colour("ui.accent", &u.accent)?,
        },
        terminal: Palette {
            ansi,
            foreground: colour("terminal.foreground", &t.foreground)?,
            background: colour("terminal.background", &t.background)?,
            cursor: colour("terminal.cursor", &t.cursor)?,
        },
        selection: colour("terminal.selection", &t.selection)?,
        syntax: match &raw.syntax {
            Some(r) => parse_syntax(r)?,
            None => ms_dark_syntax(),
        },
    })
}

/// The themes shipped with the app.
const BUNDLED: &[(&str, &str)] = &[
    ("ms-dark", include_str!("../themes/ms-dark.json")),
    ("ms-midnight", include_str!("../themes/ms-midnight.json")),
    ("ms-paper", include_str!("../themes/ms-paper.json")),
    ("ms-glass", include_str!("../themes/ms-glass.json")),
];

pub fn bundled_theme_json(name: &str) -> Option<&'static str> {
    BUNDLED
        .iter()
        .find(|(id, _)| *id == name)
        .map(|(_, json)| *json)
}

pub fn bundled_themes() -> Vec<ThemeDef> {
    BUNDLED
        .iter()
        .map(|(_, json)| parse_theme(json).expect("bundled theme is valid"))
        .collect()
}

/// Bundled plus user themes; user themes override bundled ones by name.
pub struct ThemeSet {
    themes: Vec<ThemeDef>,
}

impl ThemeSet {
    pub fn new(user_themes: Vec<ThemeDef>) -> Self {
        let mut themes = bundled_themes();
        for user in user_themes {
            match themes.iter_mut().find(|t| t.name == user.name) {
                Some(slot) => *slot = user,
                None => themes.push(user),
            }
        }
        ThemeSet { themes }
    }

    /// Theme names, sorted.
    pub fn names(&self) -> Vec<String> {
        let mut names: Vec<String> = self.themes.iter().map(|t| t.name.clone()).collect();
        names.sort();
        names
    }

    /// The named theme, or `ms-dark` when unknown.
    pub fn get_or_default(&self, name: &str) -> &ThemeDef {
        self.themes
            .iter()
            .find(|t| t.name == name)
            .or_else(|| self.themes.iter().find(|t| t.name == "ms-dark"))
            .expect("ms-dark is always present")
    }
}

/// Load every `*.json` theme in `themes_dir`, sorted by file name.
/// Returns the valid themes and one `"<file name>: <error>"` per failure.
pub fn load_user_themes(themes_dir: &Path) -> (Vec<ThemeDef>, Vec<String>) {
    let (files, failures) = load_user_theme_files(themes_dir);
    (
        files.into_iter().map(|(_, t)| t).collect(),
        failures
            .into_iter()
            .map(|(file, e)| format!("{file}: {e}"))
            .collect(),
    )
}

/// `(file name, theme)` successes and `(file name, error)` failures.
pub type ThemeFiles = (Vec<(String, ThemeDef)>, Vec<(String, String)>);

/// Like [`load_user_themes`] but keyed by file name: valid `(file name, theme)`
/// pairs and `(file name, error)` failures, so callers can keep a broken
/// file's previous theme.
pub fn load_user_theme_files(themes_dir: &Path) -> ThemeFiles {
    let Ok(entries) = std::fs::read_dir(themes_dir) else {
        return (vec![], vec![]);
    };
    let mut files: Vec<_> = entries
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.is_file() && p.extension().is_some_and(|x| x == "json"))
        .collect();
    files.sort_by(|a, b| a.file_name().cmp(&b.file_name()));
    let mut themes = vec![];
    let mut errors = vec![];
    for path in files {
        let file = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        match std::fs::read_to_string(&path)
            .map_err(|e| ConfigError::Io(e.to_string()))
            .and_then(|s| parse_theme(&s))
        {
            Ok(t) => themes.push((file, t)),
            Err(e) => errors.push((file, describe(&e))),
        }
    }
    (themes, errors)
}

fn describe(e: &ConfigError) -> String {
    match e {
        ConfigError::Json(m) | ConfigError::Invalid(m) | ConfigError::Io(m) => m.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dark_json(ansi_count: usize, accent: &str) -> String {
        let ansi: Vec<String> = (0..ansi_count).map(|_| "\"#000000\"".into()).collect();
        format!(
            r##"{{"name":"t","ui":{{"background":"#000000","panel":"#000000","border":"#000000",
"foreground":"#ffffff","muted_foreground":"#ffffff","selection":"#000000","accent":"{accent}"}},
"terminal":{{"foreground":"#ffffff","background":"#000000","cursor":"#ffffff","selection":"#111111",
"ansi":[{}]}}}}"##,
            ansi.join(",")
        )
    }

    #[test]
    fn bundled_themes_include_dark_and_light_palettes() {
        let t = bundled_themes();
        assert_eq!(
            t.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(),
            ["ms-dark", "ms-midnight", "ms-paper", "ms-glass"]
        );
        assert!(t[2].ui.background.r > 220);
        assert!(t[3].glass);
        assert!(t[..3].iter().all(|theme| !theme.glass));
        for th in &t[..2] {
            let b = th.ui.background;
            assert!(
                (b.r as u32 + b.g as u32 + b.b as u32) < 3 * 64,
                "{} must be dark",
                th.name
            );
        }
    }

    #[test]
    fn ms_dark_terminal_matches_default_palette() {
        assert_eq!(bundled_themes()[0].terminal, Palette::default_dark());
    }

    #[test]
    fn wrong_ansi_length_is_invalid() {
        match parse_theme(&dark_json(15, "#61afef")) {
            Err(ConfigError::Invalid(m)) => assert!(m.contains("ansi"), "{m}"),
            other => panic!("expected Invalid, got {other:?}"),
        }
    }

    #[test]
    fn bad_colour_is_invalid() {
        match parse_theme(&dark_json(16, "#12345")) {
            Err(ConfigError::Invalid(m)) => assert!(m.contains("ui.accent"), "{m}"),
            other => panic!("expected Invalid, got {other:?}"),
        }
    }

    #[test]
    fn uppercase_hex_is_accepted() {
        let t = parse_theme(&dark_json(16, "#61AFEF")).unwrap();
        assert_eq!(
            t.ui.accent,
            Rgb8 {
                r: 0x61,
                g: 0xaf,
                b: 0xef
            }
        );
    }

    #[test]
    fn unknown_theme_falls_back_to_ms_dark() {
        assert_eq!(ThemeSet::new(vec![]).get_or_default("nope").name, "ms-dark");
    }

    #[test]
    fn user_theme_overrides_bundled_by_name() {
        let mut user = bundled_themes().remove(0);
        user.ui.accent = Rgb8 { r: 1, g: 2, b: 3 };
        let set = ThemeSet::new(vec![user.clone()]);
        assert_eq!(set.get_or_default("ms-dark").ui.accent, user.ui.accent);
        assert_eq!(
            set.names(),
            ["ms-dark", "ms-glass", "ms-midnight", "ms-paper"]
        );
    }

    #[test]
    fn last_duplicate_user_theme_wins() {
        let mut a = bundled_themes().remove(0);
        a.name = "x".into();
        let mut b = a.clone();
        b.ui.accent = Rgb8 { r: 9, g: 9, b: 9 };
        let set = ThemeSet::new(vec![a, b.clone()]);
        assert_eq!(set.get_or_default("x").ui.accent, b.ui.accent);
    }

    #[test]
    fn load_user_themes_reports_bad_files() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("good.json"), dark_json(16, "#61afef")).unwrap();
        std::fs::write(dir.path().join("bad.json"), "{").unwrap();
        std::fs::write(dir.path().join("notes.txt"), "hi").unwrap();
        let (themes, errors) = load_user_themes(dir.path());
        assert_eq!(themes.len(), 1);
        assert_eq!(errors.len(), 1);
        assert!(errors[0].starts_with("bad.json: "), "{}", errors[0]);
    }

    #[test]
    fn missing_dir_is_empty() {
        let dir = tempfile::tempdir().unwrap();
        let (t, e) = load_user_themes(&dir.path().join("nope"));
        assert!(t.is_empty() && e.is_empty());
    }

    fn syntax_json(extra: &str) -> String {
        let keys = [
            "keyword",
            "string",
            "comment",
            "function",
            "type",
            "number",
            "constant",
            "variable",
            "operator",
            "punctuation",
            "property",
            "tag",
            "attribute",
        ];
        let body: Vec<String> = keys
            .iter()
            .map(|k| format!("\"{k}\":\"#010203\""))
            .collect();
        format!("{{{}{extra}}}", body.join(","))
    }

    /// `dark_json` with a `"syntax"` object spliced in.
    fn with_syntax(syntax: &str) -> String {
        let base = dark_json(16, "#61afef");
        let trimmed = base.trim_end().strip_suffix('}').unwrap();
        format!("{trimmed},\"syntax\":{syntax}}}")
    }

    #[test]
    fn bundled_themes_have_syntax() {
        let t = bundled_themes();
        assert_eq!(
            t[0].syntax.keyword,
            Rgb8 {
                r: 0xc6,
                g: 0x78,
                b: 0xdd
            }
        );
        assert_eq!(
            t[0].syntax.ty,
            Rgb8 {
                r: 0xe5,
                g: 0xc0,
                b: 0x7b
            }
        );
        assert_eq!(
            t[1].syntax.keyword,
            Rgb8 {
                r: 0xc7,
                g: 0x92,
                b: 0xea
            }
        );
        assert_eq!(
            t[1].syntax.attribute,
            Rgb8 {
                r: 0xff,
                g: 0xcb,
                b: 0x6b
            }
        );
        assert!(t[0].syntax.comment_italic && t[1].syntax.comment_italic);
    }

    #[test]
    fn missing_syntax_falls_back_to_ms_dark() {
        let t = parse_theme(&dark_json(16, "#61afef")).unwrap();
        assert_eq!(t.syntax, bundled_themes()[0].syntax);
    }

    #[test]
    fn bad_syntax_colour_is_invalid() {
        let json =
            with_syntax(&syntax_json("").replace("\"keyword\":\"#010203\"", "\"keyword\":\"#12\""));
        match parse_theme(&json) {
            Err(ConfigError::Invalid(m)) => assert!(m.contains("syntax.keyword"), "{m}"),
            other => panic!("expected Invalid, got {other:?}"),
        }
    }

    #[test]
    fn partial_syntax_names_the_missing_key() {
        let json = with_syntax(&syntax_json("").replace(",\"type\":\"#010203\"", ""));
        match parse_theme(&json) {
            Err(ConfigError::Invalid(m)) => assert!(m.contains("syntax.type"), "{m}"),
            other => panic!("expected Invalid, got {other:?}"),
        }
    }

    #[test]
    fn comment_italic_defaults_true_and_can_be_disabled() {
        let on = parse_theme(&with_syntax(&syntax_json(""))).unwrap();
        assert!(on.syntax.comment_italic);
        assert_eq!(on.syntax.ty, Rgb8 { r: 1, g: 2, b: 3 });
        let off = parse_theme(&with_syntax(&syntax_json(",\"comment_italic\":false"))).unwrap();
        assert!(!off.syntax.comment_italic);
    }
}
