#![cfg_attr(windows, windows_subsystem = "windows")]

mod actions;
mod agent_icon;
mod app_state;
mod branding;
mod claude_hooks;
mod cli;
mod dock_tabs;
mod editor;
mod explorer;
mod file_icon;
mod git;
mod input_router;
mod keys;
mod live_config;
mod metrics;
mod name_prompt;
mod notify;
mod palette;
mod picker;
mod preferences;
mod project_search;
mod recovery;
mod sidebar;
mod ssh;
mod terminal;
mod theme_apply;
mod update;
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

struct MainWindow(AnyWindowHandle, WeakEntity<Workspace>);
impl Global for MainWindow {}

fn main() {
    #[cfg(unix)]
    if let Some(status) = ssh::run_shim() {
        std::process::exit(status);
    }
    let primary = match cli::dispatch_cli() {
        Ok(cli::Launch::Forwarded) => return,
        Ok(cli::Launch::Primary) => true,
        Ok(cli::Launch::NewWindow) => false,
        Err(message) => {
            eprintln!("mst: {message}");
            std::process::exit(2);
        }
    };
    let open_requests = primary
        .then(cli::start_server)
        .and_then(|result| match result {
            Ok(receiver) => Some(receiver),
            Err(message) => {
                eprintln!("ms-terminal: file command unavailable: {message}");
                None
            }
        });
    let dir = config_dir();
    let (state, mut startup_notes) = AppState::load(dir.as_deref());
    let recovery = state_dir().and_then(|d| {
        let root = d.join("recovery");
        if let Err(e) = RecoveryStore::visit_leftovers(&root, |store| {
            let n = store.list()?.len();
            if n > 0 {
                startup_notes.push(recovery::startup_notice(store.dir(), n));
            }
            if let Some(path) = store.failure_log() {
                startup_notes.push(format!(
                    "Some unsaved edits could not be backed up. See {}",
                    path.display()
                ));
            }
            Ok(())
        }) {
            startup_notes.push(format!("Could not list recovery backups: {e}"));
        }
        RecoveryStore::session(&root)
            .map_err(|e| {
                startup_notes.push(format!("Unsaved edits cannot be backed up: {e}"));
            })
            .ok()
    });
    for note in &startup_notes {
        eprintln!("ms-terminal: {note}");
    }
    let signals = recovery::watch_signals();

    gpui_kit::application()
        .with_assets(file_icon::Assets)
        .run(move |cx| {
            gpui_kit::init(cx);
            editor::languages::register();
            cx.set_quit_mode(QuitMode::LastWindowClosed);
            theme_apply::apply_theme(&state.theme, state.settings.get(), cx);
            cx.set_global(state);
            for name in actions::ALL_NAMES {
                if cx.build_action(name, None).is_err() {
                    eprintln!("ms-terminal: action {name} is not registered");
                }
            }
            InputRouter::install(cx);
            notify::init(cx);
            let options = WindowOptions {
                window_background: crate::theme_apply::window_backdrop(
                    &cx.global::<AppState>().theme,
                ),
                window_min_size: Some(size(px(480.), px(300.))),
                window_decorations: Some(WindowDecorations::Client),
                app_id: Some("ms-terminal".into()),
                icon: branding::window_icon(),
                ..TitleBar::window_options()
            };
            let (window, workspace) = gpui_kit::open_window(options, cx, |window, cx| {
                #[cfg(windows)]
                branding::set_taskbar_icon(window);
                cx.new(|cx| Workspace::new(recovery, window, cx))
            })
            .expect("open window");
            cx.set_global(MainWindow(window, workspace.downgrade()));
            cx.on_window_closed(move |cx, id| {
                if id == window.window_id() {
                    cx.quit();
                }
            })
            .detach();
            // The focused workspace handles Quit itself; this catches it when
            // focus is elsewhere (a dialog). Deferred: the window is busy
            // dispatching the action right now.
            let workspace = workspace.downgrade();
            if let Some(requests) = open_requests {
                let workspace = workspace.clone();
                cx.spawn(async move |cx| {
                    loop {
                        cx.background_executor().timer(cli::poll_interval()).await;
                        let Ok(request) = requests.try_recv() else {
                            continue;
                        };
                        cx.update(|cx| {
                            let opened = request.path.is_file()
                                && window
                                    .update(cx, |_, window, cx| {
                                        workspace
                                            .update(cx, |workspace, cx| {
                                                workspace.open_file(
                                                    &request.path,
                                                    None,
                                                    window,
                                                    cx,
                                                );
                                                window.activate_window();
                                            })
                                            .is_ok()
                                    })
                                    .unwrap_or(false);
                            request.finish(opened);
                        });
                    }
                })
                .detach();
            }
            update::init(window, workspace.clone(), cx);
            let notified = workspace.clone();
            cx.on_system_notification_response(move |response, cx| {
                let Some(tab) = notify::tab_of(&response.tag) else {
                    return;
                };
                let _ = window.update(cx, |_, window, cx| {
                    window.activate_window();
                    let _ = notified.update(cx, |ws, cx| ws.focus_terminal(tab, window, cx));
                });
            });
            let signal_workspace = workspace.clone();
            cx.on_action(move |_: &actions::workspace::Quit, cx| {
                let workspace = workspace.clone();
                cx.defer(move |cx| {
                    let _ = window.update(cx, |_, window, cx| {
                        window.activate_window();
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
            live_config::push_notes(startup_notes, cx);
            if let Some(dir) = dir {
                live_config::start(dir, cx);
            }
            cx.activate(true);
        });
}
