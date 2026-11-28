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

use std::path::{Path, PathBuf};
use std::sync::Arc;

use gpui_kit::base::Placement;
use gpui_kit::base::dock::{DockPlacement, InsertTarget, NodeId, PaneRef, PanelId};
use gpui_kit::component::dock::{DockArea, DockLayout, DockSkin, PanelHandle};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::{ActiveTheme as _, TitleBar, WindowExt as _};
use gpui_kit::*;
use ms_config::{KEYMAP_FILE, SETTINGS_FILE, config_dir};

use crate::actions::workspace as act;
use crate::app_state::{AppState, ensure_config_file};
use crate::editor::{EditorView, EditorViewEvent};
use crate::input_router::TerminalRegistry;
use crate::palette::{self, Mode};
use crate::terminal::{TerminalView, TerminalViewEvent};
use crate::workspace_model::{Dir, PaneRect, neighbour, next_index, zoomed};

/// What a dock tab holds: a terminal or an editor.
#[derive(Clone, PartialEq)]
enum Item {
    Terminal(Entity<TerminalView>),
    Editor(Entity<EditorView>),
}

impl Item {
    fn id(&self) -> PanelId {
        match self {
            Item::Terminal(v) => PanelId::from(v.entity_id()),
            Item::Editor(v) => PanelId::from(v.entity_id()),
        }
    }

    fn focus_handle(&self, cx: &App) -> FocusHandle {
        match self {
            Item::Terminal(v) => v.focus_handle(cx),
            Item::Editor(v) => v.focus_handle(cx),
        }
    }

    fn panel(&self) -> Arc<PanelHandle> {
        match self {
            Item::Terminal(v) => Arc::new(PanelHandle::new(v.clone())),
            Item::Editor(v) => Arc::new(PanelHandle::new(v.clone())),
        }
    }

    fn painted_bounds(&self, cx: &App) -> Bounds<Pixels> {
        match self {
            Item::Terminal(v) => v.read(cx).painted_bounds(),
            Item::Editor(v) => v.read(cx).painted_bounds(),
        }
    }

    fn terminal(&self) -> Option<&Entity<TerminalView>> {
        match self {
            Item::Terminal(v) => Some(v),
            Item::Editor(_) => None,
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
    /// The process's cwd at launch; the cwd of terminals with no known one.
    root: PathBuf,
    tabs: Vec<Tab>,
}

impl Workspace {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let root = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("/"));
        let dock = cx
            .new(|cx| DockArea::new("main", Some(1), window, cx).with_renderer(DockSkin::new(cx)));
        let mut this = Self {
            dock,
            root,
            tabs: Vec::new(),
        };
        let first = this.open_terminal(this.root.clone(), window, cx);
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
                TerminalViewEvent::TitleChanged => this.dock.update(cx, |_, cx| cx.notify()),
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
            |this, editor, event: &EditorViewEvent, _, cx| match event {
                // The tab title carries the dirty marker.
                EditorViewEvent::DirtyChanged | EditorViewEvent::Saved => {
                    this.dock.update(cx, |_, cx| cx.notify())
                }
                // The dock closed the tab itself; forget it.
                EditorViewEvent::Closed => {
                    let item = Item::Editor(editor.clone());
                    this.tabs.retain(|t| t.item != item);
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
        if let Some(term) = TerminalRegistry::focused(window, cx) {
            return Some(Item::Terminal(term));
        }
        self.tabs
            .iter()
            .map(|t| &t.item)
            .find(|i| matches!(i, Item::Editor(e) if e.read(cx).has_focus_within(window, cx)))
            .cloned()
    }

    /// cwd for a new terminal: the focused one's last OSC 7 directory, else the root.
    fn new_terminal_cwd(&self, focused: Option<&Item>, cx: &App) -> PathBuf {
        focused
            .and_then(Item::terminal)
            .and_then(|t| t.read(cx).last_cwd().cloned())
            .unwrap_or_else(|| self.root.clone())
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
        let joined = if path.is_absolute() {
            path.to_path_buf()
        } else {
            self.root.join(path)
        };
        let path = std::fs::canonicalize(&joined).unwrap_or(joined);
        let existing = self
            .tabs
            .iter()
            .find(|t| matches!(&t.item, Item::Editor(e) if e.read(cx).path() == path))
            .map(|t| t.item.clone());
        let item = match existing {
            Some(item) => {
                self.focus_item(&item, window, cx);
                item
            }
            None => {
                let focused = self.focused(window, cx);
                let target = self.tabs_target(focused.as_ref(), cx);
                let item = self.create_editor(path, window, cx);
                self.place(&item, target, window, cx);
                item
            }
        };
        if let (Some(line), Item::Editor(editor)) = (line, &item) {
            editor.update(cx, |e, cx| e.goto_line(line, window, cx));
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
        let had_focus = closing.focus_handle(cx).contains_focused(window, cx);
        let fallback = if had_focus {
            self.focus_target_after(closing, cx)
        } else {
            None
        };
        let tab = self.tabs.remove(pos);
        self.dock.update(cx, |dock, cx| match &tab.item {
            Item::Terminal(v) => dock.remove_panel(v.clone(), window, cx),
            Item::Editor(v) => dock.remove_panel(v.clone(), window, cx),
        });
        if self.tabs.is_empty() {
            cx.quit();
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
        cx.notify();
    }

    fn close_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(item) = self.focused(window, cx) {
            // Task 6: ask Save / Discard / Cancel when an editor is dirty.
            self.close_item(&item, window, cx);
        }
    }

    /// Change the terminal font size (memory only) and make every terminal re-measure.
    fn set_font_size(&mut self, size: f32, cx: &mut Context<Self>) {
        if cx.global::<AppState>().settings.get().terminal_font_size == size {
            return;
        }
        cx.global_mut::<AppState>().set_terminal_font_size(size);
        for term in self.tabs.iter().filter_map(|t| t.item.terminal()) {
            term.update(cx, |_, cx| cx.notify());
        }
    }

    fn zoom(&mut self, delta: f32, cx: &mut Context<Self>) {
        let size = zoomed(
            cx.global::<AppState>().settings.get().terminal_font_size,
            delta,
        );
        self.set_font_size(size, cx);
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
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .key_context("Workspace")
            .size_full()
            .flex()
            .flex_col()
            .bg(cx.theme().background)
            .on_action(
                cx.listener(|_, _: &crate::actions::command_palette::Toggle, w, cx| {
                    if w.has_active_dialog(cx) {
                        palette::close(w, cx);
                    } else {
                        palette::open(Mode::Commands, w, cx);
                    }
                }),
            )
            .on_action(cx.listener(|_, _: &crate::actions::theme::Select, w, cx| {
                palette::open(Mode::Themes, w, cx)
            }))
            .on_action(cx.listener(|this, _: &act::NewTerminal, w, cx| this.new_terminal(w, cx)))
            .on_action(cx.listener(|this, _: &act::CloseTab, w, cx| this.close_tab(w, cx)))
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
            .on_action(cx.listener(|this, _: &act::FontLarger, _, cx| this.zoom(1.0, cx)))
            .on_action(cx.listener(|this, _: &act::FontSmaller, _, cx| this.zoom(-1.0, cx)))
            .on_action(cx.listener(|this, _: &act::FontReset, _, cx| {
                let startup = cx.global::<AppState>().startup_font_size;
                this.set_font_size(startup, cx)
            }))
            .on_action(cx.listener(|this, _: &act::OpenSettings, w, cx| {
                this.open_config_file(SETTINGS_FILE, "{}", w, cx)
            }))
            .on_action(cx.listener(|this, _: &act::OpenKeymap, w, cx| {
                this.open_config_file(KEYMAP_FILE, "[]", w, cx)
            }))
            .child(TitleBar::new().child("ms-terminal"))
            .child(div().flex_1().min_h_0().child(self.dock.clone()))
    }
}
