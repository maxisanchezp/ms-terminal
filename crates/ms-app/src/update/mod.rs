//! Looking for a newer release, telling the user, and installing it.

mod install;
mod release;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use gpui_kit::component::WindowExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::notification::Notification;
use gpui_kit::*;

pub use install::InstallKind;
pub use release::Release;

use crate::app_state::AppState;
use crate::workspace::Workspace;

pub const CURRENT: &str = env!("CARGO_PKG_VERSION");
/// Between looks on its own.
const INTERVAL: Duration = Duration::from_secs(24 * 3600);

#[derive(Clone)]
pub enum State {
    Unchecked,
    Checking,
    UpToDate,
    Available(Arc<Release>),
    Downloading(Arc<Release>),
    Failed(String),
}

pub struct Updater {
    pub state: State,
    pub kind: InstallKind,
    /// Settings should show its Updates page.
    pub page_wanted: bool,
    window: AnyWindowHandle,
    workspace: WeakEntity<Workspace>,
    task: Option<Task<()>>,
}

impl Global for Updater {}

/// Set up the updater for the main window and, unless turned off, look for a
/// newer release once a day.
pub fn init(window: AnyWindowHandle, workspace: WeakEntity<Workspace>, cx: &mut App) {
    cx.set_global(Updater {
        state: State::Unchecked,
        kind: InstallKind::detect(),
        page_wanted: false,
        window,
        workspace,
        task: None,
    });
    cx.spawn(async move |cx| {
        loop {
            // Leave the start of the app alone.
            cx.background_executor().timer(Duration::from_secs(8)).await;
            cx.update(|cx| {
                if cx.global::<AppState>().settings.get().check_for_updates && due() {
                    check(true, cx);
                }
            });
            cx.background_executor()
                .timer(Duration::from_secs(3600))
                .await;
        }
    })
    .detach();
}

fn stamp_path() -> Option<PathBuf> {
    ms_config::state_dir().map(|dir| dir.join("last-update-check"))
}

fn now() -> Duration {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
}

fn due() -> bool {
    let last = stamp_path()
        .and_then(|path| std::fs::read_to_string(path).ok())
        .and_then(|text| text.trim().parse().ok())
        .map(Duration::from_secs);
    last.is_none_or(|last| now().saturating_sub(last) >= INTERVAL)
}

fn stamp() {
    let Some(path) = stamp_path() else {
        return;
    };
    let written = path
        .parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .and_then(|()| std::fs::write(&path, now().as_secs().to_string()));
    if let Err(error) = written {
        eprintln!("ms-terminal: could not record the update check ({error})");
    }
}

fn set_state(state: State, cx: &mut App) {
    cx.global_mut::<Updater>().state = state;
}

/// Ask GitHub for a newer release. `announce` shows a notification when there
/// is one, for checks the user did not ask for.
pub fn check(announce: bool, cx: &mut App) {
    if matches!(
        cx.global::<Updater>().state,
        State::Checking | State::Downloading(_)
    ) {
        return;
    }
    set_state(State::Checking, cx);
    let found = cx.background_executor().spawn(async {
        let current = release::Version::parse(CURRENT).ok_or("This build has no version")?;
        let listing = install::fetch_releases()?;
        stamp();
        release::newest_after(&listing, &current)
    });
    let task = cx.spawn(async move |cx| {
        let found = found.await;
        cx.update(|cx| match found {
            Ok(None) => set_state(State::UpToDate, cx),
            Ok(Some(release)) => {
                let release = Arc::new(release);
                set_state(State::Available(release.clone()), cx);
                if announce {
                    announce_release(&release, cx);
                }
            }
            Err(error) => set_state(State::Failed(error), cx),
        });
    });
    cx.global_mut::<Updater>().task = Some(task);
}

fn announce_release(release: &Release, cx: &mut App) {
    let message = format!("MS Terminal {} is available", release.label);
    let updater = cx.global::<Updater>();
    let (window, workspace) = (updater.window, updater.workspace.clone());
    let _ = window.update(cx, |_, window, cx| {
        let note = Notification::info(message).action(move |_, _, _| {
            let workspace = workspace.clone();
            Button::new("update-details")
                .label("Details")
                .primary()
                .on_click(move |_, window, cx| {
                    let _ = workspace.update(cx, |ws, cx| ws.show_updates(window, cx));
                })
        });
        window.push_notification(note, cx);
    });
}

/// Download the available release and hand it to whatever installs it.
pub fn install(cx: &mut App) {
    let updater = cx.global::<Updater>();
    let State::Available(release) = updater.state.clone() else {
        return;
    };
    let kind = updater.kind;
    set_state(State::Downloading(release.clone()), cx);
    let wanted = release.clone();
    let download = cx.background_executor().spawn(async move {
        let Some(name) = kind.asset_name().filter(|_| kind.installs()) else {
            return Ok(None);
        };
        let asset = wanted
            .asset(name)
            .ok_or_else(|| format!("The release does not have {name} yet"))?;
        install::download(asset).map(Some)
    });
    let task = cx.spawn(async move |cx| {
        let download = download.await;
        cx.update(|cx| {
            let outcome = download.and_then(|download| apply(kind, download, cx));
            // Still available: the user can try again or finish in the tab.
            set_state(State::Available(release), cx);
            if let Err(error) = outcome {
                set_state(State::Failed(error), cx);
            }
        });
    });
    cx.global_mut::<Updater>().task = Some(task);
}

fn apply(
    kind: InstallKind,
    download: Option<install::Download>,
    cx: &mut App,
) -> Result<(), String> {
    let updater = cx.global::<Updater>();
    let (window, workspace) = (updater.window, updater.workspace.clone());
    let closed = || "The main window is closed".to_owned();
    #[cfg(windows)]
    if kind == InstallKind::WindowsInstaller {
        let download = download.ok_or("Nothing was downloaded")?;
        install::start_installer(&download.path)?;
        return window
            .update(cx, |_, window, cx| {
                window.activate_window();
                // Asks about unsaved files before closing.
                let _ = workspace.update(cx, |ws, cx| ws.quit_requested(window, cx));
            })
            .map_err(|_| closed());
    }
    let command = install::terminal_command(kind, download.as_ref().map(|d| d.path.as_path()))
        .ok_or("This copy has to be updated by hand")?;
    window
        .update(cx, |_, window, cx| {
            window.activate_window();
            workspace.update(cx, |ws, cx| ws.type_in_new_terminal(command, window, cx))
        })
        .map_err(|_| closed())?
        .map_err(|_| closed())
}
