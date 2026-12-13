//! The explorer panel: a virtualised kit `List` over `ExplorerModel`.
//!
//! Listings run on the background executor and every directory the model
//! shows expanded is watched through the shared watcher hub. Both report back
//! over one channel that a single task drains with the window in hand, so
//! results are applied (and the list selection synchronised) in one place.
//! Every listing request carries a generation; a result that is no longer the
//! latest request for its directory is dropped.

use std::collections::{HashMap, HashSet};
use std::io;
use std::path::{Path, PathBuf};

use gpui_kit::assets::IconName as Glyph;
use gpui_kit::component::list::{List, ListDelegate, ListEvent, ListItem, ListState};
use gpui_kit::component::menu::{ContextMenuExt as _, PopupMenuItem};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::{
    ActiveTheme as _, Icon, IconName, IndexPath, Sizable as _, WindowExt as _, h_flex,
};
use gpui_kit::*;
use ms_files::{
    DirEntryInfo, TrashDir, TrashError, create_dir, create_file, list_dir, move_to_trash,
    rename_no_replace,
};

use ms_git::{Change, Status};

use super::{Applied, ExplorerModel, Row};
use crate::actions::explorer as act;
use crate::editor::prompt::{self, Kind, Prompt};
use crate::editor::watch::{self, WatchHandle};
use crate::name_prompt::{self, NamePrompt};
use crate::workspace::Workspace;

const ROW_HEIGHT: f32 = 22.0;
const HEADER_HEIGHT: f32 = 38.0;
/// Horizontal indent per tree level.
const INDENT: f32 = 12.0;

fn copy_path_no_replace(source: &Path, destination: &Path) -> io::Result<()> {
    if source.is_dir() {
        std::fs::create_dir(destination)?;
        for entry in std::fs::read_dir(source)? {
            let entry = entry?;
            copy_path_no_replace(&entry.path(), &destination.join(entry.file_name()))?;
        }
        Ok(())
    } else {
        std::fs::copy(source, destination).map(|_| ())
    }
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
    git: HashMap<PathBuf, Change>,
    untracked_dirs: HashSet<PathBuf>,
    dirty: HashSet<PathBuf>,
    repo_top: Option<PathBuf>,
    /// The view the right-click menu acts on.
    view: WeakEntity<ExplorerView>,
}

fn entry_icon(path: &Path, directory: bool, expanded: bool) -> gpui_kit::assets::IconName {
    use gpui_kit::assets::IconName as Glyph;
    if directory {
        return if expanded {
            Glyph::FolderOpen
        } else {
            Glyph::Folder
        };
    }
    match path
        .extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
        .as_str()
    {
        "rs" | "go" | "c" | "cpp" | "h" | "py" | "js" | "ts" | "tsx" | "jsx" | "html" | "css"
        | "lua" => Glyph::FileCode,
        "json" | "toml" | "yaml" | "yml" | "ini" | "conf" => Glyph::FileSliders,
        "md" | "txt" | "rst" => Glyph::FileText,
        "sh" | "bash" | "zsh" | "fish" => Glyph::SquareTerminal,
        "jpg" | "jpeg" | "png" | "svg" | "webp" | "gif" => Glyph::Image,
        "zip" | "gz" | "tar" | "xz" => Glyph::Archive,
        "lock" => Glyph::LockKeyhole,
        _ => Glyph::File,
    }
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
        let chevron = row.is_dir.then_some(if row.expanded {
            IconName::ChevronDown
        } else {
            IconName::ChevronRight
        });
        let icon = entry_icon(&row.path, row.is_dir, row.expanded);
        let path = row.path.clone();
        let paste_target = if row.is_dir {
            path.clone()
        } else {
            path.parent().unwrap_or(&path).to_path_buf()
        };
        let view = self.view.clone();
        Some(
            ListItem::new(("explorer-row", ix.row)).child(
                h_flex()
                    .id(("explorer-row-body", ix.row))
                    .w_full()
                    .h(px(ROW_HEIGHT))
                    .pl(px(4. + INDENT * row.depth as f32))
                    .pr_2()
                    .gap_1()
                    .items_center()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_color(colour)
                    .child(div().flex_shrink_0().w(px(14.)).children(
                        chevron.map(|c| Icon::new(c).xsmall().text_color(theme.muted_foreground)),
                    ))
                    .child(
                        Icon::new(icon)
                            .small()
                            .text_color(if row.ignored {
                                theme.muted_foreground
                            } else if row.is_dir {
                                theme.primary
                            } else {
                                theme.foreground
                            })
                            .flex_shrink_0(),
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
                    .context_menu(move |menu, _, _| {
                        let entry = |label: &'static str,
                                     icon: Glyph,
                                     run: fn(
                            &mut ExplorerView,
                            &mut Window,
                            &mut Context<ExplorerView>,
                        )| {
                            let (view, path) = (view.clone(), path.clone());
                            PopupMenuItem::new(label)
                                .icon(icon)
                                .on_click(move |_, window, cx| {
                                    let _ = view.update(cx, |this, cx| {
                                        this.select_path(path.clone(), window, cx);
                                        run(this, window, cx);
                                    });
                                })
                        };
                        menu.min_w(px(190.))
                            .item(entry("New File", Glyph::FilePlus, |this, w, cx| {
                                this.start_new(NewKind::File, w, cx)
                            }))
                            .item(entry("New Folder", Glyph::FolderPlus, |this, w, cx| {
                                this.start_new(NewKind::Folder, w, cx)
                            }))
                            .separator()
                            .item(PopupMenuItem::new("Copy").icon(Glyph::Copy).on_click({
                                let view = view.clone();
                                let path = path.clone();
                                move |_, _, cx| {
                                    let _ = view.update(cx, |this, _| {
                                        this.file_clipboard = Some((path.clone(), false));
                                    });
                                }
                            }))
                            .item(PopupMenuItem::new("Cut").icon(Glyph::Scissors).on_click({
                                let view = view.clone();
                                let path = path.clone();
                                move |_, _, cx| {
                                    let _ = view.update(cx, |this, _| {
                                        this.file_clipboard = Some((path.clone(), true));
                                    });
                                }
                            }))
                            .item(
                                PopupMenuItem::new("Paste")
                                    .icon(Glyph::ClipboardPaste)
                                    .on_click({
                                        let view = view.clone();
                                        let target = paste_target.clone();
                                        move |_, window, cx| {
                                            let _ = view.update(cx, |this, cx| {
                                                this.paste_path(&target, window, cx);
                                            });
                                        }
                                    }),
                            )
                            .separator()
                            .item(entry("Rename", Glyph::Pencil, ExplorerView::start_rename))
                            .item(entry(
                                "Move to Trash",
                                Glyph::Trash,
                                ExplorerView::start_trash,
                            ))
                            .separator()
                            .item(
                                PopupMenuItem::new("Toggle hidden files")
                                    .icon(Glyph::Eye)
                                    .on_click({
                                        let view = view.clone();
                                        move |_, window, cx| {
                                            let _ = view.update(cx, |this, cx| {
                                                this.toggle_hidden_persist(window, cx)
                                            });
                                        }
                                    }),
                            )
                            .separator()
                            .item(
                                PopupMenuItem::new("Move sidebar to left")
                                    .icon(Glyph::PanelLeft)
                                    .on_click({
                                        let view = view.clone();
                                        move |_, _, cx| {
                                            let _ = view.update(cx, |this, cx| {
                                                let workspace = this.workspace.clone();
                                                let _ = workspace.update(cx, |ws, cx| {
                                                    ws.set_sidebar_position(
                                                        ms_config::SidebarPosition::Left,
                                                        cx,
                                                    )
                                                });
                                            });
                                        }
                                    }),
                            )
                            .item(
                                PopupMenuItem::new("Move sidebar to right")
                                    .icon(Glyph::PanelRight)
                                    .on_click({
                                        let view = view.clone();
                                        move |_, _, cx| {
                                            let _ = view.update(cx, |this, cx| {
                                                let workspace = this.workspace.clone();
                                                let _ = workspace.update(cx, |ws, cx| {
                                                    ws.set_sidebar_position(
                                                        ms_config::SidebarPosition::Right,
                                                        cx,
                                                    )
                                                });
                                            });
                                        }
                                    }),
                            )
                    }),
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
    file_clipboard: Option<(PathBuf, bool)>,
}

impl ExplorerView {
    fn paste_path(&mut self, target_dir: &Path, window: &mut Window, cx: &mut Context<Self>) {
        let Some((source, cut)) = self.file_clipboard.clone() else {
            return;
        };
        let Some(name) = source.file_name() else {
            return;
        };
        let destination = target_dir.join(name);
        if source == destination || (source.is_dir() && destination.starts_with(&source)) {
            window.push_notification(
                Notification::warning("A folder cannot be pasted into itself"),
                cx,
            );
            return;
        }
        let result = if cut {
            rename_no_replace(&source, &destination)
        } else {
            copy_path_no_replace(&source, &destination)
        };
        match result {
            Ok(()) => {
                if cut {
                    self.file_clipboard = None;
                }
                let _ = self
                    .events
                    .try_send(Event::Refresh(target_dir.to_path_buf()));
                if let Some(parent) = source.parent() {
                    let _ = self.events.try_send(Event::Refresh(parent.to_path_buf()));
                }
            }
            Err(error) => window.push_notification(
                Notification::error(format!("Could not paste item: {error}")),
                cx,
            ),
        }
    }

    pub fn new(
        root: PathBuf,
        workspace: WeakEntity<Workspace>,
        show_hidden: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let (events, incoming) = smol::channel::unbounded();
        let rows = Rows {
            rows: Vec::new(),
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
            file_clipboard: None,
        };
        this.request_missing(cx);
        this
    }

    /// Show another folder: forget everything about the old one.
    pub fn set_root(&mut self, root: PathBuf, cx: &mut Context<Self>) {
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
        self.model.select(Some(path));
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
        let parent = self.model.target_dir();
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

    /// Ask before moving the selected entry to the Trash.
    fn start_trash(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(row) = self.selected_row() else {
            return;
        };
        let (path, name) = (row.path, row.name.to_string());
        cx.spawn_in(window, async move |this, cx| {
            let key = path.clone();
            let canonical = cx
                .background_executor()
                .spawn(async move { canonical_entry(&key) })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.ask_trash(path, &canonical, &name, window, cx)
            });
        })
        .detach();
    }

    fn ask_trash(
        &mut self,
        path: PathBuf,
        canonical: &Path,
        name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let unsaved = self
            .workspace
            .upgrade()
            .is_some_and(|ws| ws.read(cx).has_unsaved_under(canonical, cx));
        let lines = unsaved
            .then(|| "It has unsaved changes in an open tab.".to_string())
            .into_iter()
            .collect();
        let question = Prompt {
            title: format!("Move \u{201c}{name}\u{201d} to Trash?"),
            lines,
            buttons: vec![("Move to Trash", Kind::Danger), ("Cancel", Kind::Plain)],
            initial_focus: 0,
        };
        let view = cx.weak_entity();
        prompt::open(question, window, cx, move |choice, window, cx| {
            if choice == Some(0) {
                let _ = view.update(cx, |this, cx| this.trash_entry(path, window, cx));
            }
        });
    }

    fn trash_entry(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let target = path.clone();
        cx.spawn_in(window, async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let trash = TrashDir::for_path(&target)?;
                    move_to_trash(&target, &trash)
                })
                .await;
            let _ = this.update_in(cx, |this, window, cx| match result {
                Ok(_) => this.trashed(&path, window, cx),
                Err(TrashError::CrossDevice) => this.report(
                    "This file is on another filesystem. Delete it from a terminal.".to_string(),
                    window,
                    cx,
                ),
                Err(TrashError::Io(e)) => this.report(e.to_string(), window, cx),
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
        let rows = self.model.rows().to_vec();
        let selected = self.model.selected_index().map(IndexPath::new);
        self.list.update(cx, |list, cx| {
            list.delegate_mut().rows = rows;
            list.set_selected_index(selected, window, cx);
            cx.notify();
        });
    }

    fn toggle_hidden_persist(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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
        div()
            .key_context("Explorer")
            .track_focus(&self.root_focus)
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
                    .flex_1()
                    .min_h_0()
                    .context_menu({
                        let view = cx.entity().downgrade();
                        let workspace = self.workspace.clone();
                        move |menu, _, _| {
                            menu.min_w(px(190.))
                                .item(
                                    PopupMenuItem::new("Toggle hidden files")
                                        .icon(Glyph::Eye)
                                        .on_click({
                                            let view = view.clone();
                                            move |_, window, cx| {
                                                let _ = view.update(cx, |this, cx| {
                                                    this.toggle_hidden_persist(window, cx)
                                                });
                                            }
                                        }),
                                )
                                .separator()
                                .item(
                                    PopupMenuItem::new("Move sidebar to left")
                                        .icon(Glyph::PanelLeft)
                                        .on_click({
                                            let workspace = workspace.clone();
                                            move |_, _, cx| {
                                                let _ = workspace.update(cx, |ws, cx| {
                                                    ws.set_sidebar_position(
                                                        ms_config::SidebarPosition::Left,
                                                        cx,
                                                    )
                                                });
                                            }
                                        }),
                                )
                                .item(
                                    PopupMenuItem::new("Move sidebar to right")
                                        .icon(Glyph::PanelRight)
                                        .on_click({
                                            let workspace = workspace.clone();
                                            move |_, _, cx| {
                                                let _ = workspace.update(cx, |ws, cx| {
                                                    ws.set_sidebar_position(
                                                        ms_config::SidebarPosition::Right,
                                                        cx,
                                                    )
                                                });
                                            }
                                        }),
                                )
                        }
                    })
                    .child(List::new(&self.list).size_full()),
            )
    }
}
