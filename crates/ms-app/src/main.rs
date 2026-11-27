#[allow(dead_code)] // consumed by the terminal view in Task 6
mod metrics;
mod theme_apply;

use gpui_kit::component::{ActiveTheme as _, TitleBar};
use gpui_kit::*;
use ms_config::{Settings, THEMES_DIR, config_dir, load_settings};
use ms_theme::{ThemeSet, load_user_themes};

/// Minimal root view; Task 6 replaces the body.
struct RootView;

impl Render for RootView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(cx.theme().background)
            .child(TitleBar::new().child("ms-terminal"))
    }
}

fn main() {
    let dir = config_dir();
    let mut load_error: Option<String> = None;
    let settings = match &dir {
        Some(d) => load_settings(d).unwrap_or_else(|e| {
            load_error = Some(e.to_string());
            Settings::default()
        }),
        None => Settings::default(),
    };
    let user_themes = dir
        .as_ref()
        .map(|d| load_user_themes(&d.join(THEMES_DIR)).0)
        .unwrap_or_default();
    let themes = ThemeSet::new(user_themes);
    let theme = themes.get_or_default(&settings.theme).clone();
    if let Some(e) = &load_error {
        eprintln!("ms-terminal: settings error (using defaults): {e}");
    }

    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(move |cx| {
            gpui_kit::init(cx);
            cx.set_quit_mode(QuitMode::LastWindowClosed);
            theme_apply::apply_theme(&theme, &settings, cx);
            let options = WindowOptions {
                window_min_size: Some(size(px(480.), px(300.))),
                window_decorations: Some(WindowDecorations::Client),
                app_id: Some("ms-terminal".into()),
                ..TitleBar::window_options()
            };
            gpui_kit::open_window(options, cx, |_, cx| cx.new(|_| RootView)).expect("open window");
            cx.activate(true);
        });
}
