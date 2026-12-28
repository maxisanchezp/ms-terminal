//! The workspace: a dock of terminal and editor tabs and splits below the
//! title bar.
//!
//! The dock's tree (`DockArea::layout`) is the source of truth for which tabs
//! share a group. Terminal focus lives in `TerminalRegistry`; an editor is
//! focused when focus is inside it.
//!
//! Pane navigation: the dock gives no access to a group's painted bounds, so
//! each `TerminalView` records the bounds it last painted. A group's rect is
//! the bounds of its active terminal (the only one that paints); groups whose
//! terminal has not painted yet are left out.

mod tab_switcher;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::base::Placement;
use gpui_kit::base::dock::{DockPlacement, InsertTarget, NodeId, PaneRef, PanelId};
use gpui_kit::component::button::ButtonVariants as _;
use gpui_kit::component::dock::{DockArea, DockLayout, DockSkin, PanelHandle};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::resizable::{ResizableState, h_resizable, resizable_panel};
use gpui_kit::component::{TitleBar, WindowExt as _, h_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ms_config::{KEYMAP_FILE, SETTINGS_FILE, config_dir};
use ms_files::RecoveryStore;
use ms_search::FileList;

use crate::actions::workspace as act;
use crate::app_state::{AppState, FontPane, ensure_config_file};
use crate::editor::prompt::{self, Kind, Prompt};
use crate::editor::{EditorView, EditorViewEvent, SaveResult};
use crate::explorer::view::ExplorerView;
use crate::git::{DiffView, DiffViewEvent, GitAction, GitPanel};
use crate::palette::{self, Mode};
use crate::picker::{self, PickerInit};
use crate::project_search::{ProjectSearchEvent, ProjectSearchView};
use crate::recovery::{RecoveryGuard, run_backup_cycle};
use crate::sidebar::Sidebar;
use crate::terminal::{TerminalView, TerminalViewEvent};
use crate::update::Updater;
use crate::usage::{UsageView, UsageViewEvent};
use crate::workspace_model::{
    ClosedFiles, Dir, PaneRect, QuitDecision, SidebarKind, TabKind, editor_picker_root, neighbour,
    new_terminal_cwd, next_index, quit_decision, retarget_path, should_quit_when_closed,
    sidebar_toggle, stale_diff_repo, unsaved_lines,
};

/// What a dock tab holds: a terminal or an editor.
#[derive(Clone, PartialEq)]
enum Item {
    Terminal(Entity<TerminalView>),
    Editor(Entity<EditorView>),
    /// The one search-in-all-files tab. Never dirty.
    Search(Entity<ProjectSearchView>),
    /// A read-only git diff of one file and side.
    Diff(Entity<DiffView>),
    /// The one AI usage tab. Never dirty.
    Usage(Entity<UsageView>),
}

impl Item {
    fn id(&self) -> PanelId {
        match self {
            Item::Terminal(v) => PanelId::from(v.entity_id()),
            Item::Editor(v) => PanelId::from(v.entity_id()),
            Item::Search(v) => PanelId::from(v.entity_id()),
            Item::Diff(v) => PanelId::from(v.entity_id()),
            Item::Usage(v) => PanelId::from(v.entity_id()),
        }
    }

    fn focus_handle(&self, cx: &App) -> FocusHandle {
        match self {
            Item::Terminal(v) => v.focus_handle(cx),
            Item::Editor(v) => v.focus_handle(cx),
            Item::Search(v) => v.focus_handle(cx),
            Item::Diff(v) => v.focus_handle(cx),
            Item::Usage(v) => v.focus_handle(cx),
        }
    }

    fn panel(&self) -> Arc<PanelHandle> {
        match self {
            Item::Terminal(v) => Arc::new(PanelHandle::new(v.clone())),
            Item::Editor(v) => Arc::new(PanelHandle::new(v.clone())),
            Item::Search(v) => Arc::new(PanelHandle::new(v.clone())),
            Item::Diff(v) => Arc::new(PanelHandle::new(v.clone())),
            Item::Usage(v) => Arc::new(PanelHandle::new(v.clone())),
        }
    }

    /// Whether keyboard focus is inside the tab (for an editor, its find bar
    /// counts too).
    fn has_focus(&self, window: &Window, cx: &App) -> bool {
        match self {
            Item::Terminal(v) => v.focus_handle(cx).contains_focused(window, cx),
            Item::Editor(v) => v.read(cx).has_focus_within(window, cx),
            Item::Search(v) => v.read(cx).has_focus_within(window, cx),
            Item::Diff(v) => v.read(cx).has_focus_within(window, cx),
            Item::Usage(v) => v.read(cx).has_focus_within(window, cx),
        }
    }

    fn painted_bounds(&self, cx: &App) -> Bounds<Pixels> {
        match self {
            Item::Terminal(v) => v.read(cx).painted_bounds(),
            Item::Editor(v) => v.read(cx).painted_bounds(),
            Item::Search(v) => v.read(cx).painted_bounds(),
            Item::Diff(v) => v.read(cx).painted_bounds(),
            Item::Usage(v) => v.read(cx).painted_bounds(),
        }
    }

    fn kind(&self) -> TabKind {
        match self {
            Item::Terminal(_) => TabKind::Terminal,
            Item::Editor(_) => TabKind::Editor,
            Item::Search(_) => TabKind::Search,
            Item::Diff(_) => TabKind::Diff,
            Item::Usage(_) => TabKind::Usage,
        }
    }

    fn terminal(&self) -> Option<&Entity<TerminalView>> {
        match self {
            Item::Terminal(v) => Some(v),
            Item::Editor(_) | Item::Search(_) | Item::Diff(_) | Item::Usage(_) => None,
        }
    }
}

/// One tab. The subscription ends when the tab is dropped.
struct Tab {
    item: Item,
    _events: Subscription,
}

/// A tab group in the center dock, in layout order.
struct Group {
    node: NodeId,
    panels: Vec<Item>,
    active: usize,
}

impl Group {
    fn active_item(&self) -> Option<&Item> {
        self.panels.get(self.active)
    }
}

pub struct Workspace {
    dock: Entity<DockArea>,
    tab_drag: crate::dock_tabs::TabDragState,
    /// The process's cwd at launch; the cwd of terminals with no known one.
    root: PathBuf,
    root_request: picker::QueryTracker,
    tabs: Vec<Tab>,
    tab_switcher: Option<tab_switcher::TabSwitcher>,
    closed_files: ClosedFiles,
    /// "Save All" of a quit is running; further quit requests are ignored.
    quit_saving: bool,
    /// The last complete file listing for the open-file picker, and when it
    /// was built. Never a cancelled (partial) listing.
    file_cache: Option<(Arc<FileList>, Instant)>,
    /// The sidebar lives outside the dock and never enters `tabs`.
    sidebar: Entity<Sidebar>,
    sidebar_width: Pixels,
    preferences: Option<AnyWindowHandle>,
    sidebar_terminal: Option<EntityId>,
    sidebar_directory: PathBuf,
    sidebar_directory_task: Task<()>,
    /// The explorer inside the sidebar.
    explorer: Entity<ExplorerView>,
    /// The git panel inside the sidebar. It exists while the sidebar is hidden,
    /// so palette git commands work then.
    git_panel: Entity<GitPanel>,
    /// Which panel the sidebar shows; `None` while it is hidden (always on launch).
    sidebar_shown: Option<SidebarKind>,
    /// The tab that had focus when the sidebar took it, to give it back.
    sidebar_return: Option<PanelId>,
    /// Where unsaved buffers are backed up; `None` without a state dir.
    recovery: Option<Arc<RecoveryGuard>>,
    /// A failed backup was already reported this session.
    backup_warned: bool,
    /// The periodic backup loop; dropped with the workspace.
    _backup_cycle: Option<Task<()>>,
}

/// How often unsaved buffers are backed up.
const BACKUP_INTERVAL: Duration = Duration::from_secs(5);

impl Workspace {
    pub fn set_sidebar_position(
        &mut self,
        position: ms_config::SidebarPosition,
        cx: &mut Context<Self>,
    ) {
        let result = config_dir()
            .ok_or_else(|| "No config directory is available".to_string())
            .and_then(|dir| {
                crate::app_state::write_preference(
                    &dir,
                    None,
                    "sidebar_position",
                    serde_json::to_value(position).unwrap(),
                )
                .map_err(|e| e.to_string())
            });
        match result {
            Ok(()) => {
                let state = cx.global_mut::<AppState>();
                let mut next = state.settings.get().clone();
                next.sidebar_position = position;
                state.settings.apply(Ok::<_, String>(next));
                cx.notify();
            }
            Err(message) => eprintln!("ms-terminal: {message}"),
        }
    }

    pub fn new(
        recovery: Option<RecoveryStore>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let root = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("/"));
        let workspace = cx.weak_entity();
        let tab_drag = crate::dock_tabs::TabDragState::default();
        let dock = cx.new(|cx| {
            DockArea::new("main", Some(1), window, cx).with_renderer(Rc::new(
                crate::dock_tabs::WorkspaceDock::new(
                    DockSkin::new(cx),
                    workspace.clone(),
                    tab_drag.clone(),
                ),
            ))
        });
        let show_hidden = cx.global::<AppState>().settings.get().explorer_show_hidden;
        let explorer = cx
            .new(|cx| ExplorerView::new(root.clone(), workspace.clone(), show_hidden, window, cx));
        let git_panel = cx.new(|cx| GitPanel::new(root.clone(), workspace.clone(), window, cx));
        let sidebar =
            cx.new(|cx| Sidebar::new(explorer.clone(), git_panel.clone(), cx, workspace.clone()));
        let mut this = Self {
            dock,
            tab_drag,
            sidebar_directory: root.clone(),
            sidebar_directory_task: Task::ready(()),
            sidebar_terminal: None,
            root,
            root_request: Default::default(),
            tabs: Vec::new(),
            tab_switcher: None,
            closed_files: ClosedFiles::default(),
            quit_saving: false,
            file_cache: None,
            sidebar,
            sidebar_width: px(260.),
            preferences: None,
            explorer,
            git_panel,
            sidebar_shown: None,
            sidebar_return: None,
            recovery: recovery.map(|store| Arc::new(RecoveryGuard::new(store))),
            backup_warned: false,
            _backup_cycle: None,
        };
        this._backup_cycle = this
            .recovery
            .clone()
            .map(|guard| Self::start_backup_cycle(guard, window, cx));
        cx.observe_window_activation(window, |this, window, cx| {
            if !window.is_window_active() {
                this.cancel_tab_switch(cx);
            }
        })
        .detach();
        // Closing the window goes through the same unsaved-work check as Ctrl+Q.
        let weak = cx.weak_entity();
        window.on_window_should_close(cx, move |window, cx| {
            weak.update(cx, |this, cx| this.request_quit(window, cx))
                .unwrap_or(true)
        });
        let first = this.open_terminal(this.root.clone(), window, cx);
        this.sidebar_terminal = first.terminal().map(|term| term.entity_id());
        let layout =
            DockLayout::h_split().child(DockLayout::tabs().panel_view(first.panel(), cx), None);
        this.dock
            .update(cx, |dock, cx| dock.set_center(layout, window, cx));
        window.focus(&first.focus_handle(cx), cx);
        this
    }

    /// Create a terminal and start tracking its events. It is not in the dock yet.
    fn open_terminal(&mut self, cwd: PathBuf, window: &mut Window, cx: &mut Context<Self>) -> Item {
        let view = cx.new(|cx| TerminalView::new(Some(cwd), window, cx));
        self.track_terminal(view, window, cx)
    }

    fn track_terminal(
        &mut self,
        view: Entity<TerminalView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Item {
        let events = cx.subscribe_in(
            &view,
            window,
            |this, term, event: &TerminalViewEvent, window, cx| match event {
                TerminalViewEvent::Exited => {
                    // Let the frame that shows the shell's last output run first.
                    let term = term.clone();
                    cx.on_next_frame(window, move |this, window, cx| {
                        if term.read(cx).has_exited() {
                            this.close_item(&Item::Terminal(term), window, cx);
                        }
                    });
                }
                TerminalViewEvent::Focused if this.sidebar_terminal != Some(term.entity_id()) => {
                    this.sidebar_terminal = Some(term.entity_id());
                    this.follow_terminal_directory(term, window, cx);
                }
                TerminalViewEvent::DirectoryChanged
                    if this.sidebar_terminal == Some(term.entity_id()) =>
                {
                    this.follow_terminal_directory(term, window, cx);
                }
                TerminalViewEvent::Focused | TerminalViewEvent::DirectoryChanged => {}
                TerminalViewEvent::TitleChanged => this.dock.update(cx, |_, cx| cx.notify()),
                TerminalViewEvent::CloseRequested => {
                    this.request_close(&Item::Terminal(term.clone()), window, cx)
                }
            },
        );
        let item = Item::Terminal(view);
        self.tabs.push(Tab {
            item: item.clone(),
            _events: events,
        });
        item
    }

    /// Create an editor for `path` and start tracking its events. It is not in
    /// the dock yet.
    fn create_editor(
        &mut self,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Item {
        let view = EditorView::open(path, window, cx);
        let events = cx.subscribe_in(
            &view,
            window,
            |this, editor, event: &EditorViewEvent, window, cx| match event {
                // The tab title carries the dirty marker.
                EditorViewEvent::DirtyChanged => {
                    this.dock.update(cx, |_, cx| cx.notify());
                    this.refresh_explorer_buffers(cx);
                }
                // A save changes the git status too.
                EditorViewEvent::Saved => {
                    this.dock.update(cx, |_, cx| cx.notify());
                    this.git_panel.update(cx, |p, cx| p.refresh(window, cx));
                }
                EditorViewEvent::RevealInExplorer => {
                    this.sidebar_return = Some(Item::Editor(editor.clone()).id());
                    this.sidebar_shown = Some(SidebarKind::Explorer);
                    this.sidebar.update(cx, |sidebar, cx| {
                        sidebar.set_shown(Some(SidebarKind::Explorer), window, cx)
                    });
                    let path = editor.read(cx).path().to_path_buf();
                    this.explorer
                        .update(cx, |explorer, cx| explorer.reveal(path, window, cx));
                    cx.notify();
                }
                // The tab's close button or middle click.
                EditorViewEvent::CloseRequested => {
                    this.request_close(&Item::Editor(editor.clone()), window, cx)
                }
                // The dock closed the tab itself; forget it.
                EditorViewEvent::Closed => {
                    let item = Item::Editor(editor.clone());
                    if let Some(pos) = this.tabs.iter().position(|t| t.item == item) {
                        this.tabs.remove(pos);
                        this.closed_files.remember(editor.read(cx).path());
                        this.refresh_explorer_buffers(cx);
                    }
                }
            },
        );
        let item = Item::Editor(view);
        self.tabs.push(Tab {
            item: item.clone(),
            _events: events,
        });
        item
    }

    fn item_for(&self, id: PanelId) -> Option<Item> {
        self.tabs
            .iter()
            .map(|t| &t.item)
            .find(|i| i.id() == id)
            .cloned()
    }

    /// Tab groups of the center dock in layout order.
    fn groups(&self, cx: &App) -> Vec<Group> {
        let mut groups = Vec::new();
        if let Some(tree) = self.dock.read(cx).layout(DockPlacement::Center) {
            tree.root().walk(&mut |node| {
                if let PaneRef::Tabs { panels, active_ix } = node.kind() {
                    groups.push(Group {
                        node: node.id(),
                        panels: panels.iter().filter_map(|p| self.item_for(*p)).collect(),
                        active: active_ix,
                    });
                }
            });
        }
        groups
    }

    /// Active item of every group that has painted, with its rect.
    fn pane_rects(&self, cx: &App) -> Vec<(Item, PaneRect)> {
        self.groups(cx)
            .iter()
            .filter_map(|g| g.active_item().cloned())
            .filter_map(|item| {
                let b = item.painted_bounds(cx);
                let (w, h) = (f32::from(b.size.width), f32::from(b.size.height));
                (w > 0.0 && h > 0.0).then(|| {
                    let rect = PaneRect {
                        x: f32::from(b.origin.x),
                        y: f32::from(b.origin.y),
                        w,
                        h,
                    };
                    (item, rect)
                })
            })
            .collect()
    }

    /// Show `item` in its group and give it keyboard focus.
    fn focus_item(&mut self, item: &Item, window: &mut Window, cx: &mut Context<Self>) {
        let id = item.id();
        self.dock
            .update(cx, |dock, cx| dock.select_panel(id, window, cx));
        window.focus(&item.focus_handle(cx), cx);
    }

    /// Show and focus the terminal tab a notification came from.
    pub(crate) fn focus_terminal(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let item = self
            .tabs
            .iter()
            .map(|tab| &tab.item)
            .find(|item| {
                item.terminal()
                    .is_some_and(|t| t.entity_id().as_u64() == id)
            })
            .cloned();
        if let Some(item) = item {
            self.focus_item(&item, window, cx);
        }
    }

    pub(crate) fn is_dragging_tab(&self) -> bool {
        self.tab_drag.is_active()
    }

    pub(crate) fn move_dragged_tab(
        &mut self,
        panel: PanelId,
        target: InsertTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(item) = self.item_for(panel) else {
            return;
        };
        self.dock
            .update(cx, |dock, cx| dock.move_panel(panel, target, window, cx));
        window.focus(&item.focus_handle(cx), cx);
    }

    /// Add `item` to the dock: as a tab of `group`, or in a new pane beside it.
    fn place(
        &mut self,
        item: &Item,
        target: Option<InsertTarget>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let id = item.id();
        // `add_panel_view` always joins (and activates in) the first group;
        // remember what that group showed so a move away can restore it.
        let first = self.groups(cx).into_iter().next();
        let first_shown = first.as_ref().and_then(|g| g.active_item()).map(Item::id);
        let moves_away = match (&target, &first) {
            (Some(InsertTarget::Tabs { node, .. }), Some(g)) => *node != g.node,
            (Some(InsertTarget::Split { .. }), _) => true,
            _ => false,
        };
        let handle = item.panel();
        self.dock.update(cx, |dock, cx| {
            dock.add_panel_view(handle, DockPlacement::Center, None, window, cx);
            if let Some(target) = target
                && moves_away
            {
                dock.move_panel(id, target, window, cx);
            }
            if let Some(shown) = first_shown
                && shown != id
            {
                dock.select_panel(shown, window, cx);
            }
        });
        self.focus_item(item, window, cx);
    }

    /// The tab that has keyboard focus.
    fn focused(&self, window: &Window, cx: &mut Context<Self>) -> Option<Item> {
        // Focus anywhere inside the tab counts, so a terminal's search bar
        // (which holds focus instead of the grid) still finds its tab.
        self.tabs
            .iter()
            .map(|t| &t.item)
            .find(|i| i.has_focus(window, cx))
            .cloned()
    }

    /// `ToggleExplorer` / `ToggleGitPanel`: show `pressed` (focused), switch to
    /// it, or hide the sidebar when it is the panel already shown.
    fn toggle_sidebar(
        &mut self,
        pressed: SidebarKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let inside = self.sidebar.read(cx).has_focus_within(window, cx);
        let next = sidebar_toggle(self.sidebar_shown, pressed);
        self.sidebar_shown = next;
        self.sidebar
            .update(cx, |s, cx| s.set_shown(next, window, cx));
        match next {
            Some(_) => {
                if !inside {
                    self.sidebar_return = self.focused(window, cx).map(|item| item.id());
                }
                self.sidebar.update(cx, |s, cx| s.focus(window, cx));
            }
            None if inside => {
                self.focus_content(window, cx);
            }
            None => {}
        }
        cx.notify();
    }

    fn focus_content(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let back = self
            .sidebar_return
            .take()
            .and_then(|id| self.item_for(id))
            .or_else(|| {
                self.groups(cx)
                    .into_iter()
                    .find_map(|g| g.active_item().cloned())
            })
            .or_else(|| self.tabs.first().map(|t| t.item.clone()));
        if let Some(item) = back {
            self.focus_item(&item, window, cx);
        }
    }

    fn switch_sidebar_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.sidebar_shown.is_none() {
            self.toggle_sidebar(self.sidebar.read(cx).kind(), window, cx);
        } else if self.sidebar.read(cx).has_focus_within(window, cx) {
            self.focus_content(window, cx);
        } else {
            self.sidebar_return = self.focused(window, cx).map(|item| item.id());
            self.sidebar
                .update(cx, |sidebar, cx| sidebar.focus(window, cx));
        }
    }

    /// A git command from the palette or a shortcut; the panel runs it even
    /// while the sidebar is hidden.
    fn git_action(&mut self, action: GitAction, window: &mut Window, cx: &mut Context<Self>) {
        if self.sidebar.read(cx).is_remote() {
            window.push_notification(
                Notification::info("Git actions are available for local folders"),
                cx,
            );
            return;
        }
        self.git_panel.update(cx, |p, cx| p.run(action, window, cx));
    }

    /// cwd for a new terminal: the focused one's last known directory, else the root.
    fn new_terminal_cwd(&self, focused: Option<&Item>, cx: &App) -> PathBuf {
        let inherited = focused
            .and_then(Item::terminal)
            .and_then(|t| t.read(cx).last_cwd().cloned());
        new_terminal_cwd(inherited.as_deref(), &self.root)
    }

    /// `workspace::OpenFolder`: pick a folder and make it the root.
    fn open_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: None,
        });
        cx.spawn_in(window, async move |this, cx| {
            let outcome = match picked.await {
                Ok(Ok(Some(paths))) => paths.into_iter().next().map(Ok),
                Ok(Ok(None)) => None,
                Ok(Err(e)) => Some(Err(e.to_string())),
                Err(e) => Some(Err(e.to_string())),
            };
            let _ = this.update_in(cx, |this, window, cx| match outcome {
                Some(Ok(path)) => this.set_root(path, window, cx),
                Some(Err(e)) => window.push_notification(
                    Notification::error(format!("Couldn't open the folder picker: {e}")),
                    cx,
                ),
                None => {}
            });
        })
        .detach();
    }

    /// Make `root` the workspace folder. Existing terminals, editors and
    /// tabs are untouched; new terminals start here, the explorer and the git
    /// panel show it and the file picker lists it.
    pub fn set_root(&mut self, root: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let request = self.root_request.begin();
        // Canonicalizing touches the filesystem (a slow or dead mount can
        // block), so it runs off the UI thread.
        cx.spawn_in(window, async move |this, cx| {
            let checked = cx
                .background_executor()
                .spawn(async move {
                    match root.canonicalize() {
                        Ok(r) if r.is_dir() => Ok(r),
                        Ok(r) => Err(format!("{} is not a folder", r.display())),
                        Err(e) => Err(format!("Couldn't open {}: {e}", root.display())),
                    }
                })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                if !this.root_request.accept(request) {
                    return;
                }
                match checked {
                    Ok(root) => this.apply_root(root, window, cx),
                    Err(message) => window.push_notification(Notification::error(message), cx),
                }
            });
        })
        .detach();
    }

    fn follow_terminal_directory(
        &mut self,
        term: &Entity<TerminalView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let remote = term.read(cx).remote_explorer().cloned();
        self.sidebar.update(cx, |sidebar, cx| {
            sidebar.set_remote(remote.clone(), self.sidebar_shown, window, cx);
        });
        if remote.is_some() {
            return;
        }
        let Some(dir) = term.read(cx).last_cwd().cloned() else {
            return;
        };
        if self.sidebar_directory == dir {
            return;
        }
        self.set_search_directory(dir.clone(), window, cx);
        self.sidebar_directory_task = cx.spawn_in(window, async move |this, cx| {
            let root = cx
                .background_executor()
                .spawn(async move { dir.canonicalize().ok().filter(|p| p.is_dir()) })
                .await;
            let Some(root) = root else { return };
            if this
                .update_in(cx, |this, _, cx| {
                    this.explorer
                        .update(cx, |e, cx| e.set_root(root.clone(), cx));
                })
                .is_err()
            {
                return;
            }
            let directory = root.clone();
            let repo = cx
                .background_executor()
                .spawn(async move { ms_git::Repo::discover(ms_git::Git::system(), &directory) })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.git_panel.update(cx, |panel, cx| {
                    panel.follow_directory(root, repo, window, cx)
                });
            });
        });
    }

    fn set_search_directory(&mut self, dir: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        self.invalidate_file_cache();
        self.sidebar_directory = dir;
        for tab in &self.tabs {
            if let Item::Search(view) = &tab.item {
                view.update(cx, |search, cx| {
                    search.set_root(&self.sidebar_directory, window, cx)
                });
            }
        }
    }

    /// The UI-thread half of `set_root`, for a canonical existing folder.
    fn apply_root(&mut self, root: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        self.sidebar_directory_task = Task::ready(());
        self.set_search_directory(root.clone(), window, cx);
        self.root = root.clone();
        self.explorer
            .update(cx, |e, cx| e.set_root(root.clone(), cx));
        // Diff tabs of a repository outside the new root's tree are noise now.
        // Closing them keeps a terminal or editor open (set_root is a user
        // action with those present), so `close_item` cannot reach the quit
        // path; were none left, quitting would be the right outcome anyway.
        let stale: Vec<Item> = self
            .tabs
            .iter()
            .filter_map(|tab| match &tab.item {
                Item::Diff(diff) if stale_diff_repo(diff.read(cx).repo_top(), &root) => {
                    Some(tab.item.clone())
                }
                _ => None,
            })
            .collect();
        self.git_panel
            .update(cx, |p, cx| p.set_root(root, window, cx));
        for item in &stale {
            self.close_item(item, window, cx);
        }
        cx.notify();
    }

    fn group_of(&self, item: &Item, cx: &App) -> Option<NodeId> {
        self.dock
            .read(cx)
            .layout(DockPlacement::Center)?
            .find_panel_node(item.id())
    }

    fn tabs_target(&self, focused: Option<&Item>, cx: &App) -> Option<InsertTarget> {
        focused
            .and_then(|t| self.group_of(t, cx))
            .map(|node| InsertTarget::Tabs {
                node,
                ix: None,
                activate: true,
            })
    }

    fn new_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let focused = self.focused(window, cx);
        let cwd = self.new_terminal_cwd(focused.as_ref(), cx);
        let target = self.tabs_target(focused.as_ref(), cx);
        let item = self.open_terminal(cwd, window, cx);
        self.place(&item, target, window, cx);
    }

    /// Open Settings on its Updates page.
    pub(crate) fn show_updates(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if cx.has_global::<Updater>() {
            cx.global_mut::<Updater>().page_wanted = true;
        }
        self.show_preferences(window, cx);
    }

    fn show_preferences(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Err(e) = crate::preferences::open(&mut self.preferences, window, cx) {
            window.push_notification(
                Notification::error(format!("Could not open Settings: {e}")),
                cx,
            );
        }
    }

    /// Open a terminal tab with `command` typed but not run.
    pub(crate) fn type_in_new_terminal(
        &mut self,
        command: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let focused = self.focused(window, cx);
        let cwd = self.new_terminal_cwd(focused.as_ref(), cx);
        let target = self.tabs_target(focused.as_ref(), cx);
        let item = self.open_terminal(cwd, window, cx);
        self.place(&item, target, window, cx);
        if let Some(terminal) = item.terminal().cloned() {
            // Give the shell time to show its prompt first.
            cx.spawn(async move |_, cx| {
                cx.background_executor()
                    .timer(Duration::from_millis(900))
                    .await;
                terminal.update(cx, |terminal, _| {
                    if let Some(handle) = terminal.handle() {
                        handle.write(command.into_bytes());
                    }
                });
            })
            .detach();
        }
    }

    fn connect_ssh(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        use crate::name_prompt::{self, NamePrompt, NameTarget};
        let workspace = cx.weak_entity();
        name_prompt::open(
            NamePrompt {
                title: "Connect via SSH".into(),
                initial: String::new(),
                target: NameTarget::SshDestination,
            },
            window,
            cx,
            move |destination, window, cx| {
                let _ = workspace.update(cx, |this, cx| this.open_ssh(&destination, window, cx));
            },
        );
    }

    fn open_ssh(&mut self, destination: &str, window: &mut Window, cx: &mut Context<Self>) {
        let connection = match crate::ssh::SshConnection::new(destination) {
            Ok(connection) => connection,
            Err(error) => {
                window.push_notification(Notification::error(error.to_string()), cx);
                return;
            }
        };
        let focused = self.focused(window, cx);
        let target = self.tabs_target(focused.as_ref(), cx);
        let view = cx.new(|cx| TerminalView::new_ssh(connection, window, cx));
        let item = self.track_terminal(view, window, cx);
        self.sidebar_shown = Some(SidebarKind::Explorer);
        self.sidebar.update(cx, |sidebar, cx| {
            sidebar.set_shown(self.sidebar_shown, window, cx)
        });
        self.place(&item, target, window, cx);
        cx.notify();
    }

    /// Open `path` (relative paths resolve against the workspace root) in an
    /// editor tab. A file that is already open is focused instead. `line` is
    /// 1-based.
    pub fn open_file(
        &mut self,
        path: &Path,
        line: Option<u32>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_file_from(path, line, None, window, cx);
    }

    /// Open a search hit: the file at its line, with the match selected if
    /// the text there is still what the search found.
    fn open_hit(
        &mut self,
        path: &Path,
        line: u32,
        col: u32,
        matched: ms_search::MatchFingerprint,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Item::Editor(editor) = self.open_file_from(path, Some(line), None, window, cx) {
            editor.update(cx, |e, cx| e.select_match(line, col, matched, cx));
        }
    }

    /// `workspace::SearchAllFiles`: show the single search tab (creating it
    /// in the focused tab group if need be) with the query focused. An editor
    /// selection of one line becomes the query; otherwise the query stays.
    fn search_all_files(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let focused = self.focused(window, cx);
        if self.sidebar.read(cx).is_remote()
            && !matches!(focused, Some(Item::Editor(_) | Item::Search(_)))
        {
            window.push_notification(
                Notification::info("Project search is available for local folders"),
                cx,
            );
            return;
        }
        let seed = match &focused {
            Some(Item::Editor(e)) => e.read(cx).single_line_selection(cx),
            _ => None,
        };
        let existing = self.tabs.iter().find_map(|t| match &t.item {
            Item::Search(v) => Some((t.item.clone(), v.clone())),
            _ => None,
        });
        let (item, view) = match existing {
            Some(found) => found,
            None => {
                let target = self.tabs_target(focused.as_ref(), cx);
                let root = self.sidebar_directory.clone();
                let view = cx.new(|cx| ProjectSearchView::new(root, window, cx));
                let events = cx.subscribe_in(
                    &view,
                    window,
                    |this, search, event: &ProjectSearchEvent, window, cx| match event {
                        ProjectSearchEvent::Open {
                            path,
                            line,
                            col,
                            matched,
                        } => this.open_hit(path, *line, *col, *matched, window, cx),
                        ProjectSearchEvent::CloseRequested => {
                            this.request_close(&Item::Search(search.clone()), window, cx)
                        }
                        // The dock closed the tab itself; forget it.
                        ProjectSearchEvent::Closed => {
                            let item = Item::Search(search.clone());
                            this.tabs.retain(|t| t.item != item);
                        }
                    },
                );
                let item = Item::Search(view.clone());
                self.tabs.push(Tab {
                    item: item.clone(),
                    _events: events,
                });
                self.place(&item, target, window, cx);
                (item, view)
            }
        };
        self.focus_item(&item, window, cx);
        view.update(cx, |v, cx| v.prepare(seed, window, cx));
    }

    /// `usage::Open`: show the single AI usage tab (creating it in the focused
    /// tab group if need be), refreshing an existing one at once.
    fn open_usage(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let existing = self.tabs.iter().find_map(|t| match &t.item {
            Item::Usage(v) => Some((t.item.clone(), v.clone())),
            _ => None,
        });
        if let Some((item, view)) = existing {
            view.update(cx, |v, cx| v.refresh(true, cx));
            self.focus_item(&item, window, cx);
            return;
        }
        let focused = self.focused(window, cx);
        let target = self.tabs_target(focused.as_ref(), cx);
        let view = cx.new(|cx| UsageView::new(window, cx));
        let events = cx.subscribe_in(
            &view,
            window,
            |this, usage, event: &UsageViewEvent, window, cx| match event {
                UsageViewEvent::CloseRequested => {
                    this.request_close(&Item::Usage(usage.clone()), window, cx)
                }
                // The dock closed the tab itself; forget it.
                UsageViewEvent::Closed => {
                    let item = Item::Usage(usage.clone());
                    this.tabs.retain(|t| t.item != item);
                }
            },
        );
        let item = Item::Usage(view);
        self.tabs.push(Tab {
            item: item.clone(),
            _events: events,
        });
        self.place(&item, target, window, cx);
        self.focus_item(&item, window, cx);
    }

    /// Show the diff of `path` (relative to the repository top) on `side`.
    /// A tab with the same repository, file and side is focused instead of a new one.
    pub fn open_diff(
        &mut self,
        repo: Arc<ms_git::Repo>,
        path: PathBuf,
        side: ms_git::DiffSide,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = (repo.top().to_path_buf(), path.clone(), side);
        let existing = self
            .tabs
            .iter()
            .find(|t| matches!(&t.item, Item::Diff(v) if v.read(cx).key() == key))
            .map(|t| t.item.clone());
        if let Some(item) = existing {
            if let Item::Diff(v) = &item {
                v.update(cx, |v, cx| v.refresh(cx));
            }
            self.focus_item(&item, window, cx);
            return;
        }
        let focused = self.focused(window, cx);
        let target = self.tabs_target(focused.as_ref(), cx);
        let view = cx.new(|cx| DiffView::new(repo, path, side, window, cx));
        let events = cx.subscribe_in(
            &view,
            window,
            |this, diff, event: &DiffViewEvent, window, cx| match event {
                DiffViewEvent::HunkChanged => {
                    this.git_panel.update(cx, |p, cx| p.refresh(window, cx))
                }
                DiffViewEvent::CloseRequested => {
                    this.request_close(&Item::Diff(diff.clone()), window, cx)
                }
                // The dock closed the tab itself; forget it.
                DiffViewEvent::Closed => {
                    let item = Item::Diff(diff.clone());
                    this.tabs.retain(|t| t.item != item);
                }
            },
        );
        let item = Item::Diff(view);
        self.tabs.push(Tab {
            item: item.clone(),
            _events: events,
        });
        self.place(&item, target, window, cx);
        self.focus_item(&item, window, cx);
    }

    fn refresh_explorer_buffers(&self, cx: &mut Context<Self>) {
        let dirty = self
            .tabs
            .iter()
            .filter_map(|tab| match &tab.item {
                Item::Editor(editor) if editor.read(cx).is_dirty(cx) => {
                    Some(editor.read(cx).path().to_path_buf())
                }
                _ => None,
            })
            .collect();
        self.explorer
            .update(cx, |explorer, cx| explorer.set_dirty_paths(dirty, cx));
    }

    pub fn update_git_badges(
        &mut self,
        top: &Path,
        status: &ms_git::Status,
        cx: &mut Context<Self>,
    ) {
        self.explorer
            .update(cx, |explorer, cx| explorer.set_git_status(top, status, cx));
    }

    /// Run every open diff again (after the git status changed).
    pub fn refresh_diffs(&mut self, cx: &mut Context<Self>) {
        for tab in &self.tabs {
            if let Item::Diff(v) = &tab.item {
                v.update(cx, |v, cx| v.refresh(cx));
            }
        }
    }

    pub(crate) fn refresh_editor_annotations(&mut self, root: &Path, cx: &mut Context<Self>) {
        for tab in &self.tabs {
            if let Item::Editor(editor) = &tab.item
                && editor.read(cx).path().starts_with(root)
            {
                editor.update(cx, |editor, cx| editor.refresh_annotations(cx));
            }
        }
    }

    /// Like `open_file`, but a new tab joins the group of `origin` (the tab
    /// that was focused before a dialog took focus) instead of the focused one.
    fn open_file_from(
        &mut self,
        path: &Path,
        line: Option<u32>,
        origin: Option<Item>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Item {
        let joined = if path.is_absolute() {
            path.to_path_buf()
        } else {
            self.root.join(path)
        };
        let path = std::fs::canonicalize(&joined).unwrap_or(joined);
        self.closed_files.forget(&path);
        let existing = self
            .tabs
            .iter()
            .find(|t| matches!(&t.item, Item::Editor(e) if e.read(cx).path() == path))
            .map(|t| t.item.clone());
        let item = match existing {
            Some(item) => {
                // A tab showing a notice (a failed load, a binary file) looks
                // at the file again.
                if let Item::Editor(editor) = &item {
                    editor.update(cx, |e, cx| e.retry_if_notice(window, cx));
                }
                self.focus_item(&item, window, cx);
                item
            }
            None => {
                let focused = origin.or_else(|| self.focused(window, cx));
                let target = self.tabs_target(focused.as_ref(), cx);
                let item = self.create_editor(path, window, cx);
                self.place(&item, target, window, cx);
                item
            }
        };
        if let (Some(line), Item::Editor(editor)) = (line, &item) {
            editor.update(cx, |e, cx| e.goto_line(line, cx));
        }
        item
    }

    /// `file_finder::Toggle`: open the file picker over the workspace root.
    fn open_file_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Dialogs never stack, and an unsaved-work prompt must stay on top.
        if window.has_active_dialog(cx) {
            return;
        }
        let origin = self.focused(window, cx);
        if let Some(Item::Terminal(term)) = &origin {
            term.update(cx, |t, cx| t.refresh_shell_cwd(cx));
            self.follow_terminal_directory(term, window, cx);
        }
        if self.sidebar.read(cx).is_remote() && !matches!(origin, Some(Item::Editor(_))) {
            window.push_notification(
                Notification::info("Quick Open is available for local files"),
                cx,
            );
            return;
        }
        let root = match &origin {
            Some(Item::Editor(editor)) => editor_picker_root(
                &self.sidebar_directory,
                editor.read(cx).path(),
                std::env::home_dir().as_deref(),
            )
            .to_owned(),
            _ => self.sidebar_directory.clone(),
        };
        // A listing older than the TTL is dropped, not just skipped, so it
        // does not sit in memory until the next picker listing replaces it.
        let now = Instant::now();
        if self
            .file_cache
            .as_ref()
            .is_some_and(|(_, built)| !picker::is_fresh(*built, now))
        {
            self.file_cache = None;
        }
        let cached = self
            .file_cache
            .as_ref()
            .filter(|_| root == self.sidebar_directory)
            .map(|(files, _)| files.clone());
        let picker_root = root.clone();
        let weak = cx.weak_entity();
        let open_file: picker::OpenFile = Rc::new(move |path, window, cx| {
            let _ = weak.update(cx, |ws, cx| {
                let path = picker_root.join(path);
                ws.open_file_from(&path, None, origin.clone(), window, cx);
                ws.explorer.update(cx, |explorer, cx| {
                    explorer.reveal_picker_file(&picker_root, path, window, cx);
                });
            });
        });
        let init = PickerInit {
            root,
            cached,
            workspace: cx.weak_entity(),
            open_file,
        };
        picker::open(init, window, cx);
    }

    /// Forget the picker's file listing: files were created, renamed or
    /// trashed, so the next picker lists the folder again.
    pub fn invalidate_file_cache(&mut self) {
        self.file_cache = None;
    }

    /// `from` (a file or a folder) was renamed to `to`: every editor showing
    /// it, or a file inside it, follows.
    pub fn retarget_editors(
        &mut self,
        from: &Path,
        to: &Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let editors: Vec<_> = self
            .tabs
            .iter()
            .filter_map(|t| match &t.item {
                Item::Editor(e) => Some(e.clone()),
                _ => None,
            })
            .collect();
        for editor in editors {
            let moved = retarget_path(editor.read(cx).path(), from, to);
            if let Some(path) = moved {
                editor.update(cx, |e, cx| e.retarget(path, window, cx));
            }
        }
        let workspace = cx.weak_entity();
        cx.defer(move |cx| {
            let _ = workspace.update(cx, |this, cx| this.refresh_explorer_buffers(cx));
        });
        self.dock.update(cx, |_, cx| cx.notify());
    }

    /// True when an editor showing `path`, or a file inside it, has unsaved
    /// work (the check the close and quit prompts use).
    pub fn has_unsaved_under(&self, path: &Path, cx: &App) -> bool {
        self.tabs.iter().any(|t| match &t.item {
            Item::Editor(e) => {
                let e = e.read(cx);
                e.path().starts_with(path) && e.has_unsaved_work(cx)
            }
            _ => false,
        })
    }

    /// Remember a complete file listing for the picker.
    pub(crate) fn store_file_cache(&mut self, root: &Path, files: Arc<FileList>) {
        if root == self.sidebar_directory {
            self.file_cache = Some((files, Instant::now()));
        }
    }

    fn split(&mut self, placement: Placement, window: &mut Window, cx: &mut Context<Self>) {
        let focused = self.focused(window, cx);
        let cwd = self.new_terminal_cwd(focused.as_ref(), cx);
        let Some(node) = focused
            .as_ref()
            .and_then(|t| self.group_of(t, cx))
            .or_else(|| self.groups(cx).first().map(|g| g.node))
        else {
            return;
        };
        let item = self.open_terminal(cwd, window, cx);
        let target = InsertTarget::Split {
            node,
            placement,
            size: None,
        };
        self.place(&item, Some(target), window, cx);
    }

    fn cycle_tab(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(focused) = self.focused(window, cx) else {
            return;
        };
        let Some(group) = self
            .groups(cx)
            .into_iter()
            .find(|g| g.panels.contains(&focused))
        else {
            return;
        };
        let Some(current) = group.panels.iter().position(|p| *p == focused) else {
            return;
        };
        let next = next_index(group.panels.len(), current, forward);
        if next != current {
            let target = group.panels[next].clone();
            self.focus_item(&target, window, cx);
        }
    }

    fn focus_pane(&mut self, dir: Dir, window: &mut Window, cx: &mut Context<Self>) {
        let Some(focused) = self.focused(window, cx) else {
            return;
        };
        let panes = self.pane_rects(cx);
        let Some(from) = panes.iter().position(|(v, _)| *v == focused) else {
            return;
        };
        let rects: Vec<PaneRect> = panes.iter().map(|(_, r)| *r).collect();
        if let Some(to) = neighbour(&rects, from, dir) {
            let target = panes[to].0.clone();
            self.focus_item(&target, window, cx);
        }
    }

    /// Where focus goes when `closing` goes away: the next tab of its group
    /// (else the previous), else a neighbouring pane, else any other tab.
    fn focus_target_after(&self, closing: &Item, cx: &App) -> Option<Item> {
        let group = self
            .groups(cx)
            .into_iter()
            .find(|g| g.panels.contains(closing))?;
        let ix = group.panels.iter().position(|p| p == closing)?;
        if let Some(tab) = group
            .panels
            .get(ix + 1)
            .or(ix.checked_sub(1).and_then(|i| group.panels.get(i)))
        {
            return Some(tab.clone());
        }
        let panes = self.pane_rects(cx);
        let from = panes.iter().position(|(v, _)| v == closing)?;
        let rects: Vec<PaneRect> = panes.iter().map(|(_, r)| *r).collect();
        [Dir::Right, Dir::Down, Dir::Left, Dir::Up]
            .into_iter()
            .find_map(|d| neighbour(&rects, from, d))
            .map(|to| panes[to].0.clone())
            .or_else(|| {
                self.tabs
                    .iter()
                    .map(|t| &t.item)
                    .find(|i| *i != closing)
                    .cloned()
            })
    }

    /// Remove a tab. Dropping the last handle of a terminal hangs up its
    /// shell. Quits when no tab is left.
    fn close_item(&mut self, closing: &Item, window: &mut Window, cx: &mut Context<Self>) {
        let Some(pos) = self.tabs.iter().position(|t| t.item == *closing) else {
            return;
        };
        self.cancel_tab_switch(cx);
        let had_focus = closing.has_focus(window, cx);
        let fallback = if had_focus {
            self.focus_target_after(closing, cx)
        } else {
            None
        };
        let tab = self.tabs.remove(pos);
        if let Item::Editor(editor) = &tab.item {
            self.closed_files.remember(editor.read(cx).path());
            self.refresh_explorer_buffers(cx);
        }
        self.dock.update(cx, |dock, cx| match &tab.item {
            Item::Terminal(v) => dock.remove_panel(v.clone(), window, cx),
            Item::Editor(v) => dock.remove_panel(v.clone(), window, cx),
            Item::Search(v) => dock.remove_panel(v.clone(), window, cx),
            Item::Diff(v) => dock.remove_panel(v.clone(), window, cx),
            Item::Usage(v) => dock.remove_panel(v.clone(), window, cx),
        });
        if let Item::Search(v) = &tab.item {
            v.update(cx, |v, _| v.cancel());
        }
        let kinds: Vec<TabKind> = self.tabs.iter().map(|t| t.item.kind()).collect();
        if should_quit_when_closed(&kinds) {
            // No terminal or editor is left (a search or diff tab alone is no reason
            // to stay), so nothing can be unsaved; the quit still takes the
            // one path every quit takes.
            self.quit_requested(window, cx);
            return;
        }
        // The dock may refuse to drop its last group; never leave the center
        // empty while tabs exist.
        let center_empty = self
            .dock
            .read(cx)
            .layout(DockPlacement::Center)
            .is_none_or(|tree| tree.panels().next().is_none());
        if center_empty {
            let handle = self.tabs[0].item.panel();
            self.dock.update(cx, |dock, cx| {
                dock.add_panel_view(handle, DockPlacement::Center, None, window, cx)
            });
        }
        // The dock hands focus on by itself; this covers the cases it does not.
        // The closing tab may still be found as focused: count that as none.
        if had_focus && self.focused(window, cx).is_none_or(|f| f == *closing) {
            let target = fallback.unwrap_or_else(|| self.tabs[0].item.clone());
            self.focus_item(&target, window, cx);
        }
        if let Some(term) = closing.terminal()
            && self.sidebar_terminal == Some(term.entity_id())
            && term.read(cx).remote_explorer().is_some()
        {
            if let Some(Item::Terminal(term)) = self.focused(window, cx) {
                self.sidebar_terminal = Some(term.entity_id());
                self.follow_terminal_directory(&term, window, cx);
            } else {
                self.sidebar_terminal = None;
                self.sidebar.update(cx, |sidebar, cx| {
                    sidebar.set_remote(None, self.sidebar_shown, window, cx);
                });
            }
        }
        cx.notify();
    }

    fn close_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(item) = self.focused(window, cx) {
            self.request_close(&item, window, cx);
        }
    }

    /// Hand a navigation dialog's focus back to a dirty editor before prompting.
    fn prepare_unsaved_prompt(
        &mut self,
        dirty: &[Entity<EditorView>],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !window.has_active_dialog(cx) {
            return true;
        }
        if prompt::is_open(cx) {
            return false;
        }
        if picker::is_open(cx) {
            picker::close(window, cx, None);
        } else if palette::is_open(cx) {
            palette::close(window, cx);
        } else {
            return false;
        }

        // Kit restores the navigation dialog's original focus synchronously.
        // When it came from elsewhere, give Cancel a dirty editor to return to.
        if !dirty
            .iter()
            .any(|e| Item::Editor(e.clone()).has_focus(window, cx))
            && let Some(editor) = dirty.first()
        {
            self.focus_item(&Item::Editor(editor.clone()), window, cx);
        }
        true
    }

    /// Close a tab the user asked to close. A dirty editor asks first:
    /// Save / Don't Save / Cancel. Everything else closes at once.
    fn request_close(&mut self, item: &Item, window: &mut Window, cx: &mut Context<Self>) {
        let Item::Editor(editor) = item else {
            self.close_item(item, window, cx);
            return;
        };
        if !editor.read(cx).has_unsaved_work(cx) {
            self.close_item(item, window, cx);
            return;
        }
        if !self.prepare_unsaved_prompt(std::slice::from_ref(editor), window, cx) {
            return;
        }
        let name = editor.read(cx).display_name();
        let (weak, editor) = (cx.weak_entity(), editor.clone());
        prompt::open(
            Prompt {
                title: format!("Save changes to {name}?"),
                lines: vec!["Your changes will be lost if you don't save them.".to_string()],
                buttons: vec![
                    ("Save", Kind::Primary),
                    ("Don't Save", Kind::Danger),
                    ("Cancel", Kind::Plain),
                ],
                initial_focus: 0,
            },
            window,
            cx,
            move |choice, window, cx| {
                let _ = weak.update(cx, |this, cx| match choice {
                    Some(0) => this.save_then_close(editor, window, cx),
                    Some(1) => this.close_item(&Item::Editor(editor), window, cx),
                    _ => {}
                });
            },
        );
    }

    /// Save, and close the tab only if that worked (and, when the file had
    /// changed on disk, the user agreed to overwrite it).
    fn save_then_close(
        &mut self,
        editor: Entity<EditorView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.spawn_in(window, async move |this, cx| {
            let Ok(task) = editor.update_in(cx, |e, window, cx| e.save(window, cx)) else {
                return;
            };
            let result = task.await;
            let _ = this.update_in(cx, |this, window, cx| match result {
                SaveResult::Saved => {
                    // Typing while the save ran is unsaved work again.
                    if !editor.read(cx).has_unsaved_work(cx) {
                        this.close_item(&Item::Editor(editor.clone()), window, cx);
                    }
                }
                SaveResult::Declined => {}
                SaveResult::Failed(e) => {
                    let name = editor.read(cx).display_name();
                    window.push_notification(
                        Notification::error(format!("Couldn't save {name}: {e}")),
                        cx,
                    );
                }
            });
        })
        .detach();
    }

    fn dirty_editors(&self, cx: &App) -> Vec<Entity<EditorView>> {
        self.tabs
            .iter()
            .filter_map(|t| match &t.item {
                Item::Editor(e) if e.read(cx).has_unsaved_work(cx) => Some(e.clone()),
                _ => None,
            })
            .collect()
    }

    /// Every way out of the app asks here first (Ctrl+Q, the window's close
    /// button, the last tab closing). True means nothing is unsaved and the
    /// caller may go ahead; false means a prompt is up, or a quit is already
    /// being handled.
    fn request_quit(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let dirty = self.dirty_editors(cx);
        let busy = self.quit_saving || prompt::is_open(cx);
        match quit_decision(dirty.len(), busy) {
            QuitDecision::Quit => {
                self.remove_backups();
                true
            }
            QuitDecision::Ignore => false,
            QuitDecision::Prompt => {
                if self.prepare_unsaved_prompt(&dirty, window, cx) {
                    self.ask_unsaved_on_quit(&dirty, window, cx);
                }
                false
            }
        }
    }

    pub fn quit_requested(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.request_quit(window, cx) {
            cx.quit();
        }
    }

    fn ask_unsaved_on_quit(
        &mut self,
        dirty: &[Entity<EditorView>],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let names: Vec<String> = dirty.iter().map(|e| e.read(cx).display_name()).collect();
        let weak = cx.weak_entity();
        prompt::open(
            Prompt {
                title: "Save changes before quitting?".to_string(),
                lines: unsaved_lines(&names),
                buttons: vec![
                    ("Save All", Kind::Primary),
                    ("Discard All", Kind::Danger),
                    ("Cancel", Kind::Plain),
                ],
                initial_focus: 0,
            },
            window,
            cx,
            move |choice, window, cx| {
                let _ = weak.update(cx, |this, cx| match choice {
                    Some(0) => this.save_all_then_quit(window, cx),
                    Some(1) => {
                        this.remove_backups();
                        cx.quit()
                    }
                    _ => {}
                });
            },
        );
    }

    /// Save every dirty editor, one at a time (a file that changed on disk
    /// asks about overwriting). Quits only when all of them were saved.
    fn save_all_then_quit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let editors = self.dirty_editors(cx);
        self.quit_saving = true;
        cx.spawn_in(window, async move |this, cx| {
            let mut problem = None;
            for editor in editors {
                let Ok((name, task)) =
                    editor.update_in(cx, |e, window, cx| (e.display_name(), e.save(window, cx)))
                else {
                    continue;
                };
                match task.await {
                    SaveResult::Saved => {}
                    SaveResult::Declined => {
                        problem = Some(format!("{name} was not saved"));
                        break;
                    }
                    SaveResult::Failed(e) => {
                        problem = Some(format!("Couldn't save {name}: {e}"));
                        break;
                    }
                }
            }
            let _ = this.update_in(cx, |this, window, cx| {
                this.quit_saving = false;
                let message = match problem {
                    Some(p) => Some(format!("{p} — not quitting")),
                    // Typing while the saves ran is unsaved work again.
                    None if !this.dirty_editors(cx).is_empty() => {
                        Some("A file changed while saving — not quitting".to_string())
                    }
                    None => None,
                };
                match message {
                    Some(m) => window.push_notification(Notification::error(m), cx),
                    None => {
                        this.remove_backups();
                        cx.quit()
                    }
                }
            });
        })
        .detach();
    }

    /// Back up every unsaved buffer every `BACKUP_INTERVAL`: text is read on
    /// the UI thread, files are written on the background executor.
    fn start_backup_cycle(
        guard: Arc<RecoveryGuard>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Task<()> {
        cx.spawn_in(window, async move |this, cx| {
            let mut written = HashMap::new();
            loop {
                cx.background_executor().timer(BACKUP_INTERVAL).await;
                let Ok(texts) = this.update(cx, |this, cx| this.dirty_texts(cx)) else {
                    return;
                };
                if texts.is_empty() && written.is_empty() {
                    continue;
                }
                let store = guard.clone();
                let (next, error) = cx
                    .background_executor()
                    .spawn(async move {
                        let error = run_backup_cycle(&store, &texts, &mut written);
                        (written, error)
                    })
                    .await;
                written = next;
                if let Some(error) = error {
                    let _ = this.update_in(cx, |this, window, cx| {
                        if !this.backup_warned {
                            this.backup_warned = true;
                            window.push_notification(
                                Notification::warning(format!(
                                    "Couldn't update a recovery copy of unsaved edits: {error}"
                                )),
                                cx,
                            );
                        }
                    });
                }
            }
        })
    }

    /// `(path, text)` of every dirty buffer. Notices have no text.
    fn dirty_texts(&self, cx: &App) -> HashMap<PathBuf, SharedString> {
        self.dirty_editors(cx)
            .iter()
            .filter_map(|e| {
                let e = e.read(cx);
                Some((e.path().to_path_buf(), e.text(cx)?))
            })
            .collect()
    }

    /// Enumerate the private session after any in-flight write has finished.
    fn remove_backups(&mut self) {
        if let Some(guard) = &self.recovery {
            let _io = guard.begin_quit();
            if let Ok(entries) = guard.store.list() {
                for entry in entries {
                    let _ = guard.store.remove(&entry.original);
                }
            }
        }
    }

    /// SIGTERM/SIGHUP/SIGINT: write every unsaved buffer now and quit, without
    /// prompting and whatever a prompt or a running Save All is doing. Backups
    /// stay for the next start to report.
    pub fn quit_for_signal(&mut self, cx: &mut Context<Self>) {
        if let Some(guard) = &self.recovery {
            // Stop the backup job and wait for its in-flight file operation.
            let _io = guard.begin_quit();
            let store = &guard.store;
            let mut errors = Vec::new();
            for (path, text) in self.dirty_texts(cx) {
                if let Err(e) = store.write(&path, &text) {
                    let message = format!("Recovery copy of {}: {e}", path.display());
                    eprintln!("ms-terminal: {message}");
                    errors.push(message);
                }
            }
            if !errors.is_empty()
                && let Err(e) = store.record_failures(&errors)
            {
                eprintln!("ms-terminal: could not record recovery failures: {e}");
            }
        }
        cx.quit();
    }

    fn zoom(&mut self, delta: Option<f32>, window: &Window, cx: &mut Context<Self>) {
        let pane = match self.focused(window, cx) {
            Some(Item::Editor(_)) => FontPane::Editor,
            Some(Item::Terminal(_)) => FontPane::Terminal,
            _ => return,
        };
        cx.global_mut::<AppState>().zoom(pane, delta);
        for tab in &self.tabs {
            match (&tab.item, pane) {
                (Item::Editor(view), FontPane::Editor) => view.update(cx, |_, cx| cx.notify()),
                (Item::Terminal(view), FontPane::Terminal) => view.update(cx, |_, cx| cx.notify()),
                _ => {}
            }
        }
    }

    fn edit_theme(&mut self, duplicate: bool, window: &mut Window, cx: &mut Context<Self>) {
        let result = (|| {
            let dir = config_dir().ok_or("No config directory is available")?;
            let (path, new_name) =
                crate::app_state::editable_theme(&dir, cx.global::<AppState>(), duplicate)?;
            self.open_file(&path, None, window, cx);
            if let Some(name) = new_name {
                crate::app_state::write_setting_theme(&dir, &name).map_err(|e| e.to_string())?;
                cx.defer(move |cx| {
                    for change in [
                        ms_config::ConfigChange::Themes,
                        ms_config::ConfigChange::Settings,
                    ] {
                        let notes = crate::live_config::apply(change, &dir, cx);
                        crate::live_config::push_notes(notes, cx);
                    }
                });
            }
            Ok::<_, String>(())
        })();
        if let Err(e) = result {
            window.push_notification(Notification::error(e), cx);
        }
    }

    /// `OpenSettings` / `OpenKeymap`: create the file if missing, then open it
    /// in an editor tab.
    fn open_config_file(
        &mut self,
        name: &str,
        empty: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let error = match config_dir() {
            None => Some("No config directory is available".to_string()),
            Some(dir) => match ensure_config_file(&dir, name, empty) {
                Ok(path) => {
                    self.open_file(&path, None, window, cx);
                    None
                }
                Err(e) => Some(format!("{name}: {e}")),
            },
        };
        if let Some(message) = error {
            window.push_notification(Notification::error(message), cx);
        }
    }
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let switcher = self.render_tab_switcher(window, cx);
        let right = cx.global::<AppState>().settings.get().sidebar_position
            == ms_config::SidebarPosition::Right;
        let sidebar = resizable_panel()
            .size(self.sidebar_width)
            .size_range(px(180.)..px(560.))
            .visible(self.sidebar_shown.is_some())
            .child(self.sidebar.clone());
        let content = resizable_panel().child(self.dock.clone());
        // The resizer tracks sizes by slot. Give each ordering its own layout
        // identity and carry the sidebar's last dragged width to its new slot.
        let panels = h_resizable(("workspace", usize::from(right)))
            .children(if right {
                [content, sidebar]
            } else {
                [sidebar, content]
            })
            .on_resize(
                cx.listener(move |this, state: &Entity<ResizableState>, _, cx| {
                    if let Some(width) = state.read(cx).sizes().get(usize::from(right))
                        && *width > px(0.)
                    {
                        this.sidebar_width = *width;
                    }
                }),
            );
        let sidebar_label = if self.sidebar_shown.is_some() {
            "Hide sidebar"
        } else {
            "Show sidebar"
        };
        let weak = cx.weak_entity();
        div()
            .key_context("Workspace")
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .on_action(
                cx.listener(|_, _: &crate::actions::command_palette::Toggle, w, cx| {
                    if w.has_active_dialog(cx) {
                        palette::close(w, cx);
                    } else {
                        palette::open(Mode::Commands, w, cx);
                    }
                }),
            )
            .on_action(
                cx.listener(|this, _: &crate::actions::file_finder::Toggle, w, cx| {
                    this.open_file_picker(w, cx)
                }),
            )
            .on_action(cx.listener(
                |this, _: &crate::actions::terminal::RenameTab, window, cx| {
                    if let Some(Item::Terminal(terminal)) = this.focused(window, cx) {
                        terminal.update(cx, |t, cx| t.rename_tab(window, cx));
                    }
                },
            ))
            .on_action(cx.listener(|_, _: &crate::actions::theme::Select, w, cx| {
                palette::open(Mode::Themes, w, cx)
            }))
            .on_action(
                cx.listener(|this, _: &act::SearchAllFiles, w, cx| this.search_all_files(w, cx)),
            )
            .on_action(
                cx.listener(|this, _: &act::FocusSidebar, w, cx| this.switch_sidebar_focus(w, cx)),
            )
            .on_action(
                cx.listener(|this, _: &act::ShowPreferences, w, cx| this.show_preferences(w, cx)),
            )
            .on_action(cx.listener(|this, _: &act::CheckForUpdates, w, cx| {
                if cx.has_global::<Updater>() {
                    crate::update::check(false, cx);
                }
                this.show_updates(w, cx)
            }))
            .on_action(cx.listener(|this, _: &act::EditTheme, w, cx| this.edit_theme(false, w, cx)))
            .on_action(
                cx.listener(|this, _: &act::DuplicateTheme, w, cx| this.edit_theme(true, w, cx)),
            )
            .on_action(cx.listener(|this, _: &act::ToggleExplorer, w, cx| {
                this.toggle_sidebar(SidebarKind::Explorer, w, cx)
            }))
            .on_action(cx.listener(|this, _: &act::ToggleGitPanel, w, cx| {
                this.toggle_sidebar(SidebarKind::Git, w, cx)
            }))
            .on_action(
                cx.listener(|this, _: &crate::actions::usage::Open, w, cx| this.open_usage(w, cx)),
            )
            .on_action(cx.listener(|this, _: &crate::actions::git::Commit, w, cx| {
                this.git_action(GitAction::Commit, w, cx)
            }))
            .on_action(cx.listener(|this, _: &crate::actions::git::Fetch, w, cx| {
                this.git_action(GitAction::Fetch, w, cx)
            }))
            .on_action(cx.listener(|this, _: &crate::actions::git::Pull, w, cx| {
                this.git_action(GitAction::Pull, w, cx)
            }))
            .on_action(cx.listener(|this, _: &crate::actions::git::Push, w, cx| {
                this.git_action(GitAction::Push, w, cx)
            }))
            .on_action(
                cx.listener(|this, _: &crate::actions::git::Refresh, w, cx| {
                    this.git_action(GitAction::Refresh, w, cx)
                }),
            )
            .on_action(cx.listener(|this, _: &act::OpenFolder, w, cx| this.open_folder(w, cx)))
            .on_action(cx.listener(|this, _: &act::NewWindow, w, cx| {
                let focused = this.focused(w, cx);
                let cwd = this.new_terminal_cwd(focused.as_ref(), cx);
                if let Err(error) = crate::cli::spawn_window(&cwd) {
                    w.push_notification(
                        Notification::error(format!("Could not open a new window: {error}")),
                        cx,
                    );
                }
            }))
            .on_action(cx.listener(|this, _: &act::NewTerminal, w, cx| this.new_terminal(w, cx)))
            .on_action(cx.listener(|this, _: &act::ConnectSsh, w, cx| this.connect_ssh(w, cx)))
            .on_action(cx.listener(|this, _: &act::ReopenClosedFile, w, cx| {
                if !w.has_active_dialog(cx)
                    && let Some(path) = this.closed_files.pop()
                {
                    this.open_file(&path, None, w, cx);
                    this.explorer.update(cx, |e, cx| e.reveal_file(path, w, cx));
                }
            }))
            .on_action(cx.listener(|this, _: &act::CloseTab, w, cx| this.close_tab(w, cx)))
            .on_action(cx.listener(|this, _: &act::Quit, w, cx| this.quit_requested(w, cx)))
            .on_action(
                cx.listener(|this, _: &act::SplitRight, w, cx| this.split(Placement::Right, w, cx)),
            )
            .on_action(
                cx.listener(|this, _: &act::SplitDown, w, cx| this.split(Placement::Bottom, w, cx)),
            )
            .on_action(cx.listener(|this, _: &act::NextTab, w, cx| this.cycle_tab(true, w, cx)))
            .on_action(cx.listener(|this, _: &act::PrevTab, w, cx| this.cycle_tab(false, w, cx)))
            .on_action(
                cx.listener(|this, _: &act::FocusPaneLeft, w, cx| {
                    this.focus_pane(Dir::Left, w, cx)
                }),
            )
            .on_action(cx.listener(|this, _: &act::FocusPaneRight, w, cx| {
                this.focus_pane(Dir::Right, w, cx)
            }))
            .on_action(
                cx.listener(|this, _: &act::FocusPaneUp, w, cx| this.focus_pane(Dir::Up, w, cx)),
            )
            .on_action(
                cx.listener(|this, _: &act::FocusPaneDown, w, cx| {
                    this.focus_pane(Dir::Down, w, cx)
                }),
            )
            .on_action(cx.listener(|this, _: &act::FontLarger, w, cx| this.zoom(Some(1.0), w, cx)))
            .on_action(
                cx.listener(|this, _: &act::FontSmaller, w, cx| this.zoom(Some(-1.0), w, cx)),
            )
            .on_action(cx.listener(|this, _: &act::FontReset, w, cx| this.zoom(None, w, cx)))
            .on_action(cx.listener(|_, _: &act::ToggleAutoSave, window, cx| {
                let enabled = !cx.global::<AppState>().settings.get().editor.auto_save;
                let result = config_dir()
                    .ok_or_else(|| "No config directory is available".to_string())
                    .and_then(|dir| {
                        crate::app_state::write_auto_save(&dir, enabled).map_err(|e| e.to_string())
                    });
                let notice = match result {
                    Ok(()) => {
                        let state = cx.global_mut::<AppState>();
                        let mut next = state.settings.get().clone();
                        next.editor.auto_save = enabled;
                        state.settings.apply(Ok::<_, String>(next));
                        cx.defer(crate::editor::apply_settings_to_all);
                        Notification::info(if enabled {
                            "AutoSave enabled"
                        } else {
                            "AutoSave disabled"
                        })
                    }
                    Err(message) => Notification::error(message),
                };
                window.push_notification(notice, cx);
            }))
            .on_action(cx.listener(|this, _: &act::OpenSettings, w, cx| {
                this.open_config_file(SETTINGS_FILE, "{}", w, cx)
            }))
            .on_action(cx.listener(|this, _: &act::OpenKeymap, w, cx| {
                this.open_config_file(KEYMAP_FILE, "[]", w, cx)
            }))
            .child(
                // The kit's own close button removes the window without
                // asking `on_window_should_close`; send it down the quit path.
                TitleBar::new()
                    .on_close_window(move |_, window, cx| {
                        let _ = weak.update(cx, |this, cx| this.quit_requested(window, cx));
                    })
                    .child(
                        h_flex()
                            .relative()
                            .w_full()
                            .justify_between()
                            .gap_2()
                            .child(div().flex_1().when(!right, |this| {
                                // `occlude` keeps the title bar's drag area out
                                // of the hit test under the button: on Windows
                                // that area is the native caption, which would
                                // swallow the click.
                                this.child(
                                    div().occlude().child(
                                        gpui_kit::component::button::Button::new("toggle-sidebar")
                                            .icon(if right {
                                                gpui_kit::component::IconName::PanelRight
                                            } else {
                                                gpui_kit::component::IconName::PanelLeft
                                            })
                                            .accessibility_label(sidebar_label)
                                            .tooltip(sidebar_label)
                                            .ghost()
                                            .size(px(40.))
                                            .on_click(cx.listener(|this, _, w, cx| {
                                                this.toggle_sidebar(
                                                    this.sidebar.read(cx).kind(),
                                                    w,
                                                    cx,
                                                )
                                            })),
                                    ),
                                )
                            }))
                            .child(
                                div()
                                    .absolute()
                                    .left_0()
                                    .right_0()
                                    .flex()
                                    .justify_center()
                                    .child(crate::branding::title("MS Terminal")),
                            )
                            .child(div().flex_1().flex().justify_end().when(right, |this| {
                                this.child(
                                    div().occlude().child(
                                        gpui_kit::component::button::Button::new("toggle-sidebar")
                                            .icon(gpui_kit::component::IconName::PanelRight)
                                            .accessibility_label(sidebar_label)
                                            .tooltip(sidebar_label)
                                            .ghost()
                                            .size(px(40.))
                                            .on_click(cx.listener(|this, _, w, cx| {
                                                this.toggle_sidebar(
                                                    this.sidebar.read(cx).kind(),
                                                    w,
                                                    cx,
                                                )
                                            })),
                                    ),
                                )
                            })), /*.child(
                                     gpui_kit::component::button::Button::new("find-workspace-file")
                                         .icon(gpui_kit::component::IconName::Search)
                                         .label("Go to file")
                                         .small()
                                         .ghost()
                                         .on_click(cx.listener(|this, _, window, cx| {
                                             this.open_file_picker(window, cx)
                                         })),
                                 ),*/
                    ),
            )
            .child(div().flex_1().min_h_0().child(panels))
            .on_modifiers_changed(
                cx.listener(|this, event: &ModifiersChangedEvent, window, cx| {
                    if !event.modifiers.control {
                        this.confirm_tab_switch(window, cx);
                    }
                }),
            )
            .children(switcher)
    }
}
