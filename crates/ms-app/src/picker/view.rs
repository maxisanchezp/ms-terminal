//! The picker dialog: a query field over a virtualised list of ranked paths.
//!
//! Listing and ranking run on the background executor. The list shows
//! `ranked` (indices into the shared `Arc<FileList>`), so a keystroke never
//! copies the file list.

use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use gpui_kit::component::list::{List, ListDelegate, ListEvent, ListItem, ListState};
use gpui_kit::component::{ActiveTheme as _, IndexPath, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ms_search::{FileList, MAX_FILES, list_files, rank_paths_cancellable};

use super::{QueryTracker, RESULT_LIMIT, empty_text, split_display, truncated_footer};
use crate::workspace::Workspace;

/// Opens `path` (relative to the workspace root) in the tab group that had
/// focus before the picker opened.
pub type OpenFile = Rc<dyn Fn(PathBuf, &mut Window, &mut App)>;

pub struct PickerInit {
    pub root: PathBuf,
    /// A fresh cached listing, if the workspace has one.
    pub cached: Option<Arc<FileList>>,
    pub workspace: WeakEntity<Workspace>,
    pub open_file: OpenFile,
}

/// The open picker, so the router can close it. Weak: the dialog owns it.
struct ActivePicker(WeakEntity<FilePicker>);

impl Global for ActivePicker {}

/// True while a picker is on screen (and not already closing).
pub fn is_open(cx: &App) -> bool {
    cx.try_global::<ActivePicker>()
        .and_then(|a| a.0.upgrade())
        .is_some_and(|p| !p.read(cx).closed)
}

/// Close the open picker (if any). `then` is a command to run once focus is
/// back where it was, e.g. to open the palette in its place.
pub fn close(window: &mut Window, cx: &mut App, then: Option<String>) {
    let Some(picker) = cx.try_global::<ActivePicker>().and_then(|a| a.0.upgrade()) else {
        return;
    };
    picker.update(cx, |p, cx| p.finish(Some(then), window, cx));
    window.close_dialog(cx);
}

/// Open the picker as a dialog. Call before the dialog takes focus.
pub fn open(init: PickerInit, window: &mut Window, cx: &mut App) {
    let prev_focus = window.focused(cx);
    let picker = cx.new(|cx| FilePicker::new(init, prev_focus, window, cx));
    cx.set_global(ActivePicker(picker.downgrade()));
    let list = picker.read(cx).list.clone();
    let initial_focus = Cell::new(true);
    window.open_dialog(cx, move |dialog, window, cx| {
        if initial_focus.replace(false) {
            list.update(cx, |list, cx| list.focus(window, cx));
        }
        dialog
            .w(px(560.))
            .margin_top(px(80.))
            .close_button(false)
            // Runs on every close the dialog handles itself (Escape,
            // backdrop); `finish` is idempotent.
            .on_close({
                let picker = picker.downgrade();
                move |_, window, cx| {
                    let _ = picker.update(cx, |p, cx| p.finish(Some(None), window, cx));
                }
            })
            .child(picker.clone())
    });
}

/// Row source for the list. Rows are indices into `files`.
struct Rows {
    root: PathBuf,
    files: Option<Arc<FileList>>,
    indexing: bool,
    query: String,
    /// A ranking has been shown at least once.
    ranked_once: bool,
    /// Indices into `files.files`, best match first.
    ranked: Vec<usize>,
    tracker: QueryTracker,
    /// Set to abandon the ranking in flight.
    cancel: Arc<AtomicBool>,
    rank_task: Task<()>,
}

impl Rows {
    fn new(root: PathBuf, files: Option<Arc<FileList>>) -> Self {
        Self {
            root,
            indexing: files.is_none(),
            files,
            query: String::new(),
            ranked_once: false,
            ranked: Vec::new(),
            tracker: QueryTracker::default(),
            cancel: Arc::new(AtomicBool::new(false)),
            rank_task: Task::ready(()),
        }
    }

    /// Re-rank for `self.query` in the background. The previous ranking is
    /// cancelled; its rows stay on screen until the new ones arrive.
    fn rank(&mut self, window: &mut Window, cx: &mut Context<ListState<Self>>) {
        self.cancel.store(true, Ordering::Relaxed);
        self.cancel = Arc::new(AtomicBool::new(false));
        let generation = self.tracker.begin();
        // Still indexing: `set_files` ranks again once the list arrives.
        let Some(files) = self.files.clone() else {
            return;
        };
        let (query, cancel) = (self.query.clone(), self.cancel.clone());
        self.rank_task = cx.spawn_in(window, async move |this, cx| {
            let ranked = cx
                .background_executor()
                .spawn(async move {
                    rank_paths_cancellable(&query, &files.files, RESULT_LIMIT, &cancel)
                })
                .await;
            let Some(ranked) = ranked else { return };
            let _ = this.update_in(cx, |state, window, cx| {
                let rows = state.delegate_mut();
                if !rows.tracker.accept(generation) {
                    return;
                }
                rows.ranked = ranked.into_iter().map(|(i, _)| i).collect();
                rows.ranked_once = true;
                let first = (!rows.ranked.is_empty()).then(IndexPath::default);
                state.set_selected_index(first, window, cx);
                state.scroll_to_item(IndexPath::default(), ScrollStrategy::Top, window, cx);
                cx.notify();
            });
        });
    }

    fn set_files(
        &mut self,
        files: Arc<FileList>,
        window: &mut Window,
        cx: &mut Context<ListState<Self>>,
    ) {
        self.files = Some(files);
        self.indexing = false;
        self.rank(window, cx);
    }

    fn path_at(&self, row: usize) -> Option<&std::path::Path> {
        let files = self.files.as_ref()?;
        files
            .files
            .get(*self.ranked.get(row)?)
            .map(PathBuf::as_path)
    }
}

impl ListDelegate for Rows {
    type Item = ListItem;

    fn perform_search(
        &mut self,
        query: &str,
        window: &mut Window,
        cx: &mut Context<ListState<Self>>,
    ) -> Task<()> {
        self.query = query.to_string();
        self.rank(window, cx);
        Task::ready(())
    }

    fn items_count(&self, _: usize, _: &App) -> usize {
        self.ranked.len()
    }

    fn render_item(
        &mut self,
        ix: IndexPath,
        _: &mut Window,
        cx: &mut Context<ListState<Self>>,
    ) -> Option<Self::Item> {
        let path = self.path_at(ix.row)?;
        let (name, dir) = split_display(path);
        let muted = cx.theme().muted_foreground;
        Some(
            ListItem::new(("file-row", ix.row)).child(
                h_flex()
                    .id(("picker-path", ix.row))
                    .tooltip(crate::file_icon::path_tooltip(self.root.join(path)))
                    .w_full()
                    .gap_2()
                    .items_baseline()
                    .overflow_hidden()
                    .child(div().flex_shrink_0().child(name))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_sm()
                            .text_color(muted)
                            .child(dir),
                    ),
            ),
        )
    }

    fn render_empty(
        &mut self,
        _: &mut Window,
        cx: &mut Context<ListState<Self>>,
    ) -> impl IntoElement {
        let count = self.files.as_ref().map_or(0, |f| f.files.len());
        h_flex()
            .size_full()
            .justify_center()
            .pt_6()
            .text_color(cx.theme().muted_foreground)
            .child(empty_text(self.indexing, self.ranked_once, count))
    }

    fn set_selected_index(
        &mut self,
        _: Option<IndexPath>,
        _: &mut Window,
        _: &mut Context<ListState<Self>>,
    ) {
    }
}

pub struct FilePicker {
    list: Entity<ListState<Rows>>,
    /// Focus before the dialog took it; restored when the picker closes.
    prev_focus: Option<FocusHandle>,
    prev_was_terminal: bool,
    /// Abandons the directory walk in flight.
    index_cancel: Arc<AtomicBool>,
    _index_task: Task<()>,
    _events: Subscription,
    open_file: OpenFile,
    /// The picker is on its way out; nothing more may happen.
    closed: bool,
}

impl FilePicker {
    fn new(
        init: PickerInit,
        prev_focus: Option<FocusHandle>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let prev_was_terminal =
            crate::input_router::TerminalRegistry::focused_within(window, cx).is_some();
        let cached = init.cached.is_some();
        let list = cx.new(|cx| {
            ListState::new(Rows::new(init.root.clone(), init.cached), window, cx).searchable(true)
        });
        let _events =
            cx.subscribe_in(
                &list,
                window,
                |this, _, event: &ListEvent, window, cx| match event {
                    ListEvent::Confirm(ix) => this.confirm(ix.row, window, cx),
                    ListEvent::Cancel => this.finish(Some(None), window, cx),
                    ListEvent::Select(_) => {}
                },
            );
        // Rank the empty query so the first rows show right away.
        list.update(cx, |state, cx| state.set_query("", window, cx));

        let index_cancel = Arc::new(AtomicBool::new(false));
        let index_task = if cached {
            Task::ready(())
        } else {
            let (root, cancel) = (init.root, index_cancel.clone());
            let workspace = init.workspace;
            cx.spawn_in(window, async move |this, cx| {
                let walk_cancel = cancel.clone();
                let walk_root = root.clone();
                let listing = cx
                    .background_executor()
                    .spawn(async move { list_files(&walk_root, &walk_cancel) })
                    .await;
                // A cancelled walk is partial: never show it, never cache it.
                if cancel.load(Ordering::Relaxed) {
                    return;
                }
                let files = Arc::new(listing);
                let _ = workspace.update(cx, |ws, _| ws.store_file_cache(&root, files.clone()));
                let _ = this.update_in(cx, |this, window, cx| {
                    this.list.update(cx, |state, cx| {
                        state.delegate_mut().set_files(files, window, cx);
                        cx.notify();
                    });
                });
            })
        };
        // However the picker goes away, stop the background work.
        cx.on_release(|this: &mut Self, cx| this.cancel_background(cx))
            .detach();
        Self {
            list,
            prev_focus,
            prev_was_terminal,
            index_cancel,
            _index_task: index_task,
            _events,
            open_file: init.open_file,
            closed: false,
        }
    }

    fn cancel_background(&self, cx: &App) {
        self.index_cancel.store(true, Ordering::Relaxed);
        self.list
            .read(cx)
            .delegate()
            .cancel
            .store(true, Ordering::Relaxed);
    }

    /// Leave the picker. `restore` is `Some(command)` to put focus back (and
    /// run `command` there), `None` to leave focus alone (a file is opening).
    /// Idempotent: the first caller decides.
    fn finish(
        &mut self,
        restore: Option<Option<String>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.closed {
            return;
        }
        self.closed = true;
        self.cancel_background(cx);
        if let Some(command) = restore {
            crate::palette::restore_focus(
                self.prev_focus.clone(),
                self.prev_was_terminal,
                command,
                window,
                cx,
            );
        }
    }

    fn confirm(&mut self, row: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.closed {
            return;
        }
        let rows = self.list.read(cx).delegate();
        // Rows of an older query are not what the user is looking at.
        if !rows.tracker.confirmable() {
            return;
        }
        let Some(path) = rows.path_at(row).map(PathBuf::from) else {
            return;
        };
        self.finish(None, window, cx);
        window.close_dialog(cx);
        let open = self.open_file.clone();
        // After the dialog has handed focus back, so the editor keeps it.
        window.defer(cx, move |window, cx| open(path, window, cx));
    }
}

impl Render for FilePicker {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let rows = self.list.read(cx).delegate();
        let truncated = rows.files.as_ref().is_some_and(|f| f.truncated);
        v_flex()
            .w_full()
            .child(
                List::new(&self.list)
                    .search_placeholder("Open file...")
                    .h(px(320.)),
            )
            .child(
                div()
                    .id("picker-root")
                    .truncate()
                    .text_sm()
                    .px_3()
                    .py_1()
                    .text_color(cx.theme().muted_foreground)
                    .tooltip(crate::file_icon::path_tooltip(rows.root.clone()))
                    .child(rows.root.display().to_string()),
            )
            .when(truncated, |this| {
                this.child(
                    div()
                        .px_3()
                        .py_1p5()
                        .border_t_1()
                        .border_color(cx.theme().border)
                        .text_sm()
                        .text_color(cx.theme().muted_foreground)
                        .child(truncated_footer(MAX_FILES)),
                )
            })
    }
}
