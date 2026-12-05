//! The explorer panel: a virtualised kit `List` over `ExplorerModel`.
//!
//! Listings run on the background executor and every directory the model
//! shows expanded is watched through the shared watcher hub. Both report back
//! over one channel that a single task drains with the window in hand, so
//! results are applied (and the list selection synchronised) in one place.
//! Every listing request carries a generation; a result that is no longer the
//! latest request for its directory is dropped.

use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};

use gpui_kit::component::list::{List, ListDelegate, ListEvent, ListItem, ListState};
use gpui_kit::component::{ActiveTheme as _, Icon, IconName, IndexPath, Sizable as _, h_flex};
use gpui_kit::*;
use ms_files::{DirEntryInfo, list_dir};

use super::{ExplorerModel, Row};
use crate::actions::explorer as act;
use crate::editor::watch::{self, WatchHandle};
use crate::workspace::Workspace;

const ROW_HEIGHT: f32 = 22.0;
const HEADER_HEIGHT: f32 = 26.0;
/// Horizontal indent per tree level.
const INDENT: f32 = 12.0;

/// What the background work tells the view.
enum Event {
    /// A directory listing finished.
    Listed {
        dir: PathBuf,
        generation: u64,
        result: io::Result<Vec<DirEntryInfo>>,
    },
    /// Something changed in a watched directory.
    Refresh(PathBuf),
    /// The model changed behind the view's back (a new root): redraw it.
    #[allow(dead_code, reason = "sent by set_root, used by Open Folder (Task 6)")]
    Sync,
}

/// A directory subscription and the task that forwards its wake-ups.
struct Watch {
    _handle: WatchHandle,
    _forward: Task<()>,
}

/// Row source: a copy of the model's rows.
#[derive(Default)]
struct Rows {
    rows: Vec<Row>,
}

impl ListDelegate for Rows {
    type Item = ListItem;

    fn items_count(&self, _: usize, _: &App) -> usize {
        self.rows.len()
    }

    fn render_item(
        &mut self,
        ix: IndexPath,
        _: &mut Window,
        cx: &mut Context<ListState<Self>>,
    ) -> Option<Self::Item> {
        let row = self.rows.get(ix.row)?;
        let theme = cx.theme();
        let colour = if row.ignored {
            theme.muted_foreground
        } else {
            theme.foreground
        };
        let chevron = row.is_dir.then_some(if row.expanded {
            IconName::ChevronDown
        } else {
            IconName::ChevronRight
        });
        let icon = match (row.is_dir, row.expanded) {
            (true, true) => IconName::FolderOpen,
            (true, false) => IconName::Folder,
            (false, _) => IconName::File,
        };
        Some(
            ListItem::new(("explorer-row", ix.row)).child(
                h_flex()
                    .w_full()
                    .h(px(ROW_HEIGHT))
                    .pl(px(INDENT * row.depth as f32))
                    .gap_1()
                    .items_center()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_color(colour)
                    .child(div().flex_shrink_0().w(px(14.)).children(
                        chevron.map(|c| Icon::new(c).xsmall().text_color(theme.muted_foreground)),
                    ))
                    .child(Icon::new(icon).xsmall().text_color(colour).flex_shrink_0())
                    .child(div().min_w_0().truncate().text_sm().child(row.name.clone())),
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

pub struct ExplorerView {
    model: ExplorerModel,
    list: Entity<ListState<Rows>>,
    workspace: WeakEntity<Workspace>,
    /// Ancestor of the list, so the sidebar sees focus anywhere inside it.
    root_focus: FocusHandle,
    events: smol::channel::Sender<Event>,
    /// The latest listing request per directory.
    generations: HashMap<PathBuf, u64>,
    next_generation: u64,
    /// Listings in flight; replacing or dropping one cancels it.
    listing_tasks: HashMap<PathBuf, Task<()>>,
    watches: HashMap<PathBuf, Watch>,
    _drain: Task<()>,
    _list_events: Subscription,
}

impl ExplorerView {
    pub fn new(
        root: PathBuf,
        workspace: WeakEntity<Workspace>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let (events, incoming) = smol::channel::unbounded();
        let list = cx.new(|cx| ListState::new(Rows::default(), window, cx));
        let list_events = cx.subscribe_in(
            &list,
            window,
            |this, _, event: &ListEvent, window, cx| match event {
                ListEvent::Confirm(ix) => this.confirm(ix.row, window, cx),
                ListEvent::Select(ix) => this.select_row(ix.row),
                ListEvent::Cancel => {}
            },
        );
        let drain = cx.spawn_in(window, async move |this, cx| {
            while let Ok(event) = incoming.recv().await {
                if this
                    .update_in(cx, |this, window, cx| this.handle(event, window, cx))
                    .is_err()
                {
                    break;
                }
            }
        });
        let mut this = Self {
            model: ExplorerModel::new(root),
            list,
            workspace,
            root_focus: cx.focus_handle(),
            events,
            generations: HashMap::new(),
            next_generation: 0,
            listing_tasks: HashMap::new(),
            watches: HashMap::new(),
            _drain: drain,
            _list_events: list_events,
        };
        this.request_missing(cx);
        this
    }

    #[allow(dead_code, reason = "used by the explorer operations in Task 6")]
    pub fn model(&self) -> &ExplorerModel {
        &self.model
    }

    /// Show another folder: forget everything about the old one.
    #[allow(dead_code, reason = "used by Open Folder (Task 6)")]
    pub fn set_root(&mut self, root: PathBuf, cx: &mut Context<Self>) {
        self.model = ExplorerModel::new(root);
        self.generations.clear();
        self.listing_tasks.clear();
        self.watches.clear();
        self.request_missing(cx);
        let _ = self.events.try_send(Event::Sync);
    }

    pub fn focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.list.update(cx, |list, cx| list.focus(window, cx));
    }

    /// List `dir` again if the explorer shows it.
    pub fn refresh_dir(&mut self, dir: &Path, cx: &mut Context<Self>) {
        if self.model.expanded_dirs().iter().any(|d| d == dir) {
            self.request_listing(dir.to_path_buf(), cx);
        }
    }

    fn handle(&mut self, event: Event, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            Event::Refresh(dir) => self.refresh_dir(&dir, cx),
            Event::Sync => self.after_change(window, cx),
            Event::Listed {
                dir,
                generation,
                result,
            } => {
                if self.generations.get(&dir) != Some(&generation) {
                    return;
                }
                self.generations.remove(&dir);
                self.listing_tasks.remove(&dir);
                match result {
                    Ok(entries) => self.model.set_listing(&dir, entries),
                    // The directory is gone: collapse it quietly.
                    Err(e) if e.kind() == io::ErrorKind::NotFound => self.forget(&dir),
                    // Unreadable. Show it empty rather than ask again forever;
                    // a dir already listed keeps its last listing.
                    Err(_) if self.model.needs_listing().contains(&dir) => {
                        self.model.set_listing(&dir, Vec::new());
                    }
                    Err(_) => return,
                }
                self.after_change(window, cx);
            }
        }
    }

    fn forget(&mut self, dir: &Path) {
        self.model.forget(dir);
        self.generations.retain(|d, _| !d.starts_with(dir));
        self.listing_tasks.retain(|d, _| !d.starts_with(dir));
    }

    /// Start a listing of `dir`, superseding one in flight.
    fn request_listing(&mut self, dir: PathBuf, cx: &mut Context<Self>) {
        self.next_generation += 1;
        let generation = self.next_generation;
        self.generations.insert(dir.clone(), generation);
        let events = self.events.clone();
        let target = dir.clone();
        let task = cx.background_executor().spawn(async move {
            let result = list_dir(&target);
            let _ = events
                .send(Event::Listed {
                    dir: target,
                    generation,
                    result,
                })
                .await;
        });
        self.listing_tasks.insert(dir, task);
    }

    /// List every expanded dir that has no listing and no request in flight.
    fn request_missing(&mut self, cx: &mut Context<Self>) {
        for dir in self.model.needs_listing() {
            if !self.listing_tasks.contains_key(&dir) {
                self.request_listing(dir, cx);
            }
        }
    }

    /// Watch exactly the dirs the model shows expanded.
    fn sync_watches(&mut self, cx: &mut Context<Self>) {
        let wanted = self.model.expanded_dirs();
        self.watches.retain(|d, _| wanted.contains(d));
        for dir in wanted {
            if self.watches.contains_key(&dir) {
                continue;
            }
            let hub = watch::hub(cx);
            // A directory that cannot be watched is still listed; it just
            // does not update by itself.
            let Ok((handle, wakes)) = hub.subscribe_dir(&dir) else {
                continue;
            };
            let events = self.events.clone();
            let target = dir.clone();
            let forward = cx.background_executor().spawn(async move {
                while wakes.recv().await.is_ok() {
                    if events.send(Event::Refresh(target.clone())).await.is_err() {
                        break;
                    }
                }
            });
            self.watches.insert(
                dir,
                Watch {
                    _handle: handle,
                    _forward: forward,
                },
            );
        }
    }

    /// Bring listings, watches and the list in line with the model.
    fn after_change(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.request_missing(cx);
        self.sync_watches(cx);
        self.sync_list(window, cx);
        cx.notify();
    }

    /// Copy the rows into the list and make its selection the model's.
    fn sync_list(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let rows = self.model.rows().to_vec();
        let selected = self.model.selected_index().map(IndexPath::new);
        self.list.update(cx, |list, cx| {
            list.delegate_mut().rows = rows;
            list.set_selected_index(selected, window, cx);
            cx.notify();
        });
    }

    fn select_row(&mut self, row: usize) {
        if let Some(r) = self.model.rows().get(row) {
            let path = r.path.clone();
            self.model.select(Some(path));
        }
    }

    /// Click or Enter: toggle a dir, open a file.
    fn confirm(&mut self, row: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(r) = self.model.rows().get(row).cloned() else {
            return;
        };
        self.model.select(Some(r.path.clone()));
        if r.is_dir {
            self.model.toggle(&r.path);
            self.after_change(window, cx);
        } else {
            let _ = self
                .workspace
                .update(cx, |ws, cx| ws.open_file(&r.path, None, window, cx));
        }
    }

    fn selected_row(&self) -> Option<Row> {
        self.model
            .selected_index()
            .and_then(|i| self.model.rows().get(i))
            .cloned()
    }

    fn expand(&mut self, _: &act::Expand, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(r) = self.selected_row()
            && r.is_dir
            && !r.expanded
        {
            self.model.expand(&r.path);
            self.after_change(window, cx);
        }
    }

    /// Collapse the selected dir; on a file or a closed dir, select the parent.
    fn collapse(&mut self, _: &act::Collapse, window: &mut Window, cx: &mut Context<Self>) {
        let Some(r) = self.selected_row() else { return };
        if r.is_dir && r.expanded {
            self.model.collapse(&r.path);
        } else if let Some(parent) = r.path.parent()
            && self.model.rows().iter().any(|x| x.path == parent)
        {
            self.model.select(Some(parent.to_path_buf()));
        } else {
            return;
        }
        self.after_change(window, cx);
    }
}

impl Render for ExplorerView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let root = self.model.root();
        let title = root.file_name().map_or_else(
            || root.display().to_string(),
            |n| n.to_string_lossy().into_owned(),
        );
        div()
            .key_context("Explorer")
            .track_focus(&self.root_focus)
            .on_action(cx.listener(Self::expand))
            .on_action(cx.listener(Self::collapse))
            .size_full()
            .flex()
            .flex_col()
            .bg(theme.background)
            .child(
                h_flex()
                    .h(px(HEADER_HEIGHT))
                    .flex_shrink_0()
                    .px_3()
                    .items_center()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.muted_foreground)
                    .child(title),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .child(List::new(&self.list).size_full()),
            )
    }
}
