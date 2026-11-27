mod actions;
mod app_config;
mod input_router;
mod keys;
mod metrics;
mod palette;
mod terminal;
mod theme_apply;
mod workspace;
mod workspace_model;

use app_config::{ShellConfig, keymap_from_user_text};
use gpui_kit::component::TitleBar;
use gpui_kit::*;
use input_router::InputRouter;
use ms_config::{KEYMAP_FILE, Settings, THEMES_DIR, config_dir, load_settings, read_config_file};
use ms_keymap::CommandRegistry;
use ms_theme::{ThemeSet, load_user_themes};
use workspace::Workspace;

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

    let user_keymap = dir
        .as_ref()
        .and_then(|d| match read_config_file(d, KEYMAP_FILE) {
            Ok(text) => text,
            Err(e) => {
                eprintln!("ms-terminal: keymap error (using defaults): {e}");
                None
            }
        });
    let (keymap, keymap_error) = keymap_from_user_text(user_keymap.as_deref());
    if let Some(e) = keymap_error {
        eprintln!("ms-terminal: keymap error (using defaults): {e}");
    }
    let mut registry = CommandRegistry::with_builtin_commands();
    actions::register_commands(&mut registry);

    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(move |cx| {
            gpui_kit::init(cx);
            cx.set_quit_mode(QuitMode::LastWindowClosed);
            theme_apply::apply_theme(&theme, &settings, cx);
            cx.set_global(ShellConfig {
                settings,
                theme,
                themes,
                keymap,
                registry,
            });
            for name in actions::ALL_NAMES {
                if cx.build_action(name, None).is_err() {
                    eprintln!("ms-terminal: action {name} is not registered");
                }
            }
            cx.on_action(|_: &actions::workspace::Quit, cx| cx.quit());
            InputRouter::install(cx);
            let options = WindowOptions {
                window_min_size: Some(size(px(480.), px(300.))),
                window_decorations: Some(WindowDecorations::Client),
                app_id: Some("ms-terminal".into()),
                ..TitleBar::window_options()
            };
            gpui_kit::open_window(options, cx, |window, cx| {
                cx.new(|cx| Workspace::new(window, cx))
            })
            .expect("open window");
            cx.activate(true);
        });
}
