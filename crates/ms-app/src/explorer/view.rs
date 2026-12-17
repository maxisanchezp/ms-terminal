//! The explorer panel: a virtualised kit `List` over `ExplorerModel`.
//!
//! Listings run on the background executor and every directory the model
//! shows expanded is watched through the shared watcher hub. Both report back
//! over one channel that a single task drains with the window in hand, so
//! results are applied (and the list selection synchronised) in one place.
//! Every listing request carries a generation; a result that is no longer the
//! latest request for its directory is dropped.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::io;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::assets::IconName as Glyph;
use gpui_kit::component::button::{Button, ButtonCustomVariant, ButtonVariants as _};
use gpui_kit::component::list::{List, ListDelegate, ListEvent, ListItem, ListState};
use gpui_kit::component::menu::{ContextMenuExt as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::{
    ActiveTheme as _, Icon, IconName, IndexPath, Sizable as _, WindowExt as _, h_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ms_files::{
    DirEntryInfo, TrashDir, TrashError, create_dir, create_file, list_dir, move_to_trash,
    rename_no_replace, transfer_to,
};

use ms_git::{Change, Status};

use super::clipboard::{self, Files};
use super::{Applied, ExplorerModel, Row};
use crate::actions::explorer as act;
use crate::editor::prompt::{self, Kind, Prompt};
use crate::editor::watch::{self, WatchHandle};
use crate::file_icon;
use crate::name_prompt::{self, NamePrompt};
use crate::workspace::Workspace;

const ROW_HEIGHT: f32 = 22.0;
const HEADER_HEIGHT: f32 = 38.0;
/// Horizontal indent per tree level.
const INDENT: f32 = 12.0;

#[derive(Default)]
struct SelectionGeometry {
    viewport: Bounds<Pixels>,
    rows: Vec<(PathBuf, Bounds<Pixels>)>,
}

#[derive(Clone, Copy)]
struct Marquee {
    origin: Point<Pixels>,
    cursor: Point<Pixels>,
}

impl Marquee {
    fn bounds(self) -> Bounds<Pixels> {
        Bounds::from_corners(
            point(
                self.origin.x.min(self.cursor.x),
                self.origin.y.min(self.cursor.y),
            ),
            point(
                self.origin.x.max(self.cursor.x),
                self.origin.y.max(self.cursor.y),
            ),
        )
    }
}

struct FileDrag {
    entries: Arc<[(PathBuf, bool)]>,
    name: SharedString,
}

struct DragLabel(SharedString);

impl Render for DragLabel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .rounded_md()
            .bg(cx.theme().sidebar)
            .text_color(cx.theme().foreground)
            .text_sm()
            .px_2()
            .py_1()
            .child(self.0.clone())
    }
}

fn drop_target(
    element: Stateful<Div>,
    view: WeakEntity<ExplorerView>,
    directory: PathBuf,
) -> Stateful<Div> {
    let external_view = view.clone();
    let external_directory = directory.clone();
    element
        .drag_over::<FileDrag>(|style, _, _, cx| style.bg(cx.theme().selection))
        .drag_over::<ExternalPaths>(|style, _, _, cx| style.bg(cx.theme().selection))
        .on_drop(move |drag: &FileDrag, window, cx| {
            cx.stop_propagation();
            let moving = !window.modifiers().control;
            let _ = view.update(cx, |this, cx| {
                this.drop_files(
                    drag.entries.iter().map(|(path, _)| path.clone()).collect(),
                    directory.clone(),
                    moving,
                    window,
                    cx,
                );
            });
        })
        .on_drop(move |drag: &ExternalPaths, window, cx| {
            cx.stop_propagation();
            let moving = window.modifiers().shift;
            let _ = external_view.update(cx, |this, cx| {
                this.drop_files(
                    drag.paths().to_vec(),
                    external_directory.clone(),
                    moving,
                    window,
                    cx,
                );
            });
        })
}

type ExplorerCommand = fn(&mut ExplorerView, &mut Window, &mut Context<ExplorerView>);

/// What a plain click (no Shift, Ctrl or Cmd) does to a row besides selecting it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RowClick {
    Nothing,
    /// Open a collapsed folder or close an expanded one.
    Toggle,
    /// Open a file in the editor.
    Open,
}

/// A single click toggles a folder. The second click of a double-click is
/// ignored, so a double-click does not toggle it back. Files open on
/// double-click.
fn plain_click_action(is_dir: bool, click_count: usize) -> RowClick {
    match (is_dir, click_count) {
        (true, 1) => RowClick::Toggle,
        (false, 2) => RowClick::Open,
        _ => RowClick::Nothing,
    }
}

fn explorer_menu(
    menu: PopupMenu,
    view: &WeakEntity<ExplorerView>,
    directory: PathBuf,
    entry: Option<PathBuf>,
    reveal_entry: Option<PathBuf>,
) -> PopupMenu {
    let menu = menu.min_w(px(190.));
    let invoke =
        |label, icon, action: fn(&mut ExplorerView, &mut Window, &mut Context<ExplorerView>)| {
            let view = view.clone();
            PopupMenuItem::new(label)
                .icon(icon)
                .on_click(move |_, window, cx| {
                    let _ = view.update(cx, |this, cx| action(this, window, cx));
                })
        };
    let mut menu = menu;
    for (label, icon, kind) in [
        ("New File", Glyph::FilePlus, NewKind::File),
        ("New Folder", Glyph::FolderPlus, NewKind::Folder),
    ] {
        let (view, directory) = (view.clone(), directory.clone());
        menu = menu.item(
            PopupMenuItem::new(label)
                .icon(icon)
                .on_click(move |_, window, cx| {
                    let _ = view.update(cx, |this, cx| {
                        this.start_new_in(kind, directory.clone(), window, cx)
                    });
                }),
        );
    }
    menu = menu.separator();
    for (label, icon, moving) in [("Copy", Glyph::Copy, false), ("Cut", Glyph::Scissors, true)] {
        let (view, entry) = (view.clone(), entry.clone());
        menu = menu.item(
            PopupMenuItem::new(label)
                .icon(icon)
                .disabled(entry.is_none())
                .on_click(move |_, window, cx| {
                    if let Some(entry) = &entry {
                        let _ =
                            view.update(cx, |this, cx| this.copy_file(entry, moving, window, cx));
                    }
                }),
        );
    }
    for (label, moving) in [("Paste", false), ("Paste and Move", true)] {
        let (view, directory) = (view.clone(), directory.clone());
        menu = menu.item(
            PopupMenuItem::new(label)
                .icon(Glyph::ClipboardPaste)
                .on_click(move |_, window, cx| {
                    let _ = view.update(cx, |this, cx| {
                        this.paste_path(directory.clone(), moving, window, cx)
                    });
                }),
        );
    }
    if let Some(entry) = entry {
        menu = menu.separator();
        for (label, icon, action) in [
            (
                "Rename",
                Glyph::Pencil,
                ExplorerView::start_rename as ExplorerCommand,
            ),
            ("Move to Trash", Glyph::Trash, ExplorerView::start_trash),
        ] {
            let (entry, view) = (entry.clone(), view.clone());
            menu = menu.item(PopupMenuItem::new(label).icon(icon).on_click(
                move |_, window, cx| {
                    let _ = view.update(cx, |this, cx| {
                        if label == "Rename" || !this.selected.contains(&entry) {
                            this.select_path(entry.clone(), window, cx);
                        }
                        action(this, window, cx);
                    });
                },
            ));
        }
    }
    menu.separator()
        .item(
            PopupMenuItem::new("Reveal in File Explorer")
                .icon(Glyph::FolderOpen)
                .on_click(move |_, _, cx| {
                    if let Some(path) = &reveal_entry {
                        cx.reveal_path(path);
                    } else {
                        cx.open_with_system(&directory);
                    }
                }),
        )
        .separator()
        .item(invoke(
            "Toggle hidden files",
            Glyph::Eye,
            ExplorerView::toggle_hidden_persist,
        ))
        .separator()
        .item(invoke(
            "Move sidebar to left",
            Glyph::PanelLeft,
            |this, _, cx| {
                let _ = this.workspace.update(cx, |ws, cx| {
                    ws.set_sidebar_position(ms_config::SidebarPosition::Left, cx)
                });
            },
        ))
        .item(invoke(
            "Move sidebar to right",
            Glyph::PanelRight,
            |this, _, cx| {
                let _ = this.workspace.update(cx, |ws, cx| {
                    ws.set_sidebar_position(ms_config::SidebarPosition::Right, cx)
                });
            },
        ))
}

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
    Sync,
}

/// A directory subscription and the task that forwards its wake-ups.
struct Watch {
    _handle: WatchHandle,
    _forward: Task<()>,
}

/// What a New File / New Folder dialog creates.
#[derive(Clone, Copy, PartialEq, Eq)]
enum NewKind {
    File,
    Folder,
}

/// Row source: a copy of the model's rows.
struct Rows {
    rows: Vec<Row>,
    selected: HashSet<PathBuf>,
    drag_selection: Arc<[(PathBuf, bool)]>,
    selection_geometry: Rc<RefCell<SelectionGeometry>>,
    git: HashMap<PathBuf, Change>,
    untracked_dirs: HashSet<PathBuf>,
    dirty: HashSet<PathBuf>,
    repo_top: Option<PathBuf>,
    /// The view the right-click menu acts on.
    view: WeakEntity<ExplorerView>,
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
        let change = self
            .git
            .get(&row.path)
            .copied()
            .or_else(|| {
                (!row.ignored
                    && row
                        .path
                        .ancestors()
                        .any(|path| self.untracked_dirs.contains(path)))
                .then_some(Change::Added)
            })
            .or_else(|| {
                (self
                    .repo_top
                    .as_ref()
                    .is_some_and(|top| row.path.starts_with(top))
                    && !row.ignored
                    && self.dirty.contains(&row.path))
                .then_some(Change::Modified)
            });
        let icon = if row.is_dir {
            file_icon::folder(&row.path, row.expanded, row.ignored, cx)
        } else {
            file_icon::file(&row.path, row.ignored, cx)
        };
        let path = row.path.clone();
        let paste_target = if row.is_dir {
            path.clone()
        } else {
            path.parent().unwrap_or(&path).to_path_buf()
        };
        let view = self.view.clone();
        let toggle_view = view.clone();
        let toggle_path = path.clone();
        let is_directory = row.is_dir;
        let icon_control = if is_directory {
            let label = if row.expanded {
                "Collapse folder"
            } else {
                "Expand folder"
            };
            Button::new(("explorer-disclosure", ix.row))
                .child(icon)
                .custom(ButtonCustomVariant::new(cx))
                .xsmall()
                .size(px(22.))
                .p_0()
                .tab_stop(false)
                .accessibility_label(label)
                .tooltip(label)
                .on_click(move |_, window, cx| {
                    cx.stop_propagation();
                    let _ = toggle_view.update(cx, |this, cx| {
                        this.select_only(toggle_path.clone());
                        this.model.toggle(&toggle_path);
                        this.after_change(window, cx);
                        this.focus(window, cx);
                    });
                })
                .into_any_element()
        } else {
            icon.into_any_element()
        };
        let click_view = view.clone();
        let click_path = path.clone();
        let selected = self.selected.contains(&path);
        let range_view = view.clone();
        let geometry = self.selection_geometry.clone();
        let measured_path = path.clone();
        let gutter_view = view.clone();
        let entries = if selected {
            self.drag_selection.clone()
        } else {
            Arc::from([(path.clone(), row.is_dir)])
        };
        let drag_name = if entries.len() > 1 {
            format!("{} items", entries.len()).into()
        } else {
            row.name.clone()
        };
        let range_move = move |event: &MouseMoveEvent, window: &mut Window, cx: &mut App| {
            if event.pressed_button == Some(MouseButton::Left)
                && range_view
                    .upgrade()
                    .is_some_and(|view| view.read(cx).marquee.is_some())
            {
                let _ = range_view.update(cx, |this, cx| {
                    this.update_marquee(event.position, window, cx)
                });
            }
        };
        let gutter_up = view.clone();
        Some(
            ListItem::new(("explorer-row", ix.row)).p_0().child(
                h_flex()
                    .id(("explorer-row-range", ix.row))
                    .w_full()
                    .relative()
                    .on_mouse_move(range_move.clone())
                    .child(
                        canvas(
                            move |bounds, _, _| {
                                geometry
                                    .borrow_mut()
                                    .rows
                                    .push((measured_path.clone(), bounds));
                            },
                            |_, _, _, _| {},
                        )
                        .absolute()
                        .size_full(),
                    )
                    .child(
                        drop_target(
                            h_flex()
                                .id(("explorer-row-body", ix.row))
                                .tooltip(file_icon::path_tooltip(row.path.clone()))
                                .w_full()
                                .h(px(ROW_HEIGHT + 8.))
                                .pl(px(16. + INDENT * row.depth as f32))
                                .pr_2()
                                .gap_1()
                                .items_center()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_color(colour)
                                .when(selected, |el| el.bg(theme.selection))
                                .on_click(move |event, window, cx| {
                                    cx.stop_propagation();
                                    let _ = click_view.update(cx, |this, cx| {
                                        this.click_row(&click_path, event, window, cx);
                                    });
                                })
                                .child(
                                    h_flex()
                                        .id(("explorer-disclosure-slot", ix.row))
                                        .flex_shrink_0()
                                        .w(px(22.))
                                        .items_center()
                                        .justify_center()
                                        .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                                            if is_directory {
                                                cx.stop_propagation();
                                            }
                                        })
                                        .child(icon_control),
                                )
                                .child(div().min_w_0().truncate().text_sm().child(row.name.clone()))
                                .children(change.map(|change| {
                                    div()
                                        .ml_auto()
                                        .flex_shrink_0()
                                        .text_xs()
                                        .text_color(crate::git::change_color(change, cx))
                                        .child(change.badge().to_string())
                                }))
                                .on_drag(
                                    FileDrag {
                                        entries,
                                        name: drag_name,
                                    },
                                    |drag, _, _, cx| cx.new(|_| DragLabel(drag.name.clone())),
                                )
                                .external_drag_payload(|drag: &FileDrag, _, _| {
                                    Some(ExternalDragPayload::Files(FileDragPaths::new(
                                        drag.entries.iter().cloned(),
                                    )))
                                }),
                            view.clone(),
                            paste_target.clone(),
                        )
                        .context_menu(move |menu, _, _| {
                            explorer_menu(
                                menu,
                                &view,
                                paste_target.clone(),
                                Some(path.clone()),
                                Some(path.clone()),
                            )
                        }),
                    )
                    .child(
                        div()
                            .id(("explorer-selection-gutter", ix.row))
                            .absolute()
                            .left_0()
                            .top_0()
                            .bottom_0()
                            .w(px(16.))
                            .occlude()
                            .cursor_crosshair()
                            .on_mouse_move(range_move)
                            .on_mouse_up(MouseButton::Left, move |_, _, cx| {
                                let _ = gutter_up.update(cx, |this, cx| this.end_marquee(cx));
                            })
                            .on_mouse_down(MouseButton::Left, move |event, window, cx| {
                                cx.stop_propagation();
                                let _ = gutter_view.update(cx, |this, cx| {
                                    this.begin_marquee(event.position, window, cx);
                                });
                            }),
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
    selected: HashSet<PathBuf>,
    anchor: Option<PathBuf>,
    pending_reveal: Option<PathBuf>,
    marquee: Option<Marquee>,
    selection_geometry: Rc<RefCell<SelectionGeometry>>,
}

impl ExplorerView {
    fn copy_file(
        &mut self,
        path: &Path,
        moving: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let paths = if self.selected.contains(path) {
            self.selected_entries()
                .into_iter()
                .map(|(path, _)| path)
                .collect()
        } else {
            vec![path.to_path_buf()]
        };
        if let Some(item) = clipboard::item(&paths, moving) {
            cx.write_to_clipboard(item);
        } else {
            self.report(
                "Could not copy this path to the clipboard".into(),
                window,
                cx,
            );
        }
    }

    fn paste_path(
        &mut self,
        directory: PathBuf,
        moving: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let item = cx.read_from_clipboard();
        self.transfer(
            directory,
            move || {
                let mut files = clipboard::read(item)?;
                files.moving |= moving;
                Some(files)
            },
            window,
            cx,
        );
    }

    fn drop_files(
        &mut self,
        paths: Vec<PathBuf>,
        directory: PathBuf,
        moving: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.transfer(directory, move || Some(Files { paths, moving }), window, cx);
    }

    fn transfer(
        &mut self,
        directory: PathBuf,
        files: impl FnOnce() -> Option<Files> + Send + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let target = directory.clone();
        cx.spawn_in(window, async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let Files { paths, moving } = files()?;
                    let mut seen = HashSet::new();
                    let outcomes = paths
                        .into_iter()
                        .filter(|path| path.is_absolute() && seen.insert(path.clone()))
                        .map(|source| {
                            let from = canonical_entry(&source);
                            let result = transfer_to(&source, &target, moving);
                            (source, from, result)
                        })
                        .collect::<Vec<_>>();
                    Some((moving, outcomes))
                })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                let Some((moving, outcomes)) = result else {
                    window.push_notification(
                        Notification::info("The clipboard has no files to paste"),
                        cx,
                    );
                    return;
                };
                let mut changed = false;
                let mut errors = Vec::new();
                for (source, from, result) in outcomes {
                    match result {
                        Ok(canonical_destination) => {
                            changed = true;
                            if moving {
                                let destination = directory.join(
                                    source
                                        .file_name()
                                        .expect("successful transfer has a file name"),
                                );
                                this.model.remap(&source, &destination);
                                let _ = this.workspace.update(cx, |ws, cx| {
                                    ws.retarget_editors(&from, &canonical_destination, window, cx);
                                });
                                if let Some(parent) = source.parent() {
                                    this.refresh_dir(parent, cx);
                                }
                            }
                        }
                        Err(error) => errors.push(format!(
                            "{}: {error}",
                            source
                                .file_name()
                                .unwrap_or(source.as_os_str())
                                .to_string_lossy()
                        )),
                    }
                }
                if changed {
                    this.invalidate_file_cache(cx);
                    this.refresh_dir(&directory, cx);
                    this.after_change(window, cx);
                }
                if let Some(error) = errors.first() {
                    let suffix = if errors.len() > 1 {
                        format!(" ({} more)", errors.len() - 1)
                    } else {
                        String::new()
                    };
                    this.report(format!("Could not transfer {error}{suffix}"), window, cx);
                }
            });
        })
        .detach();
    }

    pub fn new(
        root: PathBuf,
        workspace: WeakEntity<Workspace>,
        show_hidden: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let (events, incoming) = smol::channel::unbounded();
        let selection_geometry = Rc::new(RefCell::new(SelectionGeometry::default()));
        let rows = Rows {
            rows: Vec::new(),
            selected: HashSet::new(),
            drag_selection: Arc::from([]),
            selection_geometry: selection_geometry.clone(),
            git: HashMap::new(),
            untracked_dirs: HashSet::new(),
            dirty: HashSet::new(),
            repo_top: None,
            view: cx.weak_entity(),
        };
        let list = cx.new(|cx| ListState::new(rows, window, cx));
        let list_events = cx.subscribe_in(
            &list,
            window,
            |this, _, event: &ListEvent, window, cx| match event {
                ListEvent::Confirm(ix) => this.confirm(ix.row, window, cx),
                ListEvent::Select(ix) => {
                    this.select_row(ix.row);
                    this.sync_list(window, cx);
                }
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
            model: ExplorerModel::with_hidden(root, show_hidden),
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
            selected: HashSet::new(),
            anchor: None,
            pending_reveal: None,
            marquee: None,
            selection_geometry,
        };
        this.request_missing(cx);
        this
    }

    /// Show another folder: forget everything about the old one.
    pub fn set_root(&mut self, root: PathBuf, cx: &mut Context<Self>) {
        self.selected.clear();
        self.anchor = None;
        self.pending_reveal = None;
        self.marquee = None;
        self.model.change_root(root);
        self.clear_git_status(cx);
        self.generations.clear();
        self.listing_tasks.clear();
        self.watches.clear();
        self.request_missing(cx);
        let _ = self.events.try_send(Event::Sync);
    }

    pub fn set_git_status(&mut self, top: &Path, status: &Status, cx: &mut Context<Self>) {
        let mut git = HashMap::new();
        let mut untracked_dirs = HashSet::new();
        let root = self.model.root();
        for entry in &status.entries {
            let change = if entry.untracked {
                Change::Added
            } else if entry.conflicted {
                Change::Modified
            } else if let Some(change) = entry.unstaged.or(entry.staged) {
                change
            } else {
                continue;
            };
            let path = top.join(&entry.path);
            if entry.untracked && entry.path.as_os_str().as_encoded_bytes().ends_with(b"/") {
                untracked_dirs.insert(path.clone());
            }
            for ancestor in path.ancestors().take_while(|path| *path != root) {
                if !ancestor.starts_with(root) {
                    break;
                }
                git.entry(ancestor.to_path_buf())
                    .and_modify(|current| {
                        if *current != change {
                            *current = Change::Modified;
                        }
                    })
                    .or_insert(change);
            }
        }
        self.list.update(cx, |list, cx| {
            let rows = list.delegate_mut();
            if rows.git != git
                || rows.untracked_dirs != untracked_dirs
                || rows.repo_top.as_deref() != Some(top)
            {
                rows.repo_top = Some(top.to_path_buf());
                rows.git = git;
                rows.untracked_dirs = untracked_dirs;
                cx.notify();
            }
        });
    }

    pub fn set_dirty_paths(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        let dirty = paths
            .iter()
            .flat_map(|path| path.ancestors().map(Path::to_path_buf))
            .collect();
        self.list.update(cx, |list, cx| {
            let rows = list.delegate_mut();
            if rows.dirty != dirty {
                rows.dirty = dirty;
                cx.notify();
            }
        });
    }

    pub fn clear_git_status(&mut self, cx: &mut Context<Self>) {
        self.list.update(cx, |list, cx| {
            let rows = list.delegate_mut();
            if rows.repo_top.take().is_some() {
                rows.git.clear();
                rows.untracked_dirs.clear();
                cx.notify();
            }
        });
    }

    pub fn open_folder_in_system(&self, cx: &App) {
        cx.open_with_system(self.model.root());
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

    // ---- file operations ---------------------------------------------

    /// Select the row for `path`: the target of a right-click.
    fn select_path(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        self.select_only(path);
        self.sync_list(window, cx);
        cx.notify();
    }

    fn report(&self, message: String, window: &mut Window, cx: &mut Context<Self>) {
        window.push_notification(Notification::error(message), cx);
    }

    /// Created, renamed or trashed something: the picker must list again.
    fn invalidate_file_cache(&self, cx: &mut Context<Self>) {
        let _ = self
            .workspace
            .update(cx, |ws, _| ws.invalidate_file_cache());
    }

    fn new_file(&mut self, _: &act::NewFile, window: &mut Window, cx: &mut Context<Self>) {
        self.start_new(NewKind::File, window, cx);
    }

    fn new_folder(&mut self, _: &act::NewFolder, window: &mut Window, cx: &mut Context<Self>) {
        self.start_new(NewKind::Folder, window, cx);
    }

    fn rename(&mut self, _: &act::Rename, window: &mut Window, cx: &mut Context<Self>) {
        self.start_rename(window, cx);
    }

    fn trash(&mut self, _: &act::Trash, window: &mut Window, cx: &mut Context<Self>) {
        self.start_trash(window, cx);
    }

    /// Ask for a name, then create the entry in the target folder.
    fn start_new(&mut self, kind: NewKind, window: &mut Window, cx: &mut Context<Self>) {
        self.start_new_in(kind, self.model.target_dir(), window, cx);
    }

    fn start_new_in(
        &mut self,
        kind: NewKind,
        parent: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let title = match kind {
            NewKind::File => "New File",
            NewKind::Folder => "New Folder",
        };
        let view = cx.weak_entity();
        let into = parent.clone();
        let init = NamePrompt {
            title: title.into(),
            initial: String::new(),
            target: name_prompt::NameTarget::Entry {
                parent,
                select_stem: false,
            },
        };
        name_prompt::open(init, window, cx, move |name, window, cx| {
            let _ = view.update(cx, |this, cx| {
                this.create_entry(kind, into, name, window, cx)
            });
        });
    }

    fn create_entry(
        &mut self,
        kind: NewKind,
        parent: PathBuf,
        name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let path = parent.join(name);
        let target = path.clone();
        cx.spawn_in(window, async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    match kind {
                        NewKind::File => create_file(&target),
                        NewKind::Folder => create_dir(&target),
                    }
                })
                .await;
            let _ = this.update_in(cx, |this, window, cx| match result {
                Ok(()) => this.created(kind, &parent, path, window, cx),
                Err(e) => this.report(e.to_string(), window, cx),
            });
        })
        .detach();
    }

    /// Show the new entry: open its folder, select it, list again. A new file
    /// opens in the editor.
    fn created(
        &mut self,
        kind: NewKind,
        parent: &Path,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.model.expand(parent);
        self.model.select(Some(path.clone()));
        self.invalidate_file_cache(cx);
        self.after_change(window, cx);
        self.refresh_dir(parent, cx);
        if kind == NewKind::File {
            let _ = self
                .workspace
                .update(cx, |ws, cx| ws.open_file(&path, None, window, cx));
        }
    }

    /// Ask for the selected entry's new name, then rename it.
    fn start_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(row) = self.selected_row() else {
            return;
        };
        let Some(parent) = row.path.parent().map(Path::to_path_buf) else {
            return;
        };
        let view = cx.weak_entity();
        let (from, within) = (row.path.clone(), parent.clone());
        let init = NamePrompt {
            title: "Rename".into(),
            initial: row.name.to_string(),
            target: name_prompt::NameTarget::Entry {
                parent,
                select_stem: !row.is_dir,
            },
        };
        name_prompt::open(init, window, cx, move |name, window, cx| {
            let _ = view.update(cx, |this, cx| {
                this.rename_entry(from, within, name, window, cx)
            });
        });
    }

    fn rename_entry(
        &mut self,
        from: PathBuf,
        parent: PathBuf,
        name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let to = parent.join(name);
        if to == from {
            return;
        }
        let (old, new) = (from.clone(), to.clone());
        let paths = cx
            .global::<crate::app_state::AppState>()
            .editor_paths
            .clone();
        cx.spawn_in(window, async move |this, cx| {
            let _renaming = paths.write().await;
            // Editors hold canonical paths, so they are matched on those.
            let result = cx
                .background_executor()
                .spawn(async move {
                    rename_no_replace(&old, &new)
                        .map(|()| (canonical_entry(&old), canonical_entry(&new)))
                })
                .await;
            let _ = this.update_in(cx, |this, window, cx| match result {
                Ok((old, new)) => this.renamed(&from, &to, &parent, (&old, &new), window, cx),
                Err(e) => this.report(e.to_string(), window, cx),
            });
        })
        .detach();
    }

    fn renamed(
        &mut self,
        from: &Path,
        to: &Path,
        parent: &Path,
        canonical: (&Path, &Path),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.model.remap(from, to);
        self.model.select(Some(to.to_path_buf()));
        let _ = self.workspace.update(cx, |ws, cx| {
            ws.retarget_editors(canonical.0, canonical.1, window, cx);
            ws.invalidate_file_cache();
        });
        self.after_change(window, cx);
        self.refresh_dir(parent, cx);
    }

    /// Ask once before sending any selected items to the Trash.
    fn start_trash(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let paths: Vec<_> = self
            .selected_entries()
            .into_iter()
            .map(|(path, _)| path)
            .collect();
        if paths.is_empty() {
            return;
        }
        cx.spawn_in(window, async move |this, cx| {
            let sources = paths.clone();
            let canonical = cx
                .background_executor()
                .spawn(async move {
                    sources
                        .iter()
                        .map(|path| canonical_entry(path))
                        .collect::<Vec<_>>()
                })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                let unsaved = this.workspace.upgrade().is_some_and(|ws| {
                    canonical
                        .iter()
                        .any(|path| ws.read(cx).has_unsaved_under(path, cx))
                });
                let title = if let [path] = paths.as_slice() {
                    format!(
                        "Move “{}” to Trash?",
                        path.file_name()
                            .unwrap_or(path.as_os_str())
                            .to_string_lossy()
                    )
                } else {
                    format!("Move {} items to Trash?", paths.len())
                };
                let view = cx.weak_entity();
                prompt::open(
                    Prompt {
                        title,
                        lines: unsaved
                            .then(|| {
                                "Open tabs have unsaved changes in this selection.".to_string()
                            })
                            .into_iter()
                            .collect(),
                        buttons: vec![("Move to Trash", Kind::Danger), ("Cancel", Kind::Plain)],
                        initial_focus: 0,
                    },
                    window,
                    cx,
                    move |choice, window, cx| {
                        if choice == Some(0) {
                            let _ =
                                view.update(cx, |this, cx| this.trash_entries(paths, window, cx));
                        }
                    },
                );
            });
        })
        .detach();
    }

    fn trash_entries(&mut self, paths: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        cx.spawn_in(window, async move |this, cx| {
            let results = cx
                .background_executor()
                .spawn(async move {
                    paths
                        .into_iter()
                        .map(|path| {
                            let result = TrashDir::for_path(&path)
                                .and_then(|trash| move_to_trash(&path, &trash));
                            (path, result)
                        })
                        .collect::<Vec<_>>()
                })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                for (path, result) in results {
                    match result {
                        Ok(_) => {
                            this.selected.remove(&path);
                            this.trashed(&path, window, cx);
                        }
                        Err(TrashError::CrossDevice) => this.report(
                            "This item could not be moved to Trash across filesystems.".into(),
                            window,
                            cx,
                        ),
                        Err(TrashError::Io(error)) => {
                            this.report(format!("{}: {error}", path.display()), window, cx)
                        }
                    }
                }
            });
        })
        .detach();
    }

    /// The entry is gone from its folder; open editors keep their buffer and
    /// show their own Deleted state when their watcher notices.
    fn trashed(&mut self, path: &Path, window: &mut Window, cx: &mut Context<Self>) {
        self.invalidate_file_cache(cx);
        if let Some(parent) = path.parent() {
            self.refresh_dir(parent, cx);
        }
        self.after_change(window, cx);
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
                match self.model.apply_listed(&dir, result) {
                    Applied::Changed => {}
                    Applied::Forgot => self.drop_pending_under(&dir),
                    Applied::Unchanged => return,
                }
                self.after_change(window, cx);
            }
        }
    }

    /// Cancel listings requested at or below a dir the model forgot.
    fn drop_pending_under(&mut self, dir: &Path) {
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
        let reveal = self
            .pending_reveal
            .take_if(|path| self.model.rows().iter().any(|row| row.path == *path));
        let scroll = reveal.is_some();
        if let Some(path) = reveal {
            self.select_only(path);
        }
        let rows = self.model.rows().to_vec();
        let visible: HashSet<_> = rows.iter().map(|row| &row.path).collect();
        self.selected.retain(|path| visible.contains(path));
        if self.selected.is_empty()
            && let Some(index) = self.model.selected_index()
        {
            self.selected.insert(rows[index].path.clone());
        }
        let drag_selection = Arc::from(self.selected_entries());
        let selection = self.selected.clone();
        let selected = self.model.selected_index().map(IndexPath::new);
        self.list.update(cx, |list, cx| {
            let delegate = list.delegate_mut();
            delegate.rows = rows;
            delegate.selected = selection;
            delegate.drag_selection = drag_selection;
            list.set_selected_index(selected, window, cx);
            if scroll && let Some(index) = selected {
                list.scroll_to_item(index, ScrollStrategy::Center, window, cx);
            }
            cx.notify();
        });
    }

    #[cfg(unix)]
    pub(crate) fn show_hidden(&self) -> bool {
        self.model.show_hidden()
    }

    pub(crate) fn toggle_hidden_persist(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let show = !self.model.show_hidden();
        let result = ms_config::config_dir()
            .ok_or_else(|| "No config directory is available".to_string())
            .and_then(|dir| {
                crate::app_state::write_preference(&dir, None, "explorer_show_hidden", show.into())
                    .map_err(|e| e.to_string())
            });
        match result {
            Ok(()) => {
                self.model.set_show_hidden(show);
                let state = cx.global_mut::<crate::app_state::AppState>();
                let mut next = state.settings.get().clone();
                next.explorer_show_hidden = show;
                state.settings.apply(Ok::<_, String>(next));
                self.after_change(window, cx);
            }
            Err(message) => window.push_notification(Notification::error(message), cx),
        }
    }

    fn select_only(&mut self, path: PathBuf) {
        self.anchor = Some(path.clone());
        self.selected.clear();
        self.selected.insert(path.clone());
        self.model.select(Some(path));
    }

    fn select_row(&mut self, row: usize) {
        if let Some(row) = self.model.rows().get(row) {
            self.select_only(row.path.clone());
        }
    }

    fn selected_entries(&self) -> Vec<(PathBuf, bool)> {
        self.model
            .rows()
            .iter()
            .filter(|row| {
                self.selected.contains(&row.path)
                    && !row
                        .path
                        .ancestors()
                        .skip(1)
                        .any(|parent| self.selected.contains(parent))
            })
            .map(|row| (row.path.clone(), row.is_dir))
            .collect()
    }

    fn select_range(&mut self, index: usize, path: &Path) {
        let anchor = self
            .anchor
            .as_ref()
            .and_then(|anchor| self.model.rows().iter().position(|row| &row.path == anchor))
            .unwrap_or(index);
        self.selected = self.model.rows()[anchor.min(index)..=anchor.max(index)]
            .iter()
            .map(|row| row.path.clone())
            .collect();
        self.model.select(Some(path.to_path_buf()));
    }

    fn begin_marquee(
        &mut self,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.selected.clear();
        self.anchor = None;
        self.model.select(None);
        self.marquee = Some(Marquee {
            origin: position,
            cursor: position,
        });
        self.sync_list(window, cx);
        self.focus(window, cx);
        cx.notify();
    }

    fn update_marquee(
        &mut self,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(marquee) = self.marquee.as_mut() else {
            return;
        };
        if marquee.cursor == position {
            return;
        }
        marquee.cursor = position;
        let geometry = self.selection_geometry.borrow();
        let region = marquee.bounds().intersect(&geometry.viewport);
        let mut selection = HashSet::new();
        let mut primary = None;
        if region.size.width > px(0.) && region.size.height > px(0.) {
            for (path, bounds) in &geometry.rows {
                if region.intersects(bounds) {
                    selection.insert(path.clone());
                    primary = Some(path.clone());
                }
            }
        }
        drop(geometry);
        if self.selected != selection {
            self.selected = selection;
            self.anchor = primary.clone();
            self.model.select(primary);
            self.sync_list(window, cx);
        }
        cx.notify();
    }

    fn end_marquee(&mut self, cx: &mut Context<Self>) {
        if self.marquee.take().is_some() {
            cx.notify();
        }
    }

    fn click_row(
        &mut self,
        path: &Path,
        event: &ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self.model.rows().iter().position(|row| row.path == path) else {
            return;
        };
        let mods = event.modifiers();
        if mods.shift {
            self.select_range(index, path);
        } else if mods.control || mods.platform {
            if !self.selected.remove(path) {
                self.selected.insert(path.to_path_buf());
            }
            self.anchor = Some(path.to_path_buf());
            let primary = if self.selected.contains(path) {
                Some(path.to_path_buf())
            } else {
                self.model
                    .rows()
                    .iter()
                    .find(|row| self.selected.contains(&row.path))
                    .map(|row| row.path.clone())
            };
            self.model.select(primary);
        } else {
            self.select_only(path.to_path_buf());
        }
        self.sync_list(window, cx);
        self.focus(window, cx);
        if mods.shift || mods.control || mods.platform {
            return;
        }
        let row = self.model.rows()[index].clone();
        match plain_click_action(row.is_dir, event.click_count()) {
            RowClick::Toggle => {
                self.model.toggle(&row.path);
                self.after_change(window, cx);
            }
            RowClick::Open => self.confirm(index, window, cx),
            RowClick::Nothing => {}
        }
    }

    pub fn reveal(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        if !path.starts_with(self.model.root()) {
            let Some(parent) = path.parent() else { return };
            self.set_root(parent.to_path_buf(), cx);
        }
        self.reveal_file(path, window, cx);
        self.focus(window, cx);
    }

    pub fn reveal_picker_file(
        &mut self,
        root: &Path,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !path.starts_with(self.model.root()) {
            self.set_root(root.to_owned(), cx);
        }
        self.reveal_file(path, window, cx);
    }

    /// Follow a picker selection without changing focus or opening the sidebar.
    pub fn reveal_file(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        if self.model.expand_to_file(&path) {
            self.pending_reveal = Some(path);
            self.after_change(window, cx);
        }
    }

    /// Enter or double-click toggles a directory or opens a file.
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
        let Some(row) = self.selected_row().filter(|row| row.is_dir) else {
            return;
        };
        if !row.expanded {
            self.model.expand(&row.path);
        } else if let Some(child) = self
            .model
            .selected_index()
            .and_then(|index| self.model.rows().get(index + 1))
            .filter(|child| child.path.parent() == Some(row.path.as_path()))
        {
            self.select_only(child.path.clone());
        } else {
            return;
        }
        self.after_change(window, cx);
    }

    /// Collapse the selected dir; on a file or a closed dir, select the parent.
    fn collapse(&mut self, _: &act::Collapse, window: &mut Window, cx: &mut Context<Self>) {
        let Some(r) = self.selected_row() else { return };
        if r.is_dir && r.expanded {
            self.model.collapse(&r.path);
        } else if let Some(parent) = r.path.parent()
            && self.model.rows().iter().any(|x| x.path == parent)
        {
            self.select_only(parent.to_path_buf());
        } else {
            return;
        }
        self.after_change(window, cx);
    }
}

/// `path` with the symlinks in its parent folder resolved, which is how an
/// editor tab names a file. The entry itself is not followed, and need not
/// exist (a path that was just renamed away).
fn canonical_entry(path: &Path) -> PathBuf {
    match (
        path.parent().and_then(|p| std::fs::canonicalize(p).ok()),
        path.file_name(),
    ) {
        (Some(parent), Some(name)) => parent.join(name),
        _ => path.to_path_buf(),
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
        let directory = root.to_path_buf();
        let view = cx.weak_entity();
        let geometry = self.selection_geometry.clone();
        let marquee = self.marquee;
        let accent = theme.primary;
        drop_target(
            div()
                .id("explorer-root")
                .key_context("Explorer")
                .track_focus(&self.root_focus)
                .on_mouse_up(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| this.end_marquee(cx)),
                )
                .on_mouse_up_out(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| this.end_marquee(cx)),
                )
                .on_action(cx.listener(|this, _: &act::ToggleHiddenFiles, window, cx| {
                    this.model.toggle_hidden();
                    this.sync_list(window, cx);
                    cx.notify();
                }))
                .on_action(cx.listener(Self::expand))
                .on_action(cx.listener(Self::collapse))
                .on_action(cx.listener(Self::new_file))
                .on_action(cx.listener(Self::new_folder))
                .on_action(cx.listener(Self::rename))
                .on_action(cx.listener(Self::trash))
                .on_action(cx.listener(|this, _: &act::SelectAll, window, cx| {
                    if this.model.selected_index().is_none() {
                        this.select_row(0);
                    }
                    this.selected = this
                        .model
                        .rows()
                        .iter()
                        .map(|row| row.path.clone())
                        .collect();
                    this.sync_list(window, cx);
                }))
                .on_action(cx.listener(|this, _: &act::Copy, window, cx| {
                    if let Some(row) = this.selected_row() {
                        this.copy_file(&row.path, false, window, cx);
                    }
                }))
                .on_action(cx.listener(|this, _: &act::Cut, window, cx| {
                    if let Some(row) = this.selected_row() {
                        this.copy_file(&row.path, true, window, cx);
                    }
                }))
                .on_action(cx.listener(|this, _: &act::Paste, window, cx| {
                    this.paste_path(this.model.target_dir(), false, window, cx)
                }))
                .on_action(cx.listener(|this, _: &act::PasteMove, window, cx| {
                    this.paste_path(this.model.target_dir(), true, window, cx)
                }))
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
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.sidebar_foreground)
                        .gap_2()
                        .bg(theme.sidebar)
                        .child(
                            Icon::new(IconName::FolderOpen)
                                .small()
                                .text_color(theme.primary),
                        )
                        .child(div().min_w_0().truncate().child(title)),
                )
                .child(
                    div()
                        .id("explorer-selection-area")
                        .relative()
                        .flex_1()
                        .min_h_0()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, event: &MouseDownEvent, window, cx| {
                                let in_row = this
                                    .selection_geometry
                                    .borrow()
                                    .rows
                                    .iter()
                                    .any(|(_, bounds)| bounds.contains(&event.position));
                                if !in_row {
                                    this.begin_marquee(event.position, window, cx);
                                }
                            }),
                        )
                        .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, window, cx| {
                            if event.pressed_button == Some(MouseButton::Left) {
                                this.update_marquee(event.position, window, cx);
                            }
                        }))
                        .child(
                            canvas(
                                move |bounds, _, _| {
                                    let mut geometry = geometry.borrow_mut();
                                    geometry.viewport = bounds;
                                    geometry.rows.clear();
                                },
                                |_, _, _, _| {},
                            )
                            .absolute()
                            .size_full(),
                        )
                        .child(List::new(&self.list).size_full())
                        .children(marquee.map(|marquee| {
                            canvas(
                                |bounds, _, _| bounds,
                                move |_, bounds, window, _| {
                                    let rect = marquee.bounds().intersect(&bounds);
                                    if rect.size.width > px(0.) && rect.size.height > px(0.) {
                                        window.paint_quad(fill(rect, accent.opacity(0.15)));
                                        window.paint_quad(outline(
                                            rect,
                                            accent.opacity(0.8),
                                            BorderStyle::default(),
                                        ));
                                    }
                                },
                            )
                            .absolute()
                            .left_0()
                            .top_0()
                            .size_full()
                        })),
                ),
            view.clone(),
            directory.clone(),
        )
        .context_menu(move |menu, _, cx| {
            let entry = view
                .upgrade()
                .and_then(|view| view.read(cx).selected_row())
                .map(|row| row.path);
            explorer_menu(menu, &view, directory.clone(), entry, None)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{RowClick, plain_click_action};

    #[test]
    fn single_click_opens_a_collapsed_folder() {
        assert_eq!(plain_click_action(true, 1), RowClick::Toggle);
    }

    #[test]
    fn single_click_closes_an_expanded_folder() {
        assert_eq!(plain_click_action(true, 1), RowClick::Toggle);
    }

    #[test]
    fn second_click_of_a_double_click_leaves_a_folder_alone() {
        assert_eq!(plain_click_action(true, 2), RowClick::Nothing);
        assert_eq!(plain_click_action(true, 2), RowClick::Nothing);
    }

    #[test]
    fn files_open_on_double_click_only() {
        assert_eq!(plain_click_action(false, 1), RowClick::Nothing);
        assert_eq!(plain_click_action(false, 2), RowClick::Open);
        assert_eq!(plain_click_action(false, 3), RowClick::Nothing);
    }
}
