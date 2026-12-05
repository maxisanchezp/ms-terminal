mod actions;
mod app_state;
mod editor;
#[allow(dead_code, reason = "used by the explorer view in Task 5")]
mod explorer;
mod input_router;
mod keys;
mod live_config;
mod metrics;
mod palette;
mod picker;
mod project_search;
mod terminal;
mod theme_apply;
mod workspace;
mod workspace_model;

use app_state::AppState;
use gpui_kit::component::TitleBar;
use gpui_kit::*;
use input_router::InputRouter;
use ms_config::config_dir;
use workspace::Workspace;

fn main() {
    let dir = config_dir();
    let (state, startup_notes) = AppState::load(dir.as_deref());
    for note in &startup_notes {
        eprintln!("ms-terminal: {note}");
    }

    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(move |cx| {
            gpui_kit::init(cx);
            cx.set_quit_mode(QuitMode::LastWindowClosed);
            theme_apply::apply_theme(&state.theme, state.settings.get(), cx);
            cx.set_global(state);
            for name in actions::ALL_NAMES {
                if cx.build_action(name, None).is_err() {
                    eprintln!("ms-terminal: action {name} is not registered");
                }
            }
            InputRouter::install(cx);
            let options = WindowOptions {
                window_min_size: Some(size(px(480.), px(300.))),
                window_decorations: Some(WindowDecorations::Client),
                app_id: Some("ms-terminal".into()),
                ..TitleBar::window_options()
            };
            let (window, workspace) = gpui_kit::open_window(options, cx, |window, cx| {
                cx.new(|cx| Workspace::new(window, cx))
            })
            .expect("open window");
            // The focused workspace handles Quit itself; this catches it when
            // focus is elsewhere (a dialog). Deferred: the window is busy
            // dispatching the action right now.
            let workspace = workspace.downgrade();
            cx.on_action(move |_: &actions::workspace::Quit, cx| {
                let workspace = workspace.clone();
                cx.defer(move |cx| {
                    let _ = window.update(cx, |_, window, cx| {
                        let _ = workspace.update(cx, |ws, cx| ws.quit_requested(window, cx));
                    });
                });
            });
            live_config::push_notes(startup_notes, cx);
            if let Some(dir) = dir {
                live_config::start(dir, cx);
            }
            cx.activate(true);
        });
}
