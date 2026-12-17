//! The editor tab: a gpui-kit `Editor` with file bookkeeping, or a read-only
//! notice for files that cannot be edited.

use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{ContextMenuExt as _, PopupMenuItem};
use gpui_kit::component::{IconName, RopeExt as _, Sizable as _, h_flex};

use gpui_kit::assets::IconName as Glyph;
use gpui_kit::base::dock::PanelEvent;
use gpui_kit::component::input::{
    Cut, Editor, EditorState, Escape, InputEvent, Position, Redo, TabSize,
};
use gpui_kit::component::{ActiveTheme as _, WindowExt as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ms_config::EditorSettings;
use ms_files::language_for;

use super::annotations::Annotations;
use super::banner::{self, Banner};
use super::buffer::BufferMeta;
use super::conflict::ProbeGate;
use super::image_viewer::ImageViewer;
use super::lines::LineCommand;
use super::minimap::Minimap;
use super::occurrence::{OccurrenceTracker, Occurrences, next_selectable, word_range_at};
use super::preview::{self, Opened, Preview};
use super::sync::SaveState;
use super::watch::WatchHandle;
use crate::actions::editor as actions;
use crate::app_state::AppState;
use crate::file_icon;
use crate::metrics::cached_mono_family;

/// Quiet time after the last edit before the dirty flag is recomputed.
const DIRTY_DEBOUNCE: Duration = Duration::from_millis(150);

const AUTO_SAVE_DELAY: Duration = Duration::from_secs(1);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EditorViewEvent {
    DirtyChanged,
    Saved,
    RevealInExplorer,
    /// The dock removed the tab.
    Closed,
    /// The user asked to close the tab (its close button or middle click).
    /// The workspace decides whether that needs a prompt.
    CloseRequested,
}

/// Every live editor, so a settings reload can reach them.
#[derive(Default)]
struct EditorRegistry(Vec<WeakEntity<EditorView>>);

impl Global for EditorRegistry {}

pub(super) enum Body {
    Text {
        state: Entity<EditorState>,
        meta: BufferMeta,
    },
    /// A read-only message in place of the file.
    Notice(Preview),
    Image(Entity<ImageViewer>),
}

enum PendingNavigation {
    Line(u32),
    Match(u32, u32, ms_search::MatchFingerprint),
}

pub struct EditorView {
    pending_navigation: Option<PendingNavigation>,
    pub(super) path: PathBuf,
    pub(super) body: Body,
    /// Ancestor of the editor and its find bar; focus anywhere inside counts
    /// as "this editor is focused".
    root_focus: FocusHandle,
    /// Debounced copy of "buffer differs from disk", for the tab marker. Close
    /// and quit prompts use [`EditorView::is_dirty`] instead.
    pub(super) dirty: bool,
    soft_wrap: bool,
    /// Settings last applied to the editor; a reload only touches fields that
    /// differ from these, so the Alt+Z override survives unrelated changes.
    applied: EditorSettings,
    pub(super) occurrences: OccurrenceTracker,
    dirty_task: Option<Task<()>>,
    auto_save_task: Option<Task<()>>,
    annotations: Annotations,
    /// The minimap beside a text buffer; `None` for notices and images.
    minimap: Option<Entity<Minimap>>,
    _annotation_focus: Subscription,
    painted_bounds: Rc<Cell<Bounds<Pixels>>>,
    /// Subscription to the current editor state's changes.
    body_sub: Option<Subscription>,
    status_sub: Option<Subscription>,
    pub(super) banner: Option<Banner>,
    pub(super) save_state: SaveState,
    /// Ctrl+S arrived while a save was running: save once more after it.
    pub(super) resave_queued: bool,
    pub(super) waiters: Vec<smol::channel::Sender<super::sync::SaveResult>>,
    /// Decides which background disk reads may still be applied.
    pub(super) gate: ProbeGate,
    pub(super) probe_task: Option<Task<()>>,
    /// A reload the user asked for, or a retry of a notice. Kept apart from
    /// `probe_task` so watcher events don't cancel it.
    pub(super) reload_task: Option<Task<()>>,
    pub(super) watch: Option<WatchHandle>,
    pub(super) watch_task: Option<Task<()>>,
}

impl EventEmitter<EditorViewEvent> for EditorView {}
impl EventEmitter<PanelEvent> for EditorView {}

impl Focusable for EditorView {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        match &self.body {
            Body::Text { state, .. } => state.focus_handle(cx),
            Body::Notice(_) => self.root_focus.clone(),
            Body::Image(viewer) => viewer.focus_handle(cx),
        }
    }
}

impl EditorView {
    /// Load `path` (already canonical when it exists) into a new editor.
    pub fn open(path: PathBuf, window: &mut Window, cx: &mut App) -> Entity<EditorView> {
        cx.new(|cx| Self::new(path, window, cx))
    }

    fn new(path: PathBuf, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let settings = cx.global::<AppState>().settings.get().editor;
        EditorRegistry::register(cx.weak_entity(), cx);
        let root_focus = cx.focus_handle();
        let annotation_focus = cx.on_focus_in(&root_focus, window, |this, _, cx| {
            this.refresh_annotations(cx);
        });
        let mut this = Self {
            pending_navigation: None,
            path: path.clone(),
            body: Body::Notice(Preview::Message(SharedString::default())),
            root_focus,
            dirty: false,
            soft_wrap: settings.soft_wrap,
            applied: settings,
            occurrences: OccurrenceTracker::default(),
            dirty_task: None,
            auto_save_task: None,
            annotations: Annotations::default(),
            minimap: None,
            _annotation_focus: annotation_focus,
            painted_bounds: Rc::new(Cell::new(Bounds::default())),
            body_sub: None,
            status_sub: None,
            banner: None,
            save_state: SaveState::Idle,
            resave_queued: false,
            waiters: Vec::new(),
            gate: ProbeGate::default(),
            probe_task: None,
            reload_task: None,
            watch: None,
            watch_task: None,
        };
        this.install(preview::open(&path), window, cx);
        this
    }

    /// Make the tab show what a load returned: an editor, or a notice.
    pub(super) fn install(
        &mut self,
        loaded: std::io::Result<Opened>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let restore_focus = self.root_focus.contains_focused(window, cx);
        self.auto_save_task = None;
        let path = self.path.clone();
        self.banner = None;
        match loaded {
            Err(e) => self.show_notice(format!("Couldn't open {}: {e}", file_name(&path)), cx),
            Ok(Opened::Preview(preview)) => self.show_readonly(Body::Notice(preview), cx),
            Ok(Opened::Image(image)) => {
                let viewer = cx.new(|cx| ImageViewer::new(image, cx));
                self.show_readonly(Body::Image(viewer), cx);
            }
            Ok(Opened::Text {
                text,
                line_ending,
                trailing_newline,
                disk,
                hash,
            }) => {
                let settings = self.applied;
                let wrap = self.soft_wrap;
                let language = language_for(&path, text.lines().next());
                let state = cx.new(|cx| {
                    let mut state = EditorState::new(window, cx)
                        .language(language)
                        .soft_wrap(wrap)
                        .line_number(settings.line_numbers)
                        .tab_size(TabSize {
                            tab_size: settings.tab_size.into(),
                            hard_tabs: false,
                        });
                    state.set_value(text.clone(), window, cx);
                    state
                });
                self.body_sub = Some(cx.subscribe_in(
                    &state,
                    window,
                    |this, _, event: &InputEvent, window, cx| {
                        if matches!(event, InputEvent::Change) {
                            this.occurrences.reset();
                            this.schedule_dirty_check(window, cx);
                            this.schedule_auto_save(window, cx);
                            this.refresh_annotations(cx);
                        }
                    },
                ));
                self.status_sub = Some(cx.observe(&state, |_, _, cx| {
                    cx.notify();
                }));
                let meta = BufferMeta::new(path, line_ending, trailing_newline, disk, hash, &text);
                self.annotations = Annotations::new(&state, cx);
                self.minimap = Some(cx.new(|cx| Minimap::new(&state, cx)));
                self.body = Body::Text { state, meta };
                self.refresh_annotations(cx);
                self.set_dirty_flag(false, cx);
                match self.pending_navigation.take() {
                    Some(PendingNavigation::Line(line)) => self.goto_line(line, cx),
                    Some(PendingNavigation::Match(line, col, matched)) => {
                        self.goto_line(line, cx);
                        self.select_match(line, col, matched, cx);
                    }
                    None => {}
                }
            }
        }
        if restore_focus {
            window.focus(&self.focus_handle(cx), cx);
        }
        self.ensure_watch(window, cx);
        cx.notify();
    }

    /// Replace the tab's content with a read-only message.
    pub(super) fn show_notice(&mut self, message: String, cx: &mut Context<Self>) {
        self.show_readonly(Body::Notice(Preview::Message(message.into())), cx);
    }

    fn show_readonly(&mut self, body: Body, cx: &mut Context<Self>) {
        self.body = body;
        self.body_sub = None;
        self.status_sub = None;
        self.annotations = Annotations::default();
        self.minimap = None;
        self.banner = None;
        self.set_dirty_flag(false, cx);
        cx.notify();
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The file this tab shows was renamed or moved: follow it. The buffer,
    /// its undo history and its dirty state are untouched; the next save
    /// writes to `new_path`. The old watch is dropped, and a disk read of the
    /// old path that is still on its way is never applied (it would otherwise
    /// report the old name as deleted).
    pub fn retarget(&mut self, new_path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        self.path = new_path.clone();
        if self.banner == Some(Banner::Deleted) {
            self.banner = None;
        }
        self.watch = None;
        self.watch_task = None;
        self.probe_task = None;
        self.reload_task = None;
        // An answer that was already read for the old path is stale now.
        self.gate.begin_probe();
        if let Body::Text { state, meta } = &mut self.body {
            meta.path = new_path.clone();
            let first_line = state.read(cx).value();
            let language = language_for(&new_path, first_line.lines().next());
            state.update(cx, |s, cx| s.set_highlighter(language, cx));
        }
        self.refresh_annotations(cx);
        self.ensure_watch(window, cx);
        cx.emit(PanelEvent::LayoutChanged);
        cx.notify();
    }

    /// Whether the buffer differs from what was last loaded or saved,
    /// computed from the text now (not the debounced flag): the close and quit
    /// prompts must see an edit made a millisecond ago.
    pub fn is_dirty(&self, cx: &App) -> bool {
        match &self.body {
            Body::Text { state, meta } => meta.is_dirty(&state.read(cx).value()),
            Body::Notice(_) | Body::Image(_) => false,
        }
    }

    /// The buffer's current text; `None` for a notice (no buffer).
    pub fn text(&self, cx: &App) -> Option<SharedString> {
        match &self.body {
            Body::Text { state, .. } => Some(state.read(cx).value()),
            Body::Notice(_) | Body::Image(_) => None,
        }
    }

    /// Dirty, or the file was deleted on disk: closing would lose the only
    /// copy. The close and quit prompts ask on this.
    pub fn has_unsaved_work(&self, cx: &App) -> bool {
        super::banner::is_unsaved_work(self.is_dirty(cx), self.banner.as_ref())
    }

    /// True while the tab shows a read-only message in place of the file.
    pub fn is_notice(&self) -> bool {
        matches!(self.body, Body::Notice(_) | Body::Image(_))
    }

    /// File name for prompts and notifications.
    pub fn display_name(&self) -> String {
        file_name(&self.path)
    }

    /// Where the editor was last painted, in window coordinates.
    pub fn painted_bounds(&self) -> Bounds<Pixels> {
        self.painted_bounds.get()
    }

    /// True when keyboard focus is on the editor or its find bar.
    pub fn has_focus_within(&self, window: &Window, cx: &App) -> bool {
        self.root_focus.contains_focused(window, cx)
    }

    /// Move the cursor to 1-based `line`.
    pub fn goto_line(&mut self, line: u32, cx: &mut Context<Self>) {
        if let Body::Text { state, .. } = &self.body {
            let position = Position::new(line.saturating_sub(1), 0);
            state.update(cx, |s, cx| {
                let offset = s.text().position_to_offset(&position);
                s.set_selected_range(offset..offset, cx);
            });
        } else {
            self.pending_navigation = Some(PendingNavigation::Line(line));
        }
    }

    /// The selected text, if it is one non-empty line (what a search seeds
    /// its query with).
    pub fn single_line_selection(&self, cx: &App) -> Option<String> {
        match &self.body {
            Body::Text { state, .. } => {
                crate::project_search::usable_selection(&state.read(cx).selected_value())
            }
            Body::Notice(_) | Body::Image(_) => None,
        }
    }

    /// Select the match a search hit described, if the text at `line` and
    /// `col` (1-based) is still `matched`. Otherwise the selection is left
    /// alone (a `goto_line` has put the cursor on the line).
    pub fn select_match(
        &mut self,
        line: u32,
        col: u32,
        matched: ms_search::MatchFingerprint,
        cx: &mut Context<Self>,
    ) {
        if let Body::Text { state, .. } = &self.body {
            state.update(cx, |s, cx| {
                let text = s.value();
                if let Some(range) = crate::project_search::match_span(&text, line, col, matched) {
                    s.set_selected_range(range, cx);
                }
            });
        } else {
            self.pending_navigation = Some(PendingNavigation::Match(line, col, matched));
        }
    }

    /// Restart the debounce; the flag is recomputed when edits go quiet.
    fn schedule_dirty_check(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.dirty_task = Some(cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(DIRTY_DEBOUNCE).await;
            let _ = this.update(cx, |this, cx| this.refresh_dirty(cx));
        }));
    }

    pub(crate) fn refresh_annotations(&mut self, cx: &mut Context<Self>) {
        if let Body::Text { state, .. } = &self.body {
            let minimap = self.minimap.as_ref().map(|minimap| minimap.downgrade());
            self.annotations
                .refresh(state, self.path.clone(), minimap, cx);
        }
    }

    pub(super) fn schedule_auto_save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.auto_save_task = self.applied.auto_save.then(|| {
            cx.spawn_in(window, async move |this, cx| {
                loop {
                    cx.background_executor().timer(AUTO_SAVE_DELAY).await;
                    let retry = this.update_in(cx, |editor, window, cx| {
                        if editor.banner.is_some() || !editor.is_dirty(cx) {
                            return false;
                        }
                        // Let the user finish any close, reload or overwrite decision first.
                        if window.has_active_dialog(cx) || editor.save_state != SaveState::Idle {
                            return true;
                        }
                        editor.start_auto_save(window, cx);
                        false
                    });
                    if !matches!(retry, Ok(true)) {
                        break;
                    }
                }
            })
        });
    }

    /// Compare the buffer with the saved text. Emits and notifies the dock
    /// only when the value flips.
    pub(super) fn refresh_dirty(&mut self, cx: &mut Context<Self>) {
        let dirty = self.is_dirty(cx);
        self.set_dirty_flag(dirty, cx);
    }

    fn set_dirty_flag(&mut self, dirty: bool, cx: &mut Context<Self>) {
        if dirty != self.dirty {
            self.dirty = dirty;
            cx.emit(EditorViewEvent::DirtyChanged);
            cx.emit(PanelEvent::LayoutChanged);
            cx.notify();
        }
    }

    fn find(&mut self, cx: &mut Context<Self>) {
        if let Body::Text { state, .. } = &self.body {
            state.update(cx, |s, cx| s.open_search(false, cx));
        }
    }

    fn redo(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Body::Text { state, .. } = &self.body {
            state.focus_handle(cx).dispatch_action(&Redo, window, cx);
        }
    }

    fn cut(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Body::Text { state, .. } = &self.body else {
            return;
        };
        let editor = state.read(cx);
        if !editor.focus_handle(cx).is_focused(window) || editor.is_copyable() {
            window.dispatch_action(Box::new(Cut), cx);
            return;
        }
        if !editor.is_editable() {
            return;
        }
        if let Some((range, text)) = super::lines::cut_line(editor.text(), editor.cursor()) {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
            state.update(cx, |state, cx| {
                state.set_selected_range(range, cx);
                state.replace("", window, cx);
            });
            self.occurrences.reset();
        }
    }

    fn edit_lines(&mut self, command: LineCommand, window: &mut Window, cx: &mut Context<Self>) {
        let Body::Text { state, .. } = &self.body else {
            return;
        };
        if !state.focus_handle(cx).is_focused(window) {
            return;
        }
        let changed = state.update(cx, |state, cx| {
            if !state.is_editable() {
                return false;
            }
            let Some(edit) = command.edit(state.text(), state.selected_range()) else {
                return false;
            };
            let reversed = state.is_selection_reversed();
            state.set_selected_range(edit.range, cx);
            state.replace(edit.text, window, cx);
            state.set_selected_range_with_direction(edit.selection, reversed, cx);
            true
        });
        if changed {
            self.occurrences.reset();
        }
    }

    fn toggle_soft_wrap(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Body::Text { state, .. } = &self.body {
            self.soft_wrap = !self.soft_wrap;
            let wrap = self.soft_wrap;
            state.update(cx, |s, cx| s.set_soft_wrap(wrap, window, cx));
        }
    }

    /// Apply the editor settings fields that changed since last time.
    fn apply_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let next = cx.global::<AppState>().settings.get().editor;
        let prev = std::mem::replace(&mut self.applied, next);
        if next.minimap != prev.minimap {
            cx.notify();
        }
        if next.auto_save != prev.auto_save {
            self.schedule_auto_save(window, cx);
        }
        let Body::Text { state, .. } = &self.body else {
            return;
        };
        if next.soft_wrap != prev.soft_wrap {
            self.soft_wrap = next.soft_wrap;
            state.update(cx, |s, cx| s.set_soft_wrap(next.soft_wrap, window, cx));
        }
        if next.line_numbers != prev.line_numbers {
            state.update(cx, |s, cx| s.set_line_number(next.line_numbers, window, cx));
        }
        if next.tab_size != prev.tab_size {
            let tab = TabSize {
                tab_size: next.tab_size.into(),
                hard_tabs: false,
            };
            state.update(cx, |s, cx| s.set_tab_size(tab, cx));
        }
    }

    /// Ctrl+D: select the word under the cursor, or add the next occurrence
    /// of the selected text as another cursor (wrapping around). A no-op once
    /// every occurrence is selected.
    fn select_next_occurrence(&mut self, cx: &mut Context<Self>) {
        let Body::Text { state, .. } = &self.body else {
            return;
        };
        let state = state.clone();
        let tracker = &mut self.occurrences;
        let next = state.update(cx, |s, cx| {
            let text = s.value();
            let primary = s.selected_range();
            let tracked = tracker.take_valid(&primary, text.len());
            if tracked.is_none() && primary.is_empty() {
                let word = word_range_at(&text, primary.start)?;
                s.set_selected_range(word, cx);
                let primary = s.selected_range();
                return Some(Occurrences {
                    selected: vec![primary.clone()],
                    primary,
                    text_len: text.len(),
                });
            }
            let mut o = tracked.unwrap_or_else(|| Occurrences {
                selected: vec![primary.clone()],
                primary: primary.clone(),
                text_len: text.len(),
            });
            let needle = text.get(o.primary.clone())?;
            if let Some(found) = next_selectable(&text, needle, &o.selected) {
                s.add_selection(found.clone(), cx);
                o.selected.push(found);
            }
            Some(o)
        });
        tracker.set(next);
    }

    pub(crate) fn tab_title(&self) -> SharedString {
        let name = file_name(&self.path);
        if self.dirty {
            format!("{name} ●").into()
        } else {
            name.into()
        }
    }
}

impl EditorRegistry {
    fn register(view: WeakEntity<EditorView>, cx: &mut App) {
        let registry = cx.default_global::<Self>();
        registry.0.retain(|w| w.upgrade().is_some());
        registry.0.push(view);
    }
}

/// Apply the current editor settings to every open editor.
pub fn apply_settings_to_all(cx: &mut App) {
    let live: Vec<_> = cx
        .try_global::<EditorRegistry>()
        .map(|r| r.0.iter().filter_map(|w| w.upgrade()).collect())
        .unwrap_or_default();
    let Some(window) = cx.try_global::<crate::MainWindow>().map(|w| w.0) else {
        return;
    };
    for editor in live {
        let _ = window.update(cx, |_, window, cx| {
            editor.update(cx, |e, cx| e.apply_settings(window, cx));
        });
    }
}

pub(super) fn file_name(path: &Path) -> String {
    path.file_name().map_or_else(
        || path.display().to_string(),
        |n| n.to_string_lossy().into_owned(),
    )
}

impl gpui_kit::base::dock::Panel for EditorView {
    fn panel_name(&self) -> &'static str {
        "EditorView"
    }

    // Never closed by the kit (its close menu item and button honour this):
    // closing goes through the workspace, which asks about unsaved work.
    // `on_removed` would be too late to veto anything.
    fn closable(&self, _: &App) -> bool {
        false
    }

    fn on_removed(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        cx.emit(EditorViewEvent::Closed);
    }
}

fn reveal_menu_item(editor: WeakEntity<EditorView>) -> PopupMenuItem {
    PopupMenuItem::new("Reveal in File Explorer")
        .icon(Glyph::FolderOpen)
        .on_click(move |_, _, cx| {
            let _ = editor.update(cx, |_, cx| cx.emit(EditorViewEvent::RevealInExplorer));
        })
}

impl gpui_kit::component::dock::Panel for EditorView {
    fn title(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let close = div()
            // The tab must not start a drag or select itself for this click.
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                Button::new("close-editor")
                    .icon(IconName::Close)
                    .ghost()
                    .xsmall()
                    .tab_stop(false)
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(EditorViewEvent::CloseRequested))),
            );
        let editor = cx.weak_entity();
        h_flex()
            .id(("editor-path", cx.entity_id()))
            .tooltip(file_icon::path_tooltip(self.path.clone()))
            .gap_1()
            .items_center()
            .on_mouse_down(
                MouseButton::Middle,
                cx.listener(|_, _: &MouseDownEvent, _, cx| {
                    cx.emit(EditorViewEvent::CloseRequested)
                }),
            )
            .child(file_icon::file(&self.path, false, cx))
            .child(self.tab_title())
            .child(
                div()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        Button::new("reveal-editor")
                            .icon(Glyph::FolderOpen)
                            .ghost()
                            .xsmall()
                            .tab_stop(false)
                            .tooltip("Reveal in File Explorer")
                            .accessibility_label("Reveal in File Explorer")
                            .on_click(cx.listener(|_, _, _, cx| {
                                cx.emit(EditorViewEvent::RevealInExplorer)
                            })),
                    ),
            )
            .child(close)
            .context_menu(move |menu, _, _| menu.item(reveal_menu_item(editor.clone())))
    }

    fn inner_padding(&self, _: &App) -> bool {
        false
    }
}

impl Render for EditorView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let bounds = self.painted_bounds.clone();
        let root = div()
            .id("editor")
            .key_context("Editor")
            .track_focus(&self.root_focus)
            .on_action(cx.listener(|this, _: &actions::Save, w, cx| this.request_save(w, cx)))
            .on_action(cx.listener(|this, _: &actions::Find, _, cx| this.find(cx)))
            .on_action(cx.listener(|this, _: &actions::Cut, w, cx| this.cut(w, cx)))
            .on_action(cx.listener(|this, _: &actions::Redo, w, cx| this.redo(w, cx)))
            .on_action(cx.listener(|this, _: &actions::DuplicateLineUp, w, cx| {
                this.edit_lines(LineCommand::DuplicateUp, w, cx)
            }))
            .on_action(cx.listener(|this, _: &actions::DuplicateLineDown, w, cx| {
                this.edit_lines(LineCommand::DuplicateDown, w, cx)
            }))
            .on_action(cx.listener(|this, _: &actions::MoveLineUp, w, cx| {
                this.edit_lines(LineCommand::MoveUp, w, cx)
            }))
            .on_action(cx.listener(|this, _: &actions::MoveLineDown, w, cx| {
                this.edit_lines(LineCommand::MoveDown, w, cx)
            }))
            .on_action(cx.listener(|this, _: &actions::ToggleComment, w, cx| {
                if let Body::Text { state, .. } = &this.body {
                    let language = state.read(cx).language_name();
                    this.edit_lines(LineCommand::ToggleComment(language), w, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &actions::DeleteLine, w, cx| {
                this.edit_lines(LineCommand::Delete, w, cx)
            }))
            .capture_any_mouse_down(cx.listener(|this, event: &MouseDownEvent, _, _| {
                if event.button == MouseButton::Left && event.click_count >= 2 {
                    this.occurrences.reset();
                }
            }))
            // Capture runs before the kit's Escape handler collapses extra
            // cursors; propagation continues so the kit still handles it.
            .capture_action(cx.listener(|this, _: &Escape, _, _| this.occurrences.reset()))
            .on_action(
                cx.listener(|this, _: &actions::SelectNextOccurrence, _, cx| {
                    this.select_next_occurrence(cx)
                }),
            )
            .on_action(
                cx.listener(|this, _: &actions::ToggleSoftWrap, w, cx| {
                    this.toggle_soft_wrap(w, cx)
                }),
            )
            .context_menu({
                let editor = cx.entity();
                let is_preview = self.is_notice();
                let is_svg = matches!(&self.body, Body::Image(viewer) if viewer.read(cx).is_svg());
                move |menu, _, _| {
                    let menu = menu.item(reveal_menu_item(editor.downgrade())).separator();
                    if is_preview {
                        let reload = editor.clone();
                        let menu = menu.min_w(px(180.)).item(
                            PopupMenuItem::new("Reload Preview")
                                .icon(Glyph::RotateCcw)
                                .on_click(move |_, window, cx| {
                                    reload.update(cx, |this, cx| this.retry_if_notice(window, cx));
                                }),
                        );
                        return if is_svg {
                            let editor = editor.clone();
                            menu.item(
                                PopupMenuItem::new("Open SVG Source")
                                    .icon(Glyph::Code)
                                    .on_click(move |_, window, cx| {
                                        editor.update(cx, |this, cx| {
                                            let loaded = preview::open_file(this.path());
                                            this.install(loaded, window, cx);
                                            window.focus(&this.focus_handle(cx), cx);
                                        });
                                    }),
                            )
                        } else {
                            menu
                        };
                    }
                    let find_editor = editor.clone();
                    let wrap_editor = editor.clone();
                    menu.min_w(px(180.))
                        .item(PopupMenuItem::new("Find").icon(Glyph::Search).on_click(
                            move |_, _, cx| {
                                find_editor.update(cx, |this, cx| this.find(cx));
                            },
                        ))
                        .item(
                            PopupMenuItem::new("Toggle Soft Wrap")
                                .icon(Glyph::TextWrap)
                                .on_click(move |_, window, cx| {
                                    wrap_editor
                                        .update(cx, |this, cx| this.toggle_soft_wrap(window, cx));
                                }),
                        )
                }
            })
            .size_full()
            .relative()
            .bg(cx.theme().background)
            .child(
                canvas(move |b, _, _| bounds.set(b), |_, _, _, _| {})
                    .absolute()
                    .size_full(),
            );
        match &self.body {
            Body::Notice(preview) => root.child(preview.render(cx)),
            Body::Image(viewer) => root.child(viewer.clone()),
            Body::Text { state, .. } => {
                let (family, size) = {
                    let s = cx.global::<AppState>().settings.get();
                    (s.buffer_font_family.clone(), s.buffer_font_size)
                };
                let family = cached_mono_family(&family, window, cx);
                let state = state.clone();
                let banner = self.banner.clone().map(|b| banner::render(&b, cx));
                let (line, column, diagnostic_count, language, diagnostic_summary) = {
                    let editor = state.read(cx);
                    let cursor = editor.selected_range().end;
                    let position = editor.text().offset_to_position(cursor);
                    let diagnostics = editor.diagnostics().map_or(0, |items| items.len());
                    let diagnostic = editor.diagnostics().and_then(|items| {
                        items.iter().next().map(|diagnostic| {
                            let position = editor.text().offset_to_position(diagnostic.range.start);
                            (diagnostic.message.clone(), position.line + 1)
                        })
                    });
                    (
                        position.line + 1,
                        position.character + 1,
                        diagnostics,
                        language_for(&self.path, editor.value().lines().next()).to_uppercase(),
                        diagnostic,
                    )
                };
                let diagnostic_label = diagnostic_summary.as_ref().map_or_else(
                    || {
                        format!(
                            "{diagnostic_count} project diagnostic{}",
                            if diagnostic_count == 1 { "" } else { "s" }
                        )
                    },
                    |(message, _)| format!("{diagnostic_count} · {message}"),
                );
                let diagnostic_line = diagnostic_summary.map(|(_, line)| line);
                let minimap = self.applied.minimap.then(|| self.minimap.clone()).flatten();
                root.flex()
                    .flex_col()
                    .children(banner)
                    .child(
                        h_flex()
                            .flex_1()
                            .min_h_0()
                            .child(
                                div().flex_1().min_w_0().h_full().child(
                                    Editor::new(&state)
                                        .size_full()
                                        .bordered(false)
                                        .font_family(family)
                                        .text_size(px(size)),
                                ),
                            )
                            .children(minimap),
                    )
                    .child(
                        h_flex()
                            .h(px(24.))
                            .px_2()
                            .items_center()
                            .justify_between()
                            .border_t_1()
                            .border_color(cx.theme().border)
                            .bg(cx.theme().sidebar)
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child(
                                Button::new("project-diagnostics")
                                    .ghost()
                                    .xsmall()
                                    .label(diagnostic_label)
                                    .when_some(diagnostic_line, |button, line| {
                                        button.on_click(cx.listener(move |this, _, _, cx| {
                                            this.goto_line(line, cx);
                                        }))
                                    }),
                            )
                            .child(h_flex().child(language))
                            .child(format!("{line}:{column}")),
                    )
            }
        }
    }
}
