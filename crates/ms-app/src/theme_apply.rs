//! Push an ms-theme `ThemeDef` into gpui-kit's global theme.

use gpui_kit::component::{Theme, ThemeMode};
use gpui_kit::*;
use ms_config::Settings;
use ms_term_core::Rgb8;
use ms_theme::ThemeDef;

fn hsla(c: Rgb8) -> Hsla {
    rgb((u32::from(c.r) << 16) | (u32::from(c.g) << 8) | u32::from(c.b)).into()
}

/// Force dark mode and overwrite gpui-kit colours so no light surface remains.
pub fn apply_theme(theme: &ThemeDef, settings: &Settings, cx: &mut App) {
    // Mode first; `update` after, because changing mode reloads colours.
    Theme::change(ThemeMode::Dark, None, cx);
    let ui = theme.ui;
    let (bg, panel, fg) = (hsla(ui.background), hsla(ui.panel), hsla(ui.foreground));
    let (border, muted_fg) = (hsla(ui.border), hsla(ui.muted_foreground));
    let (selection, accent) = (hsla(ui.selection), hsla(ui.accent));
    let caret = hsla(theme.terminal.cursor);
    let family = settings.terminal_font_family.clone();
    let font_size = settings.terminal_font_size;
    Theme::update(cx, |t| {
        let c = &mut t.colors;
        c.background = bg;
        c.foreground = fg;
        c.border = border;
        c.muted_foreground = muted_fg;
        c.selection = selection;
        c.primary = accent;
        c.caret = caret;
        // Panel surfaces.
        c.popover = panel;
        c.sidebar = panel;
        c.sidebar_border = border;
        c.sidebar_foreground = fg;
        c.title_bar = panel;
        c.title_bar_border = border;
        c.tab_bar = panel;
        c.tab = panel;
        c.tab_active = bg;
        c.tab_foreground = muted_fg;
        c.tab_active_foreground = fg;
        c.list = bg;
        c.list_even = bg;
        c.list_head = panel;
        c.list_hover = panel;
        c.list_active = selection;
        c.muted = panel;
        c.popover_foreground = fg;
        c.window_border = border;
        t.mono_font_family = family.into();
        t.mono_font_size = px(font_size);
    });
    cx.refresh_windows();
}
