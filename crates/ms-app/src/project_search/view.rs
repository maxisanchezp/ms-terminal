//! The search tab: a query field, case and regex toggles, a status line and
//! a virtualised list of hits grouped by file.
//!
//! A run lists the files and searches them on a plain thread (both block).
//! Hits reach the UI in batches over a bounded channel, about every 50 ms.
//! Every run has a generation and its own cancel flag; batches of an older
//! generation are dropped.

use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use gpui_kit::base::dock::PanelEvent;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{
    IndentInline, Input, InputEvent, InputState, MoveDown, OutdentInline,
};
use gpui_kit::component::list::{List, ListDelegate, ListEvent, ListItem, ListState};
use gpui_kit::component::{
    ActiveTheme as _, Icon, IconName, IndexPath, Selectable as _, Sizable as _,
};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::*;
use ms_search::{SearchQuery, list_files, search};

use super::stream::{Batch, MAX_BATCH_HITS, Msg, drain_batch};
use super::{CaseMode, Grouped, Status, split_for_display, status_text};
use crate::app_state::AppState;
use crate::file_icon;
use crate::metrics::cached_mono_family;
use crate::picker::QueryTracker;

/// After the first message of a burst, the UI waits this long and applies
/// everything that arrived meanwhile as one update.
const FLUSH_INTERVAL: Duration = Duration::from_millis(50);
/// Messages in flight between the search thread and the UI. A full channel
/// makes the thread wait, so memory stays bounded.
const CHANNEL_CAPACITY: usize = 2048;
const ROW_HEIGHT: f32 = 26.0;
const HEADER_HEIGHT: f32 = 32.0;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProjectSearchEvent {
    /// Open a hit. `path` is resolved against the searched folder; `line` and
    /// `col` are 1-based; `matched` identifies the complete match.
    Open {
        path: PathBuf,
        line: u32,
        col: u32,
        matched: ms_search::MatchFingerprint,
    },
    /// The user asked to close the tab. It never needs a prompt.
    CloseRequested,
    /// The dock removed the tab.
    Closed,
}

/// List and search `root` on a new thread. The thread stops when `cancel` is
/// set or the receiver is dropped.
fn spawn_search(
    root: PathBuf,
    query: SearchQuery,
    cancel: Arc<AtomicBool>,
) -> smol::channel::Receiver<Msg> {
    let (tx, rx) = smol::channel::bounded(CHANNEL_CAPACITY);
    std::thread::spawn(move || {
        // Always a fresh listing: the files may have changed since the picker.
        let listing = list_files(&root, &cancel);
        if cancel.load(Ordering::Relaxed) {
            return;
        }
        // Hits go out as they are found; the UI coalesces them on a timer.
        let summary = search(&root, &listing.files, &query, &cancel, |hit| {
            tx.send_blocking(Msg::Hit(hit)).is_ok()
        });
        if cancel.load(Ordering::Relaxed) {
            return;
        }
        let _ = tx.send_blocking(Msg::Done {
            summary,
            files_truncated: listing.truncated,
        });
    });
    rx
}

/// Row source: file groups as sections, hits as rows.
struct Rows {
    root: PathBuf,
    grouped: Grouped,
    font: SharedString,
    font_size: f32,
}

impl ListDelegate for Rows {
    type Item = ListItem;

    fn sections_count(&self, _: &App) -> usize {
        self.grouped.groups().len()
    }

    fn items_count(&self, section: usize, _: &App) -> usize {
        self.grouped
            .groups()
            .get(section)
            .map_or(0, |(_, rows)| rows.len())
    }

    fn render_section_header(
        &mut self,
        section: usize,
        _: &mut Window,
        cx: &mut Context<ListState<Self>>,
    ) -> Option<impl IntoElement> {
        let (path, rows) = self.grouped.groups().get(section)?;
        let theme = cx.theme();
        let filename = path
            .file_name()
            .unwrap_or(path.as_os_str())
            .to_string_lossy()
            .into_owned();
        let directory = path.parent().filter(|path| !path.as_os_str().is_empty());
        Some(
            h_flex()
                .id(("search-path", section))
                .tooltip(file_icon::path_tooltip(self.root.join(path)))
                .w_full()
                .h(px(HEADER_HEIGHT))
                .px_4()
                .gap_2()
                .items_center()
                .overflow_hidden()
                .whitespace_nowrap()
                .bg(theme.sidebar)
                .border_b_1()
                .border_color(theme.border)
                .child(file_icon::file(path, false, cx))
                .child(
                    h_flex()
                        .flex_1()
                        .min_w_0()
                        .gap_2()
                        .items_center()
                        .child(
                            div()
                                .min_w_0()
                                .max_w(relative(1.))
                                .truncate()
                                .text_sm()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(filename),
                        )
                        .children(directory.map(|path| {
                            div()
                                .min_w_0()
                                .truncate()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(path.display().to_string())
                        })),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .px_2()
                        .py_px()
                        .rounded_sm()
                        .bg(theme.muted)
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(rows.len().to_string()),
                ),
        )
    }

    fn render_item(
        &mut self,
        ix: IndexPath,
        _: &mut Window,
        cx: &mut Context<ListState<Self>>,
    ) -> Option<Self::Item> {
        let hit = self.grouped.hit(ix.section, ix.row)?;
        let flat = *self.grouped.groups().get(ix.section)?.1.get(ix.row)?;
        let (before, matched, after) = split_for_display(&hit.line_text, &hit.match_range);
        let theme = cx.theme();
        Some(
            ListItem::new(("hit", flat)).child(
                h_flex()
                    .w_full()
                    .h(px(ROW_HEIGHT.max(self.font_size + 10.)))
                    .px_2()
                    .gap_3()
                    .items_center()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .child(
                        div()
                            .flex_shrink_0()
                            .w(px(62.))
                            .pr_2()
                            .border_r_1()
                            .border_color(theme.border)
                            .font_family(self.font.clone())
                            .text_xs()
                            .text_right()
                            .text_color(theme.muted_foreground)
                            .child(format!("{}:{}", hit.line, hit.col)),
                    )
                    .child(
                        h_flex()
                            .min_w_0()
                            .overflow_hidden()
                            .font_family(self.font.clone())
                            .text_size(px(self.font_size))
                            .child(before)
                            .children((!matched.is_empty()).then(|| {
                                div()
                                    .rounded_sm()
                                    .bg(theme.primary.opacity(0.20))
                                    .text_color(theme.foreground)
                                    .child(matched)
                            }))
                            .child(after),
                    ),
            ),
        )
    }

    fn render_empty(
        &mut self,
        _: &mut Window,
        _: &mut Context<ListState<Self>>,
    ) -> impl IntoElement {
        div()
    }

    fn set_selected_index(
        &mut self,
        _: Option<IndexPath>,
        _: &mut Window,
        _: &mut Context<ListState<Self>>,
    ) {
    }
}

pub struct ProjectSearchView {
    root: PathBuf,
    query: Entity<InputState>,
    list: Entity<ListState<Rows>>,
    /// Ancestor of the query and the list: focus anywhere inside counts as
    /// "this tab is focused".
    root_focus: FocusHandle,
    case: CaseMode,
    regex: bool,
    status: Status,
    /// The text of the last run, for re-running after a toggle.
    last_query: Option<String>,
    generation: QueryTracker,
    cancel: Arc<AtomicBool>,
    task: Task<()>,
    painted_bounds: Rc<Cell<Bounds<Pixels>>>,
    /// The buffer font as configured, and what it resolved to.
    font: Option<(String, SharedString)>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<ProjectSearchEvent> for ProjectSearchView {}
impl EventEmitter<PanelEvent> for ProjectSearchView {}

impl Focusable for ProjectSearchView {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.query.focus_handle(cx)
    }
}

impl ProjectSearchView {
    pub fn new(root: PathBuf, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let query = cx.new(|cx| InputState::new(window, cx).placeholder("Search in files"));
        let settings = cx.global::<AppState>().settings.get();
        let rows = Rows {
            root: root.clone(),
            grouped: Grouped::default(),
            font: SharedString::default(),
            font_size: settings.buffer_font_size,
        };
        let list = cx.new(|cx| ListState::new(rows, window, cx));
        let subscriptions = vec![
            cx.subscribe_in(
                &query,
                window,
                |this, state, event: &InputEvent, window, cx| {
                    if let InputEvent::PressEnter { .. } = event {
                        let text = state.read(cx).value().to_string();
                        this.run(text, window, cx);
                    }
                },
            ),
            cx.subscribe_in(
                &list,
                window,
                |this, _, event: &ListEvent, window, cx| match event {
                    ListEvent::Confirm(ix) => this.open_hit(*ix, cx),
                    ListEvent::Cancel => this.focus_query(window, cx),
                    ListEvent::Select(_) => {}
                },
            ),
        ];
        // However the tab goes away, stop the thread.
        cx.on_release(|this: &mut Self, _| this.cancel.store(true, Ordering::Relaxed))
            .detach();
        Self {
            root,
            query,
            list,
            root_focus: cx.focus_handle(),
            case: CaseMode::default(),
            regex: false,
            status: Status::Idle,
            last_query: None,
            generation: QueryTracker::default(),
            cancel: Arc::new(AtomicBool::new(false)),
            task: Task::ready(()),
            painted_bounds: Rc::new(Cell::new(Bounds::default())),
            font: None,
            _subscriptions: subscriptions,
        }
    }

    pub fn set_root(
        &mut self,
        root: &std::path::Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.root != root {
            self.root = root.to_owned();
            self.list
                .update(cx, |list, _| list.delegate_mut().root = root.to_owned());
            if let Some(text) = self.last_query.clone() {
                self.run(text, window, cx);
            }
        }
    }

    /// Stop the search in flight, if any.
    pub fn cancel(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
        self.task = Task::ready(());
    }

    pub fn painted_bounds(&self) -> Bounds<Pixels> {
        self.painted_bounds.get()
    }

    /// True when keyboard focus is on the query or the results.
    pub fn has_focus_within(&self, window: &Window, cx: &App) -> bool {
        self.root_focus.contains_focused(window, cx)
    }

    /// Focus the query with its text selected. `seed` replaces the text
    /// first (the editor selection Ctrl+Shift+F was pressed over).
    pub fn prepare(&mut self, seed: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        self.query.update(cx, |q, cx| {
            if let Some(text) = seed {
                q.set_value(text, window, cx);
            }
            q.focus(window, cx);
            let end = q.value().len();
            q.set_selected_range(0..end, cx);
        });
    }

    fn focus_query(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.query.update(cx, |q, cx| q.focus(window, cx));
    }

    /// Move to the results, selecting the first hit if none is selected.
    fn focus_results(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.list.update(cx, |list, cx| {
            // Nothing to move to: stay in the query.
            if list.delegate().grouped.hit(0, 0).is_none() {
                return;
            }
            if list.selected_index().is_none() {
                list.set_selected_index(Some(IndexPath::default()), window, cx);
            }
            list.focus(window, cx);
        });
    }

    /// Start a search for `text`, replacing the one in flight.
    fn run(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>) {
        self.cancel.store(true, Ordering::Relaxed);
        self.cancel = Arc::new(AtomicBool::new(false));
        let generation = self.generation.begin();
        self.list.update(cx, |list, cx| {
            list.set_selected_index(None, window, cx);
            list.delegate_mut().grouped.clear();
            list.scroll_to_item(IndexPath::default(), ScrollStrategy::Top, window, cx);
            cx.notify();
        });
        if text.is_empty() {
            self.last_query = None;
            self.status = Status::Idle;
            self.task = Task::ready(());
            cx.notify();
            return;
        }
        self.last_query = Some(text.clone());
        self.status = Status::Running;
        let query = SearchQuery {
            text,
            case_sensitive: self.case.case_sensitive(),
            regex: self.regex,
        };
        let rx = spawn_search(self.root.clone(), query, self.cancel.clone());
        self.task = cx.spawn(async move |this, cx| {
            loop {
                let Ok(first) = rx.recv().await else {
                    // The thread ended without a summary (it panicked).
                    let _ = this.update(cx, |this, cx| this.stopped(generation, cx));
                    break;
                };
                if matches!(first, Msg::Hit(_)) {
                    cx.background_executor().timer(FLUSH_INTERVAL).await;
                }
                let batch = drain_batch(first, &rx, MAX_BATCH_HITS);
                let alive = this
                    .update(cx, |this, cx| this.receive(generation, batch, cx))
                    .unwrap_or(false);
                if !alive {
                    break;
                }
            }
        });
        cx.notify();
    }

    /// The search of run `generation` ended without a summary.
    fn stopped(&mut self, generation: u64, cx: &mut Context<Self>) {
        if self.generation.accept(generation) {
            self.status = Status::Failed("Search stopped unexpectedly".to_string());
            cx.notify();
        }
    }

    /// Apply one batch of run `generation`. False if the run is over.
    fn receive(&mut self, generation: u64, batch: Batch, cx: &mut Context<Self>) -> bool {
        if !self.generation.accept(generation) {
            return false;
        }
        if !batch.hits.is_empty() {
            self.list.update(cx, |list, cx| {
                list.delegate_mut().grouped.extend(batch.hits);
                cx.notify();
            });
        }
        let finished = match batch.done {
            Some((summary, files_truncated)) => {
                let files = self.list.read(cx).delegate().grouped.groups().len();
                self.status = match summary.error {
                    Some(message) => Status::Failed(message),
                    None => Status::Done {
                        hits: summary.hits,
                        files,
                        truncated: summary.truncated || files_truncated,
                    },
                };
                true
            }
            None if batch.closed => {
                self.status = Status::Failed("Search stopped unexpectedly".to_string());
                true
            }
            None => false,
        };
        cx.notify();
        !finished
    }

    /// A toggle changed: search the query field's current text under the new mode.
    fn rerun(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let field = self.query.read(cx).value().to_string();
        if let Some(text) = rerun_text(&field, self.last_query.as_deref()) {
            self.run(text, window, cx);
        }
    }

    fn open_hit(&mut self, ix: IndexPath, cx: &mut Context<Self>) {
        let Some(hit) = self
            .list
            .read(cx)
            .delegate()
            .grouped
            .hit(ix.section, ix.row)
        else {
            return;
        };
        let event = ProjectSearchEvent::Open {
            path: self.root.join(&hit.path),
            line: hit.line,
            col: hit.col,
            matched: hit.matched,
        };
        cx.emit(event);
    }
}

impl gpui_kit::base::dock::Panel for ProjectSearchView {
    fn panel_name(&self) -> &'static str {
        "ProjectSearchView"
    }

    // Closing goes through the workspace, which also stops the search.
    fn closable(&self, _: &App) -> bool {
        false
    }

    fn on_removed(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        cx.emit(ProjectSearchEvent::Closed);
    }
}

impl gpui_kit::component::dock::Panel for ProjectSearchView {
    fn title(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let close = div()
            // The tab must not start a drag or select itself for this click.
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                Button::new("close-search")
                    .icon(IconName::Close)
                    .ghost()
                    .xsmall()
                    .tab_stop(false)
                    .on_click(
                        cx.listener(|_, _, _, cx| cx.emit(ProjectSearchEvent::CloseRequested)),
                    ),
            );
        h_flex()
            .gap_1()
            .items_center()
            .on_mouse_down(
                MouseButton::Middle,
                cx.listener(|_, _: &MouseDownEvent, _, cx| {
                    cx.emit(ProjectSearchEvent::CloseRequested)
                }),
            )
            .child("Search")
            .child(close)
    }

    fn inner_padding(&self, _: &App) -> bool {
        false
    }
}

impl Render for ProjectSearchView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Same font resolution as the editor, redone only when the setting changes.
        let (requested, size) = {
            let s = cx.global::<AppState>().settings.get();
            (s.buffer_font_family.clone(), s.buffer_font_size)
        };
        if self.font.as_ref().is_none_or(|(r, _)| *r != requested) {
            let family = cached_mono_family(&requested, window, cx);
            self.font = Some((requested, family));
        }
        if let Some((_, family)) = &self.font {
            let family = family.clone();
            self.list.update(cx, |list, _| {
                let rows = list.delegate_mut();
                rows.font = family;
                rows.font_size = size;
            });
        }

        let bounds = self.painted_bounds.clone();
        let theme = cx.theme();
        let status_colour = match self.status {
            Status::Failed(_) => theme.danger,
            _ => theme.muted_foreground,
        };
        let border = theme.border;
        let case = self.case;
        let toolbar = h_flex()
            .w_full()
            .gap_2()
            .px_4()
            .py_2()
            .items_center()
            .bg(theme.sidebar)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(Input::new(&self.query).prefix(Icon::new(IconName::Search).small())),
            )
            .child(
                h_flex()
                    .items_center()
                    .gap_1()
                    .p_1()
                    .rounded_md()
                    .border_1()
                    .border_color(border)
                    .child(
                        Button::new("case")
                            .label(case.label())
                            .ghost()
                            .xsmall()
                            .selected(case != CaseMode::Smart)
                            .accessibility_label(case.tooltip())
                            .tooltip(case.tooltip())
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.case = this.case.next();
                                this.rerun(window, cx);
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("regex")
                            .label(".*")
                            .ghost()
                            .xsmall()
                            .selected(self.regex)
                            .accessibility_label("Use regular expressions")
                            .tooltip(if self.regex {
                                "Regular expression: on"
                            } else {
                                "Regular expression: off"
                            })
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.regex = !this.regex;
                                this.rerun(window, cx);
                                cx.notify();
                            })),
                    ),
            )
            .child(
                Button::new("run-search")
                    .label("Search")
                    .primary()
                    .small()
                    .on_click(cx.listener(|this, _, window, cx| {
                        let query = this.query.read(cx).value().to_string();
                        this.run(query, window, cx);
                    })),
            );
        let root_name = self
            .root
            .file_name()
            .unwrap_or(self.root.as_os_str())
            .to_string_lossy()
            .into_owned();
        let status = h_flex()
            .px_4()
            .py_1()
            .min_h(px(30.))
            .gap_3()
            .items_center()
            .border_b_1()
            .border_color(border)
            .text_xs()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(status_colour)
                    .child(status_text(&self.status)),
            )
            .child(
                h_flex()
                    .gap_1()
                    .min_w_0()
                    .max_w(relative(0.45))
                    .items_center()
                    .text_color(theme.muted_foreground)
                    .child(Icon::new(IconName::FolderOpen).xsmall().flex_shrink_0())
                    .child(div().min_w_0().truncate().child(root_name)),
            );
        let empty_hint = match self.status {
            Status::Idle => Some("Enter a query to search the current folder."),
            Status::Done { hits: 0, .. } => {
                Some("Try a different query or change the search options.")
            }
            _ => None,
        };

        v_flex()
            .id("project-search")
            .key_context("ProjectSearch")
            .track_focus(&self.root_focus)
            // From the query, Down and Tab go to the results. Captured, so
            // they run before the input's own handlers.
            .capture_action(cx.listener(|this, _: &MoveDown, window, cx| {
                if this.query.focus_handle(cx).is_focused(window) {
                    this.focus_results(window, cx);
                    cx.stop_propagation();
                }
            }))
            .capture_action(cx.listener(|this, _: &IndentInline, window, cx| {
                if this.query.focus_handle(cx).is_focused(window) {
                    this.focus_results(window, cx);
                    cx.stop_propagation();
                }
            }))
            // Shift+Tab reaches the toggle buttons, which follow the query.
            .capture_action(cx.listener(|this, _: &OutdentInline, window, cx| {
                if this.query.focus_handle(cx).is_focused(window) {
                    window.focus_next(cx);
                    cx.stop_propagation();
                }
            }))
            .size_full()
            .relative()
            .bg(theme.background)
            .child(
                canvas(move |b, _, _| bounds.set(b), |_, _, _, _| {})
                    .absolute()
                    .size_full(),
            )
            .child(toolbar)
            .child(status)
            .children(empty_hint.map(|hint| {
                h_flex()
                    .px_4()
                    .py_5()
                    .gap_2()
                    .items_center()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child(Icon::new(IconName::Search).small().flex_shrink_0())
                    .child(hint)
            }))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .child(List::new(&self.list).size_full()),
            )
    }
}

/// What a toggle re-runs: the field as it is now, so edits that were never
/// submitted count. An empty field has nothing to search. `_last` is the
/// previously submitted query, deliberately not used.
fn rerun_text(field: &str, _last: Option<&str>) -> Option<String> {
    (!field.is_empty()).then(|| field.to_string())
}

#[cfg(test)]
mod tests {
    use std::prelude::v1::test;

    use super::rerun_text;

    #[test]
    fn toggle_reruns_current_text() {
        assert_eq!(
            rerun_text("edited", Some("submitted")),
            Some("edited".to_string())
        );
        assert_eq!(rerun_text("edited", None), Some("edited".to_string()));
    }

    #[test]
    fn toggle_with_empty_field_does_nothing() {
        assert_eq!(rerun_text("", Some("submitted")), None);
        assert_eq!(rerun_text("", None), None);
    }
}
