//! Push an ms-theme `ThemeDef` into gpui-kit's global theme.

use std::sync::Arc;

use gpui_kit::component::highlighter::HighlightTheme;
use gpui_kit::component::{Theme, ThemeMode};
use gpui_kit::*;
use ms_config::Settings;
use ms_term_core::Rgb8;
use ms_theme::ThemeDef;

pub(crate) fn hsla(c: Rgb8) -> Hsla {
    rgb((u32::from(c.r) << 16) | (u32::from(c.g) << 8) | u32::from(c.b)).into()
}

fn hex(c: Rgb8) -> String {
    format!("#{:02x}{:02x}{:02x}", c.r, c.g, c.b)
}

fn light_surface(c: Rgb8) -> bool {
    (299 * u32::from(c.r) + 587 * u32::from(c.g) + 114 * u32::from(c.b)) >= 128_000
}

/// The kit's `HighlightTheme` JSON for `theme` (Zed-compatible format; keys
/// confirmed against `gpui-component-0.11.0/src/highlighter/registry.rs`).
pub fn highlight_theme_json(theme: &ThemeDef) -> serde_json::Value {
    use serde_json::{Map, Value, json};
    let (ui, sx) = (&theme.ui, &theme.syntax);
    let mut syntax = Map::new();
    let mut put = |names: &[&str], c: Rgb8, italic: bool| {
        let style = if italic {
            json!({ "color": hex(c), "font_style": "italic" })
        } else {
            json!({ "color": hex(c) })
        };
        for n in names {
            syntax.insert((*n).to_string(), style.clone());
        }
    };
    put(&["keyword", "preproc"], sx.keyword, false);
    put(
        &[
            "string",
            "string.escape",
            "string.regex",
            "string.special",
            "string.special.symbol",
        ],
        sx.string,
        false,
    );
    put(&["comment", "comment.doc"], sx.comment, sx.comment_italic);
    put(&["function", "constructor"], sx.function, false);
    put(&["type", "enum", "variant"], sx.ty, false);
    put(&["number"], sx.number, false);
    put(&["constant", "boolean"], sx.constant, false);
    put(&["variable", "variable.special"], sx.variable, false);
    put(&["operator"], sx.operator, false);
    put(
        &[
            "punctuation",
            "punctuation.bracket",
            "punctuation.delimiter",
            "punctuation.list_marker",
            "punctuation.special",
        ],
        sx.punctuation,
        false,
    );
    put(&["property"], sx.property, false);
    put(&["tag", "tag.doctype"], sx.tag, false);
    put(&["attribute", "label"], sx.attribute, false);
    json!({
        "name": theme.name,
        "appearance": if light_surface(ui.background) { "light" } else { "dark" },
        "style": {
            "editor.background": hex(ui.background),
            "editor.foreground": hex(ui.foreground),
            "editor.line_number": hex(ui.muted_foreground),
            "editor.active_line_number": hex(ui.foreground),
            "editor.active_line.background": hex(ui.panel),
            "editor.invisible": hex(ui.border),
            "syntax": Value::Object(syntax),
        }
    })
}

pub(crate) fn window_backdrop(theme: &ThemeDef) -> WindowBackgroundAppearance {
    if theme.glass {
        WindowBackgroundAppearance::Blurred
    } else {
        WindowBackgroundAppearance::Opaque
    }
}

/// Match native controls and application surfaces to the selected palette.
pub fn apply_theme(theme: &ThemeDef, settings: &Settings, cx: &mut App) {
    // Mode first; `update` after, because changing mode reloads colours.
    Theme::change(
        if light_surface(theme.ui.background) {
            ThemeMode::Light
        } else {
            ThemeMode::Dark
        },
        None,
        cx,
    );
    let ui = theme.ui;
    let (bg, panel, fg) = (hsla(ui.background), hsla(ui.panel), hsla(ui.foreground));
    let (border, muted_fg) = (hsla(ui.border), hsla(ui.muted_foreground));
    let (selection, accent) = (hsla(ui.selection), hsla(ui.accent));
    let caret = hsla(theme.terminal.cursor);
    let highlight = serde_json::from_value::<HighlightTheme>(highlight_theme_json(theme))
        .map(Arc::new)
        .map_err(|e| {
            eprintln!(
                "ms-terminal: highlight theme {:?} rejected: {e}",
                theme.name
            )
        })
        .ok();
    let family = settings.terminal_font_family.clone();
    let font_size = settings.terminal_font_size;
    Theme::update(cx, |t| {
        let c = &mut t.colors;
        // The root supplies the dark tint. Child chrome adds a lighter wash.
        c.background = if theme.glass { bg.opacity(0.72) } else { bg };
        let chrome = if theme.glass {
            panel.opacity(0.45)
        } else {
            panel
        };
        c.foreground = fg;
        c.border = border;
        c.muted_foreground = muted_fg;
        c.selection = selection;
        c.primary = accent;
        c.primary_foreground = if light_surface(ui.accent) {
            rgb(0x101318).into()
        } else {
            rgb(0xfafafa).into()
        };
        let hover = panel.blend(fg.opacity(0.08));
        c.accent = selection;
        c.accent_foreground = fg;
        c.secondary = panel;
        c.secondary_foreground = fg;
        c.secondary_hover = hover;
        c.secondary_active = selection;
        c.button_secondary = panel;
        c.button_secondary_foreground = fg;
        c.button_secondary_hover = hover;
        c.button_secondary_active = selection;
        c.button_primary = accent;
        c.button_primary_foreground = c.primary_foreground;
        c.button_primary_hover = accent.blend(c.primary_foreground.opacity(0.08));
        c.button_primary_active = accent.blend(c.primary_foreground.opacity(0.14));
        c.tab_bar_segmented = panel;
        c.sidebar_accent = selection;
        c.sidebar_accent_foreground = fg;
        c.ring = accent;
        c.caret = caret;
        // Panel surfaces.
        c.popover = panel;
        c.sidebar = chrome;
        c.sidebar_border = border;
        c.sidebar_foreground = fg;
        c.title_bar = chrome;
        c.title_bar_border = border;
        c.tab_bar = chrome;
        c.tab = panel;
        c.tab_active = bg;
        c.tab_foreground = muted_fg;
        c.tab_active_foreground = fg;
        c.list = bg;
        c.list_even = bg;
        c.list_head = panel;
        c.list_hover = hover;
        c.list_active = selection;
        c.muted = panel;
        c.popover_foreground = fg;
        c.window_border = border;
        if let Some(ht) = highlight {
            t.highlight_theme = ht;
        }
        t.cursor_blink = if settings.cursor_blink {
            Default::default()
        } else {
            gpui_kit::component::input::CursorBlink::steady()
        };
        t.mono_font_family = family.into();
        t.mono_font_size = px(font_size);
    });
    let backdrop = window_backdrop(theme);
    cx.defer(move |cx| {
        for handle in cx.windows() {
            let _ = handle.update(cx, |_, window, _| {
                window.set_background_appearance(backdrop)
            });
        }
    });
    cx.refresh_windows();
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;

    fn close(a: Hsla, b: Hsla) -> bool {
        (a.h - b.h).abs() < 1e-3 && (a.s - b.s).abs() < 1e-3 && (a.l - b.l).abs() < 1e-3
    }

    #[test]
    fn highlight_theme_round_trips_through_the_kit_type() {
        for t in ms_theme::bundled_themes() {
            let ht: HighlightTheme = serde_json::from_value(highlight_theme_json(&t))
                .unwrap_or_else(|e| panic!("{}: {e}", t.name));
            let kw = ht.style("keyword").expect("keyword style").color.unwrap();
            assert!(close(kw, hsla(t.syntax.keyword)), "{}", t.name);
            let st = ht
                .style("string.escape")
                .expect("string.escape")
                .color
                .unwrap();
            assert!(close(st, hsla(t.syntax.string)), "{}", t.name);
            let cm = ht.style("comment").unwrap();
            assert_eq!(cm.font_style, Some(gpui_kit::FontStyle::Italic));
            // Dotted names without their own entry fall back to the prefix.
            let m = ht
                .style("function.method")
                .expect("fallback")
                .color
                .unwrap();
            assert!(close(m, hsla(t.syntax.function)), "{}", t.name);
            let bg = ht.style.editor_background.expect("editor background");
            assert!(close(bg, hsla(t.ui.background)), "{}", t.name);
        }
    }

    #[test]
    fn every_capture_and_editor_slot_maps_to_its_theme_colour() {
        for t in ms_theme::bundled_themes() {
            let ht: HighlightTheme = serde_json::from_value(highlight_theme_json(&t)).unwrap();
            let sx = &t.syntax;
            let captures = [
                ("keyword", sx.keyword),
                ("string", sx.string),
                ("comment", sx.comment),
                ("function", sx.function),
                ("type", sx.ty),
                ("number", sx.number),
                ("constant", sx.constant),
                ("variable", sx.variable),
                ("operator", sx.operator),
                ("punctuation", sx.punctuation),
                ("property", sx.property),
                ("tag", sx.tag),
                ("attribute", sx.attribute),
            ];
            for (name, expected) in captures {
                let got = ht
                    .style(name)
                    .unwrap_or_else(|| panic!("{}: no style for {name}", t.name))
                    .color
                    .unwrap_or_else(|| panic!("{}: no colour for {name}", t.name));
                assert!(close(got, hsla(expected)), "{}: {name}", t.name);
            }
            let line_number = ht.style.editor_line_number.expect("line number colour");
            assert!(
                close(line_number, hsla(t.ui.muted_foreground)),
                "{}",
                t.name
            );
            let active = ht.style.editor_active_line.expect("active line colour");
            assert!(close(active, hsla(t.ui.panel)), "{}", t.name);
        }
    }

    #[test]
    fn comment_italic_can_be_turned_off() {
        let mut t = ms_theme::bundled_themes().remove(0);
        t.syntax.comment_italic = false;
        let ht: HighlightTheme = serde_json::from_value(highlight_theme_json(&t)).unwrap();
        assert_eq!(ht.style("comment").unwrap().font_style, None);
    }
}
