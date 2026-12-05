mod actions;
mod app_state;
mod editor;
mod explorer;
mod git;
mod input_router;
mod keys;
mod live_config;
mod metrics;
mod name_prompt;
mod palette;
mod picker;
mod project_search;
mod recovery;
mod sidebar;
mod terminal;
mod theme_apply;
mod usage;
mod workspace;
mod workspace_model;

use app_state::AppState;
use gpui_kit::component::TitleBar;
use gpui_kit::*;
use input_router::InputRouter;
use ms_config::{config_dir, state_dir};
use ms_files::RecoveryStore;
use workspace::Workspace;

fn main() {
    let dir = config_dir();
    let (state, startup_notes) = AppState::load(dir.as_deref());
    for note in &startup_notes {
        eprintln!("ms-terminal: {note}");
    }

    // Backups left by an earlier session, read before this one writes any.
    let leftovers = state_dir().and_then(|d| {
        let store = RecoveryStore::new(d.join("recovery"));
        let n = store.list().ok()?.len();
        (n > 0).then(|| recovery::startup_notice(store.dir(), n))
    });
    let signals = recovery::watch_signals();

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
            let signal_workspace = workspace.clone();
            cx.on_action(move |_: &actions::workspace::Quit, cx| {
                let workspace = workspace.clone();
                cx.defer(move |cx| {
                    let _ = window.update(cx, |_, window, cx| {
                        let _ = workspace.update(cx, |ws, cx| ws.quit_requested(window, cx));
                    });
                });
            });
            // SIGTERM/SIGHUP/SIGINT: back up unsaved buffers and quit unprompted.
            if let Some(rx) = signals {
                cx.spawn(async move |cx| {
                    while rx.recv().await.is_ok() {
                        cx.update(|cx| {
                            if signal_workspace
                                .update(cx, |ws, cx| ws.quit_for_signal(cx))
                                .is_err()
                            {
                                cx.quit();
                            }
                        });
                    }
                })
                .detach();
            }
            let mut startup_notes = startup_notes;
            startup_notes.extend(leftovers);
            live_config::push_notes(startup_notes, cx);
            if let Some(dir) = dir {
                live_config::start(dir, cx);
            }
            cx.activate(true);
        });
}
