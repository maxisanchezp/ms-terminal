use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use gpui_kit::assets::IconName as Glyph;
use gpui_kit::base::Disableable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{ContextMenuExt as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::{ActiveTheme as _, Icon, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::{SshConnection, sftp::Listing};
use crate::sidebar::sidebar_position_items;
use crate::workspace::Workspace;

enum State {
    Waiting,
    Loading,
    Ready(Listing),
    Failed(String),
    Disconnected,
}

pub(crate) struct RemoteExplorer {
    connection: Arc<SshConnection>,
    focus: FocusHandle,
    shell_directory: Option<PathBuf>,
    requested_directory: Option<PathBuf>,
    show_hidden: bool,
    workspace: Option<WeakEntity<Workspace>>,
    state: State,
    request: Option<Task<()>>,
}

impl RemoteExplorer {
    pub(crate) fn new(connection: Arc<SshConnection>, cx: &mut Context<Self>) -> Self {
        Self {
            connection,
            focus: cx.focus_handle(),
            shell_directory: None,
            requested_directory: None,
            show_hidden: false,
            workspace: None,
            state: State::Waiting,
            request: None,
        }
    }

    pub(crate) fn activate(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(self.state, State::Waiting) {
            self.load(self.shell_directory.clone(), window, cx);
        }
    }

    pub(crate) fn follow_directory(
        &mut self,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.shell_directory.as_ref() == Some(&path) {
            return;
        }
        self.shell_directory = Some(path.clone());
        if !matches!(self.state, State::Waiting | State::Disconnected) {
            self.load(Some(path), window, cx);
        }
    }

    pub(crate) fn disconnect(&mut self, cx: &mut Context<Self>) {
        self.request = None;
        self.state = State::Disconnected;
        cx.notify();
    }

    pub(crate) fn set_show_hidden(&mut self, show: bool, cx: &mut Context<Self>) {
        self.show_hidden = show;
        cx.notify();
    }

    pub(crate) fn set_sidebar(
        &mut self,
        workspace: WeakEntity<Workspace>,
        show_hidden: bool,
        cx: &mut Context<Self>,
    ) {
        self.workspace = Some(workspace);
        self.set_show_hidden(show_hidden, cx);
    }

    fn load(&mut self, directory: Option<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        self.requested_directory = directory.clone();
        self.state = State::Loading;
        let connection = self.connection.clone();
        self.request = Some(cx.spawn_in(window, async move |this, cx| {
            let listing = cx
                .background_executor()
                .spawn(async move { connection.list(directory.as_deref()).await })
                .await;
            let _ = this.update_in(cx, |this, _, cx| {
                this.state = match listing {
                    Ok(listing) => State::Ready(listing),
                    Err(error) => State::Failed(error.to_string()),
                };
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn directory(&self) -> Option<&Path> {
        match &self.state {
            State::Ready(listing) => Some(&listing.directory),
            _ => self.requested_directory.as_deref(),
        }
    }

    fn can_refresh(&self) -> bool {
        matches!(self.state, State::Ready(_) | State::Failed(_))
    }

    fn refresh(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.can_refresh() {
            self.load(self.directory().map(Path::to_owned), window, cx);
        }
    }

    fn hidden_files_label(&self) -> &'static str {
        if self.show_hidden {
            "Hide Hidden Files"
        } else {
            "Show Hidden Files"
        }
    }

    fn context_menu(
        &self,
        menu: PopupMenu,
        entry: Option<(&Path, bool)>,
        view: &WeakEntity<Self>,
    ) -> PopupMenu {
        let mut menu = menu.min_w(px(204.));
        if let Some((path, is_directory)) = entry {
            if is_directory {
                menu = menu.item(open_directory_item(
                    "Open Folder",
                    Glyph::FolderOpen,
                    Some(path.to_owned()),
                    view,
                ));
            }
            if let Some(name) = path.file_name() {
                menu = menu.item(copy_item("Copy Name", name));
            }
            menu = menu
                .item(copy_item("Copy Path", path.as_os_str()))
                .separator();
        } else {
            if let Some(directory) = self.directory() {
                menu = menu.item(copy_item("Copy Folder Path", directory.as_os_str()));
            }
            if self.can_refresh() {
                if let Some(parent) = self.directory().and_then(Path::parent) {
                    menu = menu.item(open_directory_item(
                        "Go to Parent Folder",
                        Glyph::ArrowUp,
                        Some(parent.to_owned()),
                        view,
                    ));
                }
                if let Some(path) = &self.shell_directory
                    && self.directory() != Some(path.as_path())
                {
                    menu = menu.item(open_directory_item(
                        "Go to Shell Folder",
                        Glyph::FolderOpen,
                        Some(path.clone()),
                        view,
                    ));
                }
                menu = menu
                    .item(open_directory_item(
                        "Go to Home Folder",
                        Glyph::House,
                        None,
                        view,
                    ))
                    .separator();
            }
        }

        let view = view.clone();
        let menu = menu
            .item(
                PopupMenuItem::new("Refresh")
                    .icon(Glyph::RotateCw)
                    .disabled(!self.can_refresh())
                    .on_click(move |_, window, cx| {
                        let _ = view.update(cx, |this, cx| this.refresh(window, cx));
                    }),
            )
            .item(
                PopupMenuItem::new(self.hidden_files_label())
                    .icon(Glyph::Eye)
                    .action(Box::new(crate::actions::explorer::ToggleHiddenFiles)),
            );
        if entry.is_none()
            && let Some(workspace) = &self.workspace
        {
            sidebar_position_items(menu.separator(), workspace)
        } else {
            menu
        }
    }
}

fn copy_item(label: &'static str, value: &OsStr) -> PopupMenuItem {
    let value = value.to_str().map(str::to_owned);
    PopupMenuItem::new(label)
        .icon(Glyph::Copy)
        .disabled(value.is_none())
        .on_click(move |_, _, cx| {
            if let Some(value) = &value {
                cx.write_to_clipboard(ClipboardItem::new_string(value.clone()));
            }
        })
}

fn open_directory_item(
    label: &'static str,
    icon: Glyph,
    path: Option<PathBuf>,
    view: &WeakEntity<RemoteExplorer>,
) -> PopupMenuItem {
    let view = view.clone();
    PopupMenuItem::new(label)
        .icon(icon)
        .on_click(move |_, window, cx| {
            let _ = view.update(cx, |this, cx| {
                if this.can_refresh() {
                    this.load(path.clone(), window, cx);
                }
            });
        })
}

impl Focusable for RemoteExplorer {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for RemoteExplorer {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let directory = self.directory().map(Path::to_owned);
        let path = directory
            .as_deref()
            .map_or_else(|| "Home".into(), display_path);
        let parent = directory
            .as_deref()
            .and_then(Path::parent)
            .map(Path::to_owned);
        let view = cx.weak_entity();
        let status = |message: String| {
            div()
                .px_3()
                .py_2()
                .text_sm()
                .text_color(theme.muted_foreground)
                .child(message)
        };
        let body = match &self.state {
            State::Waiting | State::Loading => {
                status("Loading remote directory…".into()).into_any_element()
            }
            State::Failed(message) => status(message.clone()).into_any_element(),
            State::Disconnected => status("SSH disconnected".into()).into_any_element(),
            State::Ready(listing) => {
                let entries = listing.entries.iter().filter(|entry| {
                    self.show_hidden || !entry.name.as_encoded_bytes().starts_with(b".")
                });
                let empty = entries.clone().next().is_none();
                v_flex()
                    .id("ssh-directory-entries")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px_1()
                    .children(entries.map(|entry| {
                        let label = display_path(Path::new(&entry.name));
                        let path = listing.directory.join(&entry.name);
                        let is_directory = entry.directory;
                        let row = h_flex()
                            .id(ElementId::Path(Arc::from(path.as_path())))
                            .px_2()
                            .py_1()
                            .gap_2()
                            .text_sm()
                            .child(
                                Icon::new(if entry.directory {
                                    Glyph::FolderOpen
                                } else {
                                    Glyph::Files
                                })
                                .size(px(14.)),
                            )
                            .child(div().min_w_0().truncate().child(label));
                        let row = if is_directory {
                            let path = path.clone();
                            row.cursor_pointer()
                                .hover(|row| row.bg(theme.muted))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.load(Some(path.clone()), window, cx)
                                }))
                        } else {
                            row
                        };
                        let view = view.clone();
                        row.context_menu(move |menu, _, cx| {
                            let Some(explorer) = view.upgrade() else {
                                return menu;
                            };
                            explorer
                                .read(cx)
                                .context_menu(menu, Some((&path, is_directory)), &view)
                        })
                    }))
                    .when(empty, |list| {
                        list.child(status("No visible entries".into()))
                    })
                    .when(listing.truncated, |list| {
                        list.child(status("Showing up to 2,000 entries".into()))
                    })
                    .into_any_element()
            }
        };

        v_flex()
            .id("ssh-explorer")
            .key_context("Explorer")
            .track_focus(&self.focus)
            .size_full()
            .context_menu(move |menu, _, cx| {
                let Some(explorer) = view.upgrade() else {
                    return menu;
                };
                explorer.read(cx).context_menu(menu, None, &view)
            })
            .child(
                v_flex()
                    .flex_none()
                    .px_3()
                    .py_2()
                    .gap_1()
                    .border_b_1()
                    .border_color(theme.sidebar_border)
                    .child(
                        div()
                            .text_sm()
                            .truncate()
                            .child(format!("SSH · {}", self.connection.destination())),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .truncate()
                            .child(path),
                    )
                    .child(
                        h_flex()
                            .gap_1()
                            .child(
                                Button::new("ssh-parent")
                                    .label("Up")
                                    .ghost()
                                    .disabled(
                                        parent.is_none()
                                            || matches!(self.state, State::Disconnected),
                                    )
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        if let Some(parent) = &parent {
                                            this.load(Some(parent.clone()), window, cx);
                                        }
                                    })),
                            )
                            .child(
                                Button::new("ssh-refresh")
                                    .label("Refresh")
                                    .ghost()
                                    .disabled(!self.can_refresh())
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.refresh(window, cx);
                                    })),
                            )
                            .child(
                                Button::new("ssh-hidden")
                                    .icon(Icon::new(Glyph::Eye))
                                    .accessibility_label(self.hidden_files_label())
                                    .tooltip(self.hidden_files_label())
                                    .ghost()
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        window.focus(&this.focus, cx);
                                        window.dispatch_action(
                                            Box::new(crate::actions::explorer::ToggleHiddenFiles),
                                            cx,
                                        );
                                    })),
                            ),
                    ),
            )
            .child(body)
    }
}

fn display_path(path: &Path) -> String {
    path.to_string_lossy()
        .chars()
        .map(|c| if c.is_control() { '\u{fffd}' } else { c })
        .collect()
}
