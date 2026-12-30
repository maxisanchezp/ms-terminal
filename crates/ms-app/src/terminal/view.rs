//! The terminal view: owns the PTY handle and drives repaints.

use std::cell::Cell;
use std::ops::Range;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::name_prompt::{self, NamePrompt, NameTarget};
use gpui_kit::assets::IconName as Glyph;
use gpui_kit::base::dock::PanelEvent;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{ContextMenuExt as _, PopupMenuItem};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::{Icon, IconName, Sizable as _, h_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{component::WindowExt as _, *};
use ms_term_core::{
    Agent, GridPoint, GridSize, MouseAction, MouseButton as TermButton, MouseEvent as TermMouse,
    SelectionKind, SpawnOptions, TermEvent, TermMode, TerminalHandle, encode_mouse, encode_paste,
    mouse_reporting_active, pattern_is_valid, wheel_to_keys,
};

use super::activity::Activity;
use super::element::TerminalElement;
use super::paste::{self, Paste};
use super::pointer::{
    autoscroll_lines, cell_at, is_openable_url, selection_kind, take_wheel_lines,
};
use super::runs::{SearchColors, readable_on};
use super::search::{SearchBar, SearchStatus, status_after};
use crate::actions::{terminal as term_actions, workspace as workspace_actions};
use crate::app_state::AppState;
use crate::input_router::TerminalRegistry;
use crate::metrics::{CellMetrics, cached_mono_family, measure_resolved};
use crate::notify::Source;
#[cfg(unix)]
use crate::ssh::Bridge;
use crate::ssh::{RemoteExplorer, RemotePath, SshConnection};

/// Minimum gap between repaints caused by PTY output.
const COALESCE: Duration = Duration::from_millis(4);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TerminalViewEvent {
    TitleChanged,
    Focused,
    DirectoryChanged,
    Exited,
    CloseRequested,
}

/// Resolved font and cell size for one `(family, size)` request.
struct FontCache {
    requested: (String, f32),
    family: SharedString,
    cell: CellMetrics,
}

/// What the left (or middle) button is doing between press and release.
#[derive(Clone, Copy, Debug)]
enum Drag {
    /// Sent to the program as mouse reports.
    Report(TermButton),
    /// The core tracks an empty anchor until the pointer leaves the pressed cell.
    Pending(GridPoint),
    /// Extending the selection.
    Select,
}

/// Whether the shell started. A tab whose spawn failed has no PTY: it shows
/// the error and every terminal-only action on it is a no-op.
enum Session {
    Running(Arc<TerminalHandle>),
    Failed(SharedString),
}

enum Launch {
    Local(Option<PathBuf>),
    Ssh(Arc<SshConnection>),
}

/// Copies a finished selection to the X11/Wayland primary selection.
#[cfg(any(target_os = "linux", target_os = "freebsd"))]
fn write_primary(cx: &App, text: String) {
    cx.write_to_primary(ClipboardItem::new_string(text));
}

/// macOS and Windows have no primary selection.
#[cfg(not(any(target_os = "linux", target_os = "freebsd")))]
fn write_primary(_cx: &App, _text: String) {}

/// The primary selection's text, pasted by a middle click.
#[cfg(any(target_os = "linux", target_os = "freebsd"))]
fn read_primary(cx: &App) -> Option<String> {
    cx.read_from_primary().and_then(|item| item.text())
}

/// macOS and Windows have no primary selection.
#[cfg(not(any(target_os = "linux", target_os = "freebsd")))]
fn read_primary(_cx: &App) -> Option<String> {
    None
}

/// The in-tab message for a failed spawn.
fn spawn_failure_message(error: &std::io::Error) -> String {
    format!("Couldn't start a shell: {error}")
}

#[derive(Default)]
struct TabTitle {
    shell: Option<SharedString>,
    custom: Option<SharedString>,
    fallback: Option<SharedString>,
}

impl TabTitle {
    fn displayed(&self) -> SharedString {
        self.custom
            .clone()
            .or_else(|| self.shell.clone())
            .or_else(|| self.fallback.clone())
            .unwrap_or_else(|| "shell".into())
    }

    fn rename(&mut self, name: &str) {
        let name = name.trim();
        self.custom = (!name.is_empty()).then(|| name.to_owned().into());
    }
}

pub struct TerminalView {
    session: Session,
    remote: Option<Entity<RemoteExplorer>>,
    #[cfg(unix)]
    _ssh_bridge: Option<Task<()>>,
    focus: FocusHandle,
    title: TabTitle,
    exited: bool,
    sync_timer: Option<Task<()>>,
    copy_feedback: Option<(u64, Task<()>)>,
    font_cache: Option<FontCache>,
    last_size: Rc<Cell<Option<GridSize>>>,
    /// IME composition text (preedit), drawn underlined at the cursor.
    preedit: Option<String>,
    /// Cursor `(row, col)` as last painted; positions the IME popup.
    cursor_cell: Rc<Cell<(u16, u16)>>,
    /// Where the grid was last painted, in window coordinates. Mouse events
    /// are mapped to cells from its origin and the workspace derives pane
    /// rects from it.
    painted_bounds: Rc<Cell<Bounds<Pixels>>>,
    /// Last known directory of this shell.
    last_cwd: Option<PathBuf>,
    // Kept separate because OSC 7 can report a foreground tool's directory.
    last_shell_cwd: Option<PathBuf>,
    /// The AI agent running in this local terminal.
    agent: Option<Agent>,
    shell_poll: Option<Task<()>>,
    drag: Option<Drag>,
    /// Last cell sent as a drag report, so a held button reports once per cell.
    last_report_cell: Option<GridPoint>,
    /// Ticks while a selection drag is held above or below the terminal.
    autoscroll: Option<Task<()>>,
    /// Last pointer position seen during a selection drag.
    drag_pointer: Option<Point<Pixels>>,
    /// Fractional wheel lines not yet scrolled.
    wheel_carry: f32,
    /// The scrollback search bar, while open.
    search: Option<SearchBar>,
    pub(super) activity: Activity,
    _wakeups: Task<()>,
    _focus_subs: [Subscription; 3],
}

impl EventEmitter<TerminalViewEvent> for TerminalView {}
impl EventEmitter<PanelEvent> for TerminalView {}

impl Focusable for TerminalView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl TerminalView {
    pub fn new(cwd: Option<PathBuf>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::launch(Launch::Local(cwd), window, cx)
    }

    pub(crate) fn new_ssh(
        connection: SshConnection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::launch(Launch::Ssh(Arc::new(connection)), window, cx)
    }

    fn launch(launch: Launch, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let scrollback = cx.global::<AppState>().settings.get().scrollback_lines;
        let (tx, rx) = smol::channel::bounded::<()>(1);
        let wake = move || {
            // Full means a wakeup is already pending; Closed means the view is gone.
            let _ = tx.try_send(());
        };
        let opts = |cwd, shell| SpawnOptions {
            cwd,
            shell,
            cols: 80,
            rows: 24,
            scrollback,
        };
        let cwd = match &launch {
            Launch::Local(cwd) => cwd.clone(),
            Launch::Ssh(_) => None,
        };
        #[cfg(unix)]
        let bridge = matches!(&launch, Launch::Local(_))
            .then(Bridge::new)
            .and_then(|result| {
                result
                    .map_err(|e| eprintln!("ms-terminal: SSH integration unavailable ({e})"))
                    .ok()
            });
        let spawn_local = |options, wake| {
            #[cfg(unix)]
            if let Some(bridge) = &bridge {
                return TerminalHandle::spawn_with_env(options, wake, bridge.environment());
            }
            TerminalHandle::spawn(options, wake)
        };
        let started = match &launch {
            Launch::Local(cwd) => spawn_local(opts(cwd.clone(), None), wake.clone()).or_else(|e| {
                eprintln!("ms-terminal: default shell failed ({e}); trying /bin/sh");
                spawn_local(
                    opts(cwd.clone(), Some(("/bin/sh".into(), Vec::new()))),
                    wake,
                )
            }),
            Launch::Ssh(connection) => {
                TerminalHandle::spawn_ssh(opts(None, Some(connection.shell())), wake)
            }
        };
        let session = match started {
            Ok(handle) => Session::Running(Arc::new(handle)),
            Err(e) => {
                eprintln!("ms-terminal: {}", spawn_failure_message(&e));
                Session::Failed(spawn_failure_message(&e).into())
            }
        };

        // A failed session never wakes up: the task just ends.
        let wakeups = cx.spawn_in(window, async move |this, cx| {
            while rx.recv().await.is_ok() {
                // Let a burst of output settle into one repaint.
                cx.background_executor().timer(COALESCE).await;
                let _ = rx.try_recv();
                if this
                    .update_in(cx, |this, window, cx| this.on_wakeup(window, cx))
                    .is_err()
                {
                    break;
                }
            }
        });

        // Some shells report directories only at startup. Publish OS cwd changes
        // so an unchanged shell cwd cannot overwrite a foreground tool’s OSC 7.
        // The same poll looks for an agent to show on the tab.
        let shell_poll = match &session {
            Session::Running(handle) if matches!(&launch, Launch::Local(_)) => {
                let handle = Arc::downgrade(handle);
                Some(cx.spawn(async move |this, cx| {
                    loop {
                        cx.background_executor()
                            .timer(Duration::from_millis(500))
                            .await;
                        let shell = handle.clone();
                        let seen = cx
                            .background_spawn(async move {
                                let shell = shell.upgrade()?;
                                Some((shell.shell_cwd(), shell.foreground_agent()))
                            })
                            .await;
                        if let Some((dir, agent)) = seen
                            && this
                                .update(cx, |this, cx| {
                                    if let Some(dir) = dir {
                                        this.observe_shell_cwd(dir, cx);
                                    }
                                    this.observe_agent(agent, cx);
                                })
                                .is_err()
                        {
                            break;
                        }
                    }
                }))
            }
            _ => None,
        };

        TerminalRegistry::register(cx.weak_entity(), cx);

        let focus = cx.focus_handle();
        // The window title follows the focused terminal; IME composition does not
        // survive losing focus.
        let focus_subs = [
            cx.on_focus_in(&focus, window, |this, window, cx| {
                cx.emit(TerminalViewEvent::Focused);
                window.set_window_title(&this.title());
                this.sync_focus(true, window, cx);
            }),
            cx.on_focus_out(&focus, window, |this, _, window, cx| {
                if this.preedit.take().is_some() {
                    cx.notify();
                }
                this.sync_focus(false, window, cx);
            }),
            cx.observe_window_activation(window, |this, window, cx| {
                let here = this.has_focus_within(window, cx);
                this.sync_focus(here, window, cx);
            }),
        ];

        let title = match &launch {
            Launch::Local(_) => TabTitle::default(),
            Launch::Ssh(connection) => TabTitle {
                fallback: Some(format!("SSH · {}", connection.destination()).into()),
                ..TabTitle::default()
            },
        };
        let remote = match launch {
            Launch::Ssh(connection) if matches!(session, Session::Running(_)) => {
                Some(cx.new(|cx| RemoteExplorer::new(connection, cx)))
            }
            _ => None,
        };
        #[cfg(unix)]
        let ssh_bridge = bridge
            .filter(|_| matches!(session, Session::Running(_)))
            .map(|bridge| bridge.serve(window, cx));
        Self {
            session,
            remote,
            #[cfg(unix)]
            _ssh_bridge: ssh_bridge,
            focus,
            title,
            exited: false,
            sync_timer: None,
            copy_feedback: None,
            font_cache: None,
            last_size: Rc::default(),
            preedit: None,
            cursor_cell: Rc::default(),
            painted_bounds: Rc::default(),
            last_shell_cwd: cwd.clone(),
            last_cwd: cwd,
            agent: None,
            shell_poll,
            drag: None,
            last_report_cell: None,
            autoscroll: None,
            drag_pointer: None,
            wheel_carry: 0.0,
            search: None,
            activity: Activity::default(),
            _wakeups: wakeups,
            _focus_subs: focus_subs,
        }
    }

    /// The PTY handle; `None` when the shell failed to start.
    pub fn handle(&self) -> Option<&TerminalHandle> {
        match &self.session {
            Session::Running(h) => Some(h),
            Session::Failed(_) => None,
        }
    }

    /// A shared handle for work that outlives a borrow of `self`.
    fn running(&self) -> Option<Arc<TerminalHandle>> {
        match &self.session {
            Session::Running(h) => Some(h.clone()),
            Session::Failed(_) => None,
        }
    }

    /// Escape during IME composition: drop the preedit.
    pub fn clear_preedit(&mut self, cx: &mut Context<Self>) {
        if self.preedit.take().is_some() {
            cx.notify();
        }
    }

    /// Focus on the grid or on anything inside the tab (its search bar).
    pub fn has_focus_within(&self, window: &Window, cx: &App) -> bool {
        self.focus.contains_focused(window, cx)
    }

    pub fn is_focused(&self, window: &Window) -> bool {
        self.focus.is_focused(window)
    }

    /// True while IME preedit text is shown.
    pub fn is_composing(&self) -> bool {
        self.preedit.is_some()
    }

    /// The user label, falling back to the current shell title.
    pub fn title(&self) -> SharedString {
        self.title.displayed()
    }

    pub(crate) fn remote_explorer(&self) -> Option<&Entity<RemoteExplorer>> {
        self.remote.as_ref()
    }

    pub(crate) fn begin_direct_ssh(
        &mut self,
        connection: Arc<SshConnection>,
        cx: &mut Context<Self>,
    ) {
        // On Windows the terminal core switched when it read the marker.
        #[cfg(unix)]
        if let Some(handle) = self.handle() {
            handle.with_core(|core| core.track_remote_directory(true));
        }
        self.remote = Some(cx.new(|cx| RemoteExplorer::new(connection, cx)));
        cx.emit(TerminalViewEvent::DirectoryChanged);
    }

    #[cfg(windows)]
    fn begin_typed_ssh(&mut self, args: &[String], cx: &mut Context<Self>) {
        match SshConnection::from_command(args, self.last_cwd.clone()) {
            Ok(connection) => self.begin_direct_ssh(Arc::new(connection), cx),
            Err(error) => eprintln!("ms-terminal: SSH explorer unavailable ({error})"),
        }
    }

    pub(crate) fn end_direct_ssh(&mut self, cx: &mut Context<Self>) {
        #[cfg(unix)]
        if let Some(handle) = self.handle() {
            handle.with_core(|core| core.track_remote_directory(false));
        }
        if let Some(remote) = self.remote.take() {
            remote.update(cx, |remote, cx| remote.disconnect(cx));
            self.refresh_shell_cwd(cx);
            cx.emit(TerminalViewEvent::DirectoryChanged);
        }
    }

    /// The shell's last known local working directory.
    pub fn last_cwd(&self) -> Option<&PathBuf> {
        self.last_cwd.as_ref()
    }

    /// Where the grid was last painted; zero-sized until the first paint.
    pub fn painted_bounds(&self) -> Bounds<Pixels> {
        self.painted_bounds.get()
    }

    pub fn has_exited(&self) -> bool {
        self.exited
    }

    fn on_wakeup(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.drain_events(window, cx);
        self.schedule_sync_flush(window, cx);
        cx.notify();
    }

    /// Handle every queued core event (title, clipboard, child exit, ...).
    fn drain_events(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(handle) = self.running() else {
            return;
        };
        for event in handle.poll_events() {
            match event {
                TermEvent::Title(t) => self.set_title(Some(t.into()), window, cx),
                TermEvent::ResetTitle => self.set_title(None, window, cx),
                TermEvent::ClipboardStore(text)
                    if cx.global::<AppState>().settings.get().allow_osc52_write =>
                {
                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                }
                TermEvent::ChildExit(code) => {
                    if let Some(remote) = &self.remote {
                        remote.update(cx, |remote, cx| remote.disconnect(cx));
                    }
                    self.shell_poll = None;
                    self.observe_agent(None, cx);
                    self.exited = true;
                    self.activity.exited();
                    // Nothing left to search or to type into.
                    self.search = None;
                    // OpenSSH uses 255 for connection errors. Keep the output
                    // visible so the user can read the cause.
                    let keep_tab = self.remote.is_some() && code == Some(255);
                    if !keep_tab {
                        cx.emit(TerminalViewEvent::Exited);
                    }
                }
                TermEvent::Cwd(path) => {
                    self.set_cwd(path, cx);
                }
                TermEvent::RemoteCwd(path) => {
                    if let Some(remote) = &self.remote
                        && let Some(path) = RemotePath::new(path)
                    {
                        remote.update(cx, |remote, cx| remote.follow_directory(path, window, cx));
                    }
                }
                TermEvent::CommandStarted => self.command_started(),
                TermEvent::CommandFinished => self.command_finished(window, cx),
                TermEvent::Status(status) => self.program_status(status, window, cx),
                TermEvent::Notification { title, body } => {
                    self.program_alert(Source::Program, title, body, window, cx)
                }
                TermEvent::Bell => {
                    let body = "Needs your attention".into();
                    self.program_alert(Source::Bell, None, body, window, cx)
                }
                // `ssh` typed in a local shell (Windows; Unix uses the bridge).
                TermEvent::SshStarted(_args) => {
                    #[cfg(windows)]
                    self.begin_typed_ssh(&_args, cx);
                }
                TermEvent::SshEnded => self.end_direct_ssh(cx),
                TermEvent::PtyWrite(_) | TermEvent::Wakeup | TermEvent::ClipboardStore(_) => {}
            }
        }
    }

    fn observe_shell_cwd(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        if self.remote.is_some() {
            return;
        }
        if self.last_shell_cwd.as_ref() != Some(&path) {
            self.last_shell_cwd = Some(path.clone());
            self.set_cwd(path, cx);
        }
    }

    /// The AI agent running in this terminal, if any.
    pub fn agent(&self) -> Option<Agent> {
        self.agent
    }

    fn observe_agent(&mut self, agent: Option<Agent>, cx: &mut Context<Self>) {
        if self.agent != agent {
            self.agent = agent;
            cx.emit(TerminalViewEvent::TitleChanged);
            cx.notify();
        }
    }

    /// Catch a cd just before Ctrl+P, between the regular directory polls.
    pub fn refresh_shell_cwd(&mut self, cx: &mut Context<Self>) {
        if self.remote.is_some() {
            return;
        }
        if let Session::Running(handle) = &self.session
            && let Some(path) = handle.shell_cwd()
        {
            self.observe_shell_cwd(path, cx);
        }
    }

    fn set_cwd(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        if self.last_cwd.as_ref() != Some(&path) {
            self.last_cwd = Some(path);
            cx.emit(TerminalViewEvent::DirectoryChanged);
        }
    }

    fn set_title(
        &mut self,
        title: Option<SharedString>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.title.shell = title;
        if self.title.custom.is_none() {
            self.notify_title(window, cx);
        }
    }

    pub fn rename_tab(&self, window: &mut Window, cx: &mut Context<Self>) {
        let view = cx.weak_entity();
        let prompt = NamePrompt {
            title: "Rename Terminal Tab".into(),
            initial: self.title().to_string(),
            target: NameTarget::TerminalTab,
        };
        name_prompt::open(prompt, window, cx, move |name, window, cx| {
            let _ = view.update(cx, |this, cx| {
                this.title.rename(&name);
                this.notify_title(window, cx);
            });
        });
    }

    fn notify_title(&self, window: &mut Window, cx: &mut Context<Self>) {
        if self.focus.is_focused(window) {
            window.set_window_title(&self.title());
        }
        cx.emit(TerminalViewEvent::TitleChanged);
        cx.emit(PanelEvent::LayoutChanged);
    }

    /// Arm a timer for the pending synchronized-output deadline, replacing any older one.
    fn schedule_sync_flush(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(handle) = self.running() else {
            return;
        };
        let Some(deadline) = handle.with_core(|c| c.sync_deadline()) else {
            self.sync_timer = None;
            return;
        };
        let wait = deadline.saturating_duration_since(Instant::now());
        self.sync_timer = Some(cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(wait).await;
            let _ = this.update_in(cx, |this, window, cx| {
                if this
                    .handle()
                    .is_some_and(|h| h.flush_sync_if_due(Instant::now()))
                {
                    // Events flushed output produced (title, clipboard, exit)
                    // must not wait for the next PTY wakeup.
                    this.drain_events(window, cx);
                    cx.notify();
                }
                this.schedule_sync_flush(window, cx);
            });
        }));
    }

    fn copy(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self
            .handle()
            .and_then(|h| h.with_core(|c| c.selection_text()));
        if let Some(text) = text {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
            window.push_notification(Notification::info("Copied to clipboard"), cx);
        }
    }

    pub(super) fn copy_command_output(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((revision, text)) = self.handle().and_then(|handle| {
            handle.with_core(|core| {
                let text = core.last_command_output()?.to_owned();
                Some((core.last_command_output_revision(), text))
            })
        }) else {
            return;
        };

        cx.write_to_clipboard(ClipboardItem::new_string(text));
        window.focus(&self.focus, cx);
        let task = cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(1)).await;
            let _ = this.update_in(cx, |this, _, cx| {
                this.copy_feedback = None;
                cx.notify();
            });
        });
        self.copy_feedback = Some((revision, task));
        cx.notify();
    }

    fn paste(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.handle().is_none() {
            return;
        }
        match cx.read_from_clipboard().and_then(paste::classify) {
            Some(Paste::Text(text)) => self.paste_text(&text, cx),
            Some(Paste::Files(paths)) => self.paste_paths(&paths, cx),
            Some(Paste::Picture(picture)) => self.paste_picture(picture, window, cx),
            None => {}
        }
    }

    /// Paste the clipboard if it holds files or a picture rather than text.
    /// False leaves the key to the program, which may read the clipboard itself.
    pub(crate) fn paste_attachment(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        match cx.read_from_clipboard().and_then(paste::classify) {
            Some(Paste::Files(paths)) => self.paste_paths(&paths, cx),
            Some(Paste::Picture(picture)) => self.paste_picture(picture, window, cx),
            _ => return false,
        }
        true
    }

    fn paste_paths(&mut self, paths: &[PathBuf], cx: &mut Context<Self>) {
        if let Some(words) = paste::shell_words(paths, cfg!(windows)) {
            self.paste_text(&words, cx);
        }
    }

    /// Save the picture off the UI thread, then paste where it went.
    fn paste_picture(&mut self, picture: Image, window: &mut Window, cx: &mut Context<Self>) {
        // A local path means nothing to a program on another machine.
        if self.remote.is_some() {
            let note = "Pictures cannot be pasted into an SSH session";
            window.push_notification(Notification::error(note), cx);
            return;
        }
        let Some(dir) = ms_config::state_dir().map(|dir| dir.join("pasted-images")) else {
            let note = "Could not paste the picture: there is no folder to save it in";
            window.push_notification(Notification::error(note), cx);
            return;
        };
        let save = cx
            .background_executor()
            .spawn(async move { paste::save_picture(&picture, &dir) });
        cx.spawn_in(window, async move |this, cx| {
            let saved = save.await;
            let _ = this.update_in(cx, |this, window, cx| match saved {
                Ok(path) => this.paste_paths(&[path], cx),
                Err(error) => {
                    let note = format!("Could not paste the picture: {error}");
                    window.push_notification(Notification::error(note), cx);
                }
            });
        })
        .detach();
    }

    fn paste_text(&mut self, text: &str, cx: &mut Context<Self>) {
        if let Some(handle) = self.handle() {
            let mode = handle.with_core(|c| c.mode());
            self.write_key_input(encode_paste(text, mode), cx);
        }
    }

    /// A key press, in the form the program's console understands.
    pub(crate) fn write_key_press(&mut self, mut bytes: Vec<u8>, cx: &mut Context<Self>) {
        if cfg!(windows)
            && let Some(handle) = self.running()
        {
            bytes = handle.with_core(|core| core.key_bytes(bytes));
        }
        self.write_key_input(bytes, cx);
    }

    pub(crate) fn write_key_input(&mut self, bytes: Vec<u8>, cx: &mut Context<Self>) {
        if let Some(handle) = self.running() {
            let did_scroll = handle.with_core(|core| {
                if core.display_offset() == 0 {
                    return false;
                }
                core.scroll_to_bottom();
                true
            });
            if did_scroll {
                cx.notify();
            }
            handle.write(bytes);
        }
    }

    fn update_core(
        &self,
        update: impl FnOnce(&mut ms_term_core::TerminalCore),
        cx: &mut Context<Self>,
    ) {
        if let Some(handle) = self.handle() {
            handle.with_core(update);
            cx.notify();
        }
    }

    fn cut(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.copy(window, cx);
        self.update_core(|core| core.clear_selection(), cx);
    }

    fn clear_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_search(window, cx);
        self.clear_preedit(cx);
        self.update_core(|core| core.clear_terminal(), cx);
    }

    fn clear_scrollback(&mut self, cx: &mut Context<Self>) {
        self.update_core(|core| core.clear_scrollback(), cx);
    }

    /// Open the search bar, or focus it with its text selected if already open.
    fn open_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.handle().is_none() {
            return;
        }
        if self.search.is_none() {
            self.search = Some(SearchBar::new(window, cx));
        }
        if let Some(bar) = &self.search {
            bar.focus_and_select(window, cx);
        }
        cx.notify();
    }

    /// Close the bar, drop the highlight, show the live bottom and give the
    /// terminal the keyboard back.
    pub(super) fn close_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search = None;
        if let Some(handle) = self.handle() {
            handle.with_core(|c| {
                c.clear_search();
                c.scroll_to_bottom();
            });
        }
        window.focus(&self.focus, cx);
        cx.notify();
    }

    /// Search for the bar's query: `forward` is toward newer output.
    pub(super) fn run_search(&mut self, forward: bool, cx: &mut Context<Self>) {
        let Some(handle) = self.running() else {
            return;
        };
        let Some(bar) = self.search.as_mut() else {
            return;
        };
        let query = bar.input.read(cx).value().to_string();
        let found = handle.search(&query, bar.regex, forward).is_some();
        let valid = found || !bar.regex || query.is_empty() || pattern_is_valid(&query, true);
        bar.status = status_after(found, query.is_empty(), valid);
        cx.notify();
    }

    pub(super) fn search_edited(&mut self, cx: &mut Context<Self>) {
        if let Some(bar) = self.search.as_mut()
            && bar.status != SearchStatus::Idle
        {
            bar.status = SearchStatus::Idle;
            cx.notify();
        }
    }

    pub(super) fn toggle_search_regex(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(bar) = self.search.as_mut() {
            bar.regex = !bar.regex;
            bar.status = SearchStatus::Idle;
            bar.focus_and_select(window, cx);
            cx.notify();
        }
    }

    /// Copy the bar input's selection (not the terminal's).
    pub(super) fn search_copy(&mut self, cx: &mut Context<Self>) {
        let Some(bar) = &self.search else {
            return;
        };
        let text = bar.input.read(cx).selected_text().to_string();
        if !text.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    /// Paste the clipboard into the bar input (never into the PTY), as one line.
    pub(super) fn search_paste(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(bar) = &self.search else {
            return;
        };
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
            let line = text.replace(['\r', '\n'], " ");
            bar.input
                .update(cx, |input, cx| input.replace(line, window, cx));
        }
    }

    /// Resolve the font once per `(family, size)` and reuse it.
    fn font_for(
        &mut self,
        family: &str,
        size: f32,
        window: &Window,
        cx: &App,
    ) -> (SharedString, CellMetrics) {
        let stale = self
            .font_cache
            .as_ref()
            .is_none_or(|c| c.requested.0 != family || c.requested.1 != size);
        if stale {
            let resolved = cached_mono_family(family, window, cx);
            let cell = measure_resolved(&resolved, size, window);
            self.font_cache = Some(FontCache {
                requested: (family.to_string(), size),
                family: resolved,
                cell,
            });
        }
        let c = self.font_cache.as_ref().expect("cache just filled");
        (c.family.clone(), c.cell)
    }
}

/// Mouse handling. The element forwards raw events with its painted `bounds`.
impl TerminalView {
    fn cell_at(&self, position: Point<Pixels>, bounds: Bounds<Pixels>) -> Option<GridPoint> {
        let cell = self.font_cache.as_ref()?.cell;
        let grid = self.last_size.get()?;
        Some(cell_at(
            f32::from(position.x - bounds.origin.x),
            f32::from(position.y - bounds.origin.y),
            f32::from(cell.width),
            f32::from(cell.height),
            grid.cols,
            grid.rows,
        ))
    }

    /// Send one mouse report to the program, if its mode wants it.
    fn report(
        &self,
        button: TermButton,
        action: MouseAction,
        at: GridPoint,
        modifiers: &Modifiers,
    ) {
        let ev = TermMouse {
            button,
            action,
            at,
            shift: modifiers.shift,
            alt: modifiers.alt,
            ctrl: modifiers.control,
        };
        let Some(handle) = self.handle() else {
            return;
        };
        let mode = handle.with_core(|c| c.mode());
        if let Some(bytes) = encode_mouse(&ev, mode) {
            handle.write(bytes);
        }
    }

    /// True when the program owns the mouse: it asked for reports and Shift
    /// (the usual override) is not held.
    fn program_owns_mouse(&self, modifiers: &Modifiers) -> bool {
        let Some(handle) = self.handle() else {
            return false;
        };
        let mode = handle.with_core(|c| c.mode());
        mouse_reporting_active(mode) && !modifiers.shift
    }

    fn hyperlink_at(&self, at: GridPoint, cx: &App) -> Option<String> {
        let palette = cx.global::<AppState>().theme.terminal.clone();
        let snapshot = self.handle()?.with_core(|c| c.snapshot(&palette));
        snapshot
            .cells
            .get(usize::from(at.row))?
            .get(usize::from(at.col))?
            .hyperlink
            .clone()
    }

    pub(super) fn mouse_down(
        &mut self,
        e: &MouseDownEvent,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.focus, cx);
        let Some(handle) = self.running() else {
            return;
        };
        let Some(at) = self.cell_at(e.position, bounds) else {
            return;
        };
        match e.button {
            MouseButton::Left => {
                if e.modifiers.control
                    && let Some(url) = self.hyperlink_at(at, cx)
                {
                    if is_openable_url(&url) {
                        cx.open_url(&url);
                    }
                } else if self.program_owns_mouse(&e.modifiers) {
                    self.report(TermButton::Left, MouseAction::Press, at, &e.modifiers);
                    self.drag = Some(Drag::Report(TermButton::Left));
                    self.last_report_cell = Some(at);
                } else {
                    let kind = selection_kind(e.click_count);
                    handle.with_core(|c| c.start_selection(at, kind));
                    self.drag = Some(match kind {
                        SelectionKind::Simple => Drag::Pending(at),
                        _ => Drag::Select,
                    });
                    cx.notify();
                }
            }
            MouseButton::Middle => {
                if self.program_owns_mouse(&e.modifiers) {
                    self.report(TermButton::Middle, MouseAction::Press, at, &e.modifiers);
                    self.drag = Some(Drag::Report(TermButton::Middle));
                    self.last_report_cell = Some(at);
                } else if let Some(text) = read_primary(cx) {
                    self.paste_text(&text, cx);
                }
            }
            _ => {}
        }
    }

    pub(super) fn mouse_move(
        &mut self,
        e: &MouseMoveEvent,
        bounds: Bounds<Pixels>,
        cx: &mut Context<Self>,
    ) {
        let Some(drag) = self.drag else {
            return;
        };
        let Some(handle) = self.running() else {
            return;
        };
        if e.pressed_button.is_none() {
            // The release happened outside the window and was never seen.
            self.drag = None;
            self.stop_autoscroll();
            if let Drag::Report(button) = drag
                && let Some(at) = self.cell_at(e.position, bounds).or(self.last_report_cell)
            {
                self.report(button, MouseAction::Release, at, &e.modifiers);
            }
            if matches!(drag, Drag::Select)
                && let Some(text) = handle.with_core(|c| c.selection_text())
            {
                write_primary(cx, text);
            }
            return;
        }
        let Some(at) = self.cell_at(e.position, bounds) else {
            return;
        };
        match drag {
            Drag::Report(button) => {
                if self.last_report_cell != Some(at) {
                    self.last_report_cell = Some(at);
                    self.report(button, MouseAction::Drag, at, &e.modifiers);
                }
            }
            Drag::Pending(pressed) => {
                if at != pressed {
                    handle.with_core(|c| c.update_selection(at));
                    self.drag = Some(Drag::Select);
                    self.drag_pointer = Some(e.position);
                    self.update_autoscroll(cx);
                    cx.notify();
                }
            }
            Drag::Select => {
                handle.with_core(|c| c.update_selection(at));
                self.drag_pointer = Some(e.position);
                self.update_autoscroll(cx);
                cx.notify();
            }
        }
    }

    fn stop_autoscroll(&mut self) {
        self.autoscroll = None;
        self.drag_pointer = None;
    }

    /// Lines to scroll for the last pointer position, 0 when inside the bounds.
    fn autoscroll_direction(&self) -> i32 {
        self.drag_pointer.map_or(0, |pos| {
            let bounds = self.painted_bounds();
            autoscroll_lines(
                f32::from(pos.y),
                f32::from(bounds.origin.y),
                f32::from(bounds.origin.y + bounds.size.height),
            )
        })
    }

    /// Start the 50 ms autoscroll task while the pointer is outside the
    /// terminal; drop it once the pointer is back inside.
    pub(super) fn update_autoscroll(&mut self, cx: &mut Context<Self>) {
        if self.autoscroll_direction() == 0 {
            self.autoscroll = None;
            return;
        }
        if self.autoscroll.is_some() {
            return;
        }
        self.autoscroll = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(50))
                    .await;
                let keep = this
                    .update(cx, |this, cx| this.autoscroll_tick(cx))
                    .unwrap_or(false);
                if !keep {
                    break;
                }
            }
        }));
    }

    /// One autoscroll step; false when the task should stop.
    fn autoscroll_tick(&mut self, cx: &mut Context<Self>) -> bool {
        let lines = self.autoscroll_direction();
        let (Some(Drag::Select), Some(pos), Some(handle)) =
            (self.drag, self.drag_pointer, self.running())
        else {
            self.autoscroll = None;
            return false;
        };
        if lines == 0 {
            self.autoscroll = None;
            return false;
        }
        // `cell_at` clamps to the grid, so this is the edge row under the pointer.
        let mut scrolled = true;
        if let Some(at) = self.cell_at(pos, self.painted_bounds()) {
            scrolled = handle.with_core(|c| {
                let before = c.display_offset();
                c.scroll_display(lines);
                c.update_selection(at);
                c.display_offset() != before
            });
        }
        cx.notify();
        if !scrolled {
            // At the top of the history or the bottom: nothing left to do
            // until the pointer moves again.
            self.autoscroll = None;
        }
        scrolled
    }

    pub(super) fn mouse_up(
        &mut self,
        e: &MouseUpEvent,
        bounds: Bounds<Pixels>,
        cx: &mut Context<Self>,
    ) {
        let Some(handle) = self.running() else {
            return;
        };
        match (self.drag, e.button) {
            (Some(Drag::Report(button)), MouseButton::Left | MouseButton::Middle) => {
                let wanted = match e.button {
                    MouseButton::Left => TermButton::Left,
                    _ => TermButton::Middle,
                };
                if button == wanted {
                    if let Some(at) = self.cell_at(e.position, bounds) {
                        self.report(button, MouseAction::Release, at, &e.modifiers);
                    }
                    self.drag = None;
                }
            }
            (Some(Drag::Select), MouseButton::Left) => {
                self.drag = None;
                self.stop_autoscroll();
                if let Some(text) = handle.with_core(|c| c.selection_text()) {
                    write_primary(cx, text);
                }
            }
            (Some(Drag::Pending(_)), MouseButton::Left) => self.drag = None,
            _ => {}
        }
    }

    pub(super) fn wheel(
        &mut self,
        e: &ScrollEvent,
        bounds: Bounds<Pixels>,
        cx: &mut Context<Self>,
    ) {
        let (Some(cell), Some(handle)) = (self.font_cache.as_ref().map(|c| c.cell), self.running())
        else {
            return;
        };
        // Positive is up. GPUI already delivers 3 lines per wheel notch.
        let delta = match e.delta {
            ScrollDelta::Lines(p) => p.y,
            ScrollDelta::Pixels(p) => f32::from(p.y) / f32::from(cell.height),
        };
        let lines = take_wheel_lines(&mut self.wheel_carry, delta);
        if lines == 0 {
            return;
        }
        let mode = handle.with_core(|c| c.mode());
        if self.program_owns_mouse(&e.modifiers) {
            if let Some(at) = self.cell_at(e.position, bounds) {
                let button = if lines > 0 {
                    TermButton::WheelUp
                } else {
                    TermButton::WheelDown
                };
                for _ in 0..lines.unsigned_abs() {
                    self.report(button, MouseAction::Press, at, &e.modifiers);
                }
            }
        } else if let Some(bytes) = wheel_to_keys(lines, mode) {
            handle.write(bytes);
        } else {
            handle.with_core(|c| c.scroll_display(lines));
            cx.notify();
        }
    }
}

fn menu_action(label: &'static str, icon: Glyph, action: impl Action) -> PopupMenuItem {
    PopupMenuItem::new(label)
        .icon(icon)
        .action(Box::new(action))
}

impl gpui_kit::base::dock::Panel for TerminalView {
    fn panel_name(&self) -> &'static str {
        "TerminalView"
    }
}

impl gpui_kit::component::dock::Panel for TerminalView {
    fn tab_name(&self, _: &App) -> Option<SharedString> {
        Some(self.title())
    }

    fn title(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let view = cx.weak_entity();
        h_flex()
            .id("terminal-tab-label")
            .max_w(px(260.))
            .min_w_0()
            .items_center()
            .gap_1()
            .child(match self.agent {
                Some(agent) => crate::agent_icon::agent(agent, cx).into_any_element(),
                None => Icon::new(IconName::SquareTerminal)
                    .small()
                    .flex_shrink_0()
                    .into_any_element(),
            })
            .child(
                div()
                    .min_w_0()
                    .flex_grow(1.)
                    .truncate()
                    .child(TerminalView::title(self)),
            )
            .children(self.activity_marker(cx))
            .child(
                div()
                    .flex_shrink_0()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        Button::new("close-terminal")
                            .icon(IconName::Close)
                            .ghost()
                            .xsmall()
                            .tab_stop(false)
                            .accessibility_label("Close terminal tab")
                            .on_click(cx.listener(|_, _, _, cx| {
                                cx.emit(TerminalViewEvent::CloseRequested)
                            })),
                    ),
            )
            .on_mouse_down(
                MouseButton::Middle,
                cx.listener(|_, _: &MouseDownEvent, _, cx| {
                    cx.emit(TerminalViewEvent::CloseRequested)
                }),
            )
            .context_menu(move |menu, _, _| {
                let view = view.clone();
                menu.item(
                    PopupMenuItem::new("Rename Terminal Tab")
                        .icon(Glyph::Pencil)
                        .on_click(move |_, window, cx| {
                            let view = view.clone();
                            window.defer(cx, move |window, cx| {
                                let _ = view.update(cx, |this, cx| this.rename_tab(window, cx));
                            });
                        }),
                )
            })
    }

    fn inner_padding(&self, _: &App) -> bool {
        false
    }
}

impl Render for TerminalView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (palette, selection, accent, family, size, glass) = {
            let config = cx.global::<AppState>();
            (
                config.theme.terminal.clone(),
                config.theme.selection,
                config.theme.ui.accent,
                config.settings.get().terminal_font_family.clone(),
                config.settings.get().terminal_font_size,
                config.theme.glass,
            )
        };
        let background: Hsla = rgb((u32::from(palette.background.r) << 16)
            | (u32::from(palette.background.g) << 8)
            | u32::from(palette.background.b))
        .into();
        let background = if glass {
            background.opacity(0.30)
        } else {
            background
        };
        let Some(handle) = self.running() else {
            let fg: Hsla = rgb((u32::from(palette.foreground.r) << 16)
                | (u32::from(palette.foreground.g) << 8)
                | u32::from(palette.foreground.b))
            .into();
            return self.render_failure(background, fg).into_any_element();
        };
        let (family, cell) = self.font_for(&family, size, window, cx);
        let search_colors = SearchColors {
            bg: accent,
            fg: readable_on(accent, palette.foreground, palette.background),
        };
        let search_bar = self.search.as_ref().map(|bar| bar.render(cx));
        let (scrolled_back, has_output) = handle.with_core(|core| {
            (
                core.display_offset() != 0,
                core.last_command_output().is_some() && !core.mode().contains(TermMode::ALT_SCREEN),
            )
        });
        div()
            .id("terminal")
            .key_context("Terminal")
            .relative()
            .track_focus(&self.focus)
            .on_action(
                cx.listener(|this, _: &term_actions::Copy, window, cx| this.copy(window, cx)),
            )
            .on_action(cx.listener(|this, _: &term_actions::Cut, window, cx| this.cut(window, cx)))
            .on_action(cx.listener(|this, _: &term_actions::SelectAll, _, cx| {
                this.update_core(|core| core.select_all(), cx)
            }))
            .on_action(cx.listener(|this, _: &term_actions::Reset, window, cx| {
                this.clear_terminal(window, cx)
            }))
            .on_action(cx.listener(|this, _: &term_actions::PageUp, _, cx| {
                this.update_core(|core| core.scroll_page(true), cx)
            }))
            .on_action(cx.listener(|this, _: &term_actions::PageDown, _, cx| {
                this.update_core(|core| core.scroll_page(false), cx)
            }))
            .on_action(cx.listener(|this, _: &term_actions::ScrollTop, _, cx| {
                this.update_core(|core| core.scroll_to_top(), cx)
            }))
            .on_action(cx.listener(|this, _: &term_actions::ScrollBottom, _, cx| {
                this.update_core(|core| core.scroll_to_bottom(), cx)
            }))
            .on_action(
                cx.listener(|this, _: &term_actions::Paste, window, cx| this.paste(window, cx)),
            )
            .on_drop(cx.listener(|this, files: &ExternalPaths, window, cx| {
                // Dropping does not focus the window the files were dragged to.
                window.activate_window();
                window.focus(&this.focus, cx);
                this.paste_paths(files.paths(), cx);
            }))
            .on_action(
                cx.listener(|this, _: &term_actions::Clear, _, cx| this.clear_scrollback(cx)),
            )
            .on_action(
                cx.listener(|this, _: &term_actions::SearchScrollback, window, cx| {
                    this.open_search(window, cx)
                }),
            )
            .size_full()
            .bg(background)
            .overflow_hidden()
            .child(TerminalElement {
                handle,
                palette,
                selection,
                search: search_colors,
                family,
                font_size: px(size),
                cell,
                focused: self.focus.is_focused(window),
                last_size: self.last_size.clone(),
                focus: self.focus.clone(),
                view: cx.entity(),
                preedit: self.preedit.clone().map(Into::into),
                cursor_cell: self.cursor_cell.clone(),
                painted_bounds: self.painted_bounds.clone(),
                copied_revision: self.copy_feedback.as_ref().map(|(revision, _)| *revision),
            })
            .children(search_bar)
            .when(scrolled_back, |this| {
                this.child(
                    div().absolute().bottom_3().right_3().child(
                        Button::new("terminal-scroll-bottom")
                            .small()
                            .primary()
                            .icon(IconName::ArrowDown)
                            .tooltip("Scroll to bottom")
                            .on_click(cx.listener(|this, _, window, cx| {
                                window.focus(&this.focus, cx);
                                this.update_core(|core| core.scroll_to_bottom(), cx);
                            })),
                    ),
                )
            })
            .context_menu({
                let focus = self.focus.clone();
                let view = cx.entity().downgrade();
                move |menu, window, cx| {
                    menu.min_w(px(200.))
                        .action_context(focus.clone())
                        .item(menu_action("Copy", Glyph::Copy, term_actions::Copy))
                        .when(has_output, |menu| {
                            let view = view.clone();
                            menu.item(
                                PopupMenuItem::new("Copy Output")
                                    .icon(Glyph::Copy)
                                    .on_click(move |_, window, cx| {
                                        let _ = view.update(cx, |this, cx| {
                                            this.copy_command_output(window, cx);
                                        });
                                    }),
                            )
                        })
                        .item(menu_action("Cut", Glyph::Scissors, term_actions::Cut))
                        .item(menu_action(
                            "Paste",
                            Glyph::ClipboardPaste,
                            term_actions::Paste,
                        ))
                        .item(menu_action(
                            "Select All",
                            Glyph::SquareDashed,
                            term_actions::SelectAll,
                        ))
                        .separator()
                        .item(menu_action(
                            "Clear Scrollback",
                            Glyph::ListMinus,
                            term_actions::Clear,
                        ))
                        .item(menu_action(
                            "Clear Terminal",
                            Glyph::Eraser,
                            term_actions::Reset,
                        ))
                        .separator()
                        .submenu_with_icon(
                            Some(Glyph::Columns2.into()),
                            "Split",
                            window,
                            cx,
                            |menu, _, _| {
                                menu.item(menu_action(
                                    "Split Right",
                                    Glyph::Columns2,
                                    workspace_actions::SplitRight,
                                ))
                                .item(menu_action(
                                    "Split Down",
                                    Glyph::Rows2,
                                    workspace_actions::SplitDown,
                                ))
                                .separator()
                                .item(menu_action(
                                    "Focus Left Pane",
                                    Glyph::ArrowLeft,
                                    workspace_actions::FocusPaneLeft,
                                ))
                                .item(menu_action(
                                    "Focus Right Pane",
                                    Glyph::ArrowRight,
                                    workspace_actions::FocusPaneRight,
                                ))
                                .item(menu_action(
                                    "Focus Upper Pane",
                                    Glyph::ArrowUp,
                                    workspace_actions::FocusPaneUp,
                                ))
                                .item(menu_action(
                                    "Focus Lower Pane",
                                    Glyph::ArrowDown,
                                    workspace_actions::FocusPaneDown,
                                ))
                            },
                        )
                        .submenu_with_icon(
                            Some(Glyph::PanelsTopLeft.into()),
                            "Tab",
                            window,
                            cx,
                            |menu, _, _| {
                                menu.item(menu_action(
                                    "New Terminal Tab",
                                    Glyph::SquarePlus,
                                    workspace_actions::NewTerminal,
                                ))
                                .item(menu_action(
                                    "Rename Tab",
                                    Glyph::Pencil,
                                    term_actions::RenameTab,
                                ))
                                .item(menu_action(
                                    "Close Tab",
                                    Glyph::X,
                                    workspace_actions::CloseTab,
                                ))
                                .separator()
                                .item(menu_action(
                                    "Next Tab",
                                    Glyph::ArrowRight,
                                    workspace_actions::NextTab,
                                ))
                                .item(menu_action(
                                    "Previous Tab",
                                    Glyph::ArrowLeft,
                                    workspace_actions::PrevTab,
                                ))
                            },
                        )
                        .submenu_with_icon(
                            Some(Glyph::AppWindow.into()),
                            "Window",
                            window,
                            cx,
                            |menu, _, _| {
                                menu.item(menu_action(
                                    "New Window",
                                    Glyph::AppWindow,
                                    workspace_actions::NewWindow,
                                ))
                                .item(menu_action(
                                    "Close Window",
                                    Glyph::X,
                                    workspace_actions::Quit,
                                ))
                            },
                        )
                        .separator()
                        .item(menu_action(
                            "Settings",
                            Glyph::Settings2,
                            workspace_actions::ShowPreferences,
                        ))
                }
            })
            .into_any_element()
    }
}

impl TerminalView {
    /// The tab for a shell that never started: the error, centred, and
    /// nothing else. It keeps the `Terminal` context and focus so it behaves
    /// like any tab (switching, closing); the terminal actions have no
    /// handler here and do nothing.
    fn render_failure(&self, background: Hsla, fg: Hsla) -> impl IntoElement {
        let message = match &self.session {
            Session::Failed(message) => message.clone(),
            Session::Running(_) => SharedString::default(),
        };
        div()
            .id("terminal")
            .key_context("Terminal")
            .track_focus(&self.focus)
            .size_full()
            .bg(background)
            .flex()
            .items_center()
            .justify_center()
            .p_4()
            .text_color(fg)
            .child(message)
    }
}

/// IME integration (map section 5.3). Plain typed text, shifted text and
/// dead-key/compose results arrive through `replace_text_in_range`; the router
/// never encodes them, so each reaches the PTY once. A terminal has no text
/// model, so the document-query methods answer "empty".
impl EntityInputHandler for TerminalView {
    fn text_for_range(
        &mut self,
        _range: Range<usize>,
        _adjusted: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        None
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: 0..0,
            reversed: false,
        })
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        self.preedit.as_ref().map(|p| 0..p.encode_utf16().count())
    }

    fn unmark_text(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if self.preedit.take().is_some() {
            cx.notify();
        }
    }

    fn replace_text_in_range(
        &mut self,
        _range: Option<Range<usize>>,
        text: &str,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.preedit.take().is_some() {
            cx.notify();
        }
        if !text.is_empty() {
            self.write_key_input(text.as_bytes().to_vec(), cx);
        }
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        _range: Option<Range<usize>>,
        new_text: &str,
        _new_selected_range: Option<Range<usize>>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !new_text.is_empty() {
            self.update_core(|core| core.scroll_to_bottom(), cx);
        }
        self.preedit = (!new_text.is_empty()).then(|| new_text.to_string());
        cx.notify();
    }

    /// The cursor cell, so the IME popup sits at the cursor.
    fn bounds_for_range(
        &mut self,
        _range_utf16: Range<usize>,
        element_bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let cell = self.font_cache.as_ref()?.cell;
        let (row, col) = self.cursor_cell.get();
        Some(Bounds::new(
            point(
                element_bounds.origin.x + cell.width * f32::from(col),
                element_bounds.origin.y + cell.height * f32::from(row),
            ),
            size(cell.width, cell.height),
        ))
    }

    fn character_index_for_point(
        &mut self,
        _point: Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        None
    }
}

#[cfg(test)]
mod title_tests {
    use super::TabTitle;

    #[test]
    fn custom_title_survives_shell_changes_and_can_be_cleared() {
        let mut title = TabTitle::default();
        title.rename("  build / 测试  ");
        title.shell = Some("running tests".into());
        assert_eq!(title.displayed().as_ref(), "build / 测试");
        title.rename(" ");
        assert_eq!(title.displayed().as_ref(), "running tests");
        title.shell = None;
        assert_eq!(title.displayed().as_ref(), "shell");
    }
}
