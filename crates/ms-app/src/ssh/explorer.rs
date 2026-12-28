use std::sync::Arc;

use gpui_kit::assets::IconName as Glyph;
use gpui_kit::base::Disableable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
#[cfg(windows)]
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{ContextMenuExt as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::{ActiveTheme as _, Icon, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

#[cfg(windows)]
use super::Prompt;
use super::path::display;
use super::{ListError, RemotePath, SshConnection, sftp::Listing};
use crate::sidebar::sidebar_position_items;
use crate::workspace::Workspace;

enum State {
    Waiting,
    Loading,
    Ready(Listing),
    Failed(String),
    /// The Explorer's own connection needs the user.
    #[cfg(windows)]
    SignIn(String),
    Disconnected,
}

/// A question from `ssh`, being answered.
#[cfg(windows)]
struct PromptField {
    text: String,
    input: Entity<InputState>,
    reply: smol::channel::Sender<Option<String>>,
    _submit: Subscription,
}

pub(crate) struct RemoteExplorer {
    connection: Arc<SshConnection>,
    focus: FocusHandle,
    shell_directory: Option<RemotePath>,
    requested_directory: Option<RemotePath>,
    /// The sidebar has shown it.
    activated: bool,
    #[cfg(windows)]
    prompt: Option<PromptField>,
    #[cfg(windows)]
    prompts: Option<Task<()>>,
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
            activated: false,
            #[cfg(windows)]
            prompt: None,
            #[cfg(windows)]
            prompts: None,
            show_hidden: false,
            workspace: None,
            state: State::Waiting,
            request: None,
        }
    }

    pub(crate) fn activate(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.activated = true;
        // Without a shared connection, wait until the login is known to be done.
        let ready = cfg!(unix) || self.shell_directory.is_some();
        if ready && matches!(self.state, State::Waiting) {
            self.load(self.shell_directory.clone(), window, cx);
        }
    }

    pub(crate) fn follow_directory(
        &mut self,
        path: RemotePath,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.shell_directory.as_ref() == Some(&path) {
            return;
        }
        self.shell_directory = Some(path.clone());
        let follow = match self.state {
            State::Waiting => self.activated,
            State::Disconnected => false,
            #[cfg(windows)]
            State::SignIn(_) => false,
            _ => true,
        };
        if follow {
            self.load(Some(path), window, cx);
        }
    }

    pub(crate) fn disconnect(&mut self, cx: &mut Context<Self>) {
        self.request = None;
        #[cfg(windows)]
        {
            self.prompt = None;
            self.prompts = None;
        }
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

    fn load(&mut self, directory: Option<RemotePath>, window: &mut Window, cx: &mut Context<Self>) {
        let connection = self.connection.clone();
        #[cfg(unix)]
        let listing = connection.list(directory.clone());
        #[cfg(windows)]
        let listing = connection.list(directory.clone(), None);
        self.show(directory, listing, window, cx);
    }

    /// Load again, this time letting `ssh` ask for what it needs.
    #[cfg(windows)]
    fn sign_in(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (questions, asked) = smol::channel::bounded::<Prompt>(1);
        self.prompts = Some(cx.spawn_in(window, async move |this, cx| {
            while let Ok(question) = asked.recv().await {
                let shown = this.update_in(cx, |this, window, cx| {
                    this.show_prompt(question, window, cx)
                });
                if shown.is_err() {
                    break;
                }
            }
        }));
        let directory = self.shell_directory.clone();
        let listing = self
            .connection
            .clone()
            .list(directory.clone(), Some(questions));
        self.show(directory, listing, window, cx);
    }

    #[cfg(windows)]
    fn show_prompt(&mut self, prompt: Prompt, window: &mut Window, cx: &mut Context<Self>) {
        // A yes/no question about a host key is not a secret.
        let secret = !prompt.text.contains("(yes/no");
        let input = cx.new(|cx| {
            let mut state = InputState::new(window, cx);
            state.set_masked(secret, window, cx);
            state
        });
        let submit = cx.subscribe_in(&input, window, |this, _, event: &InputEvent, window, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                this.answer(true, window, cx);
            }
        });
        input.update(cx, |input, cx| input.focus(window, cx));
        self.prompt = Some(PromptField {
            text: prompt.text,
            input,
            reply: prompt.reply,
            _submit: submit,
        });
        cx.notify();
    }

    #[cfg(windows)]
    fn answer(&mut self, accept: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(field) = self.prompt.take() else {
            return;
        };
        let answer = accept.then(|| field.input.read(cx).value().to_string());
        let _ = field.reply.try_send(answer);
        window.focus(&self.focus, cx);
        cx.notify();
    }

    fn show(
        &mut self,
        directory: Option<RemotePath>,
        listing: impl Future<Output = Result<Listing, ListError>> + Send + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.requested_directory = directory;
        self.state = State::Loading;
        self.request = Some(cx.spawn_in(window, async move |this, cx| {
            let listing = cx.background_executor().spawn(listing).await;
            let _ = this.update_in(cx, |this, _, cx| {
                #[cfg(windows)]
                {
                    this.prompt = None;
                }
                this.state = match listing {
                    Ok(listing) => State::Ready(listing),
                    Err(ListError::Failed(message)) => State::Failed(message),
                    #[cfg(windows)]
                    Err(ListError::SignIn(reason)) => State::SignIn(reason),
                };
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn directory(&self) -> Option<&RemotePath> {
        match &self.state {
            State::Ready(listing) => Some(&listing.directory),
            _ => self.requested_directory.as_ref(),
        }
    }

    fn can_refresh(&self) -> bool {
        matches!(self.state, State::Ready(_) | State::Failed(_))
    }

    fn refresh(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.can_refresh() {
            self.load(self.directory().cloned(), window, cx);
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
        entry: Option<(&RemotePath, bool)>,
        view: &WeakEntity<Self>,
    ) -> PopupMenu {
        let mut menu = menu.min_w(px(204.));
        if let Some((path, is_directory)) = entry {
            if is_directory {
                menu = menu.item(open_directory_item(
                    "Open Folder",
                    Glyph::FolderOpen,
                    Some(path.clone()),
                    view,
                ));
            }
            if let Some(name) = path.file_name() {
                menu = menu.item(copy_item("Copy Name", name));
            }
            menu = menu
                .item(copy_item("Copy Path", path.as_bytes()))
                .separator();
        } else {
            if let Some(directory) = self.directory() {
                menu = menu.item(copy_item("Copy Folder Path", directory.as_bytes()));
            }
            if self.can_refresh() {
                if let Some(parent) = self.directory().and_then(RemotePath::parent) {
                    menu = menu.item(open_directory_item(
                        "Go to Parent Folder",
                        Glyph::ArrowUp,
                        Some(parent),
                        view,
                    ));
                }
                if let Some(path) = &self.shell_directory
                    && self.directory() != Some(path)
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

fn copy_item(label: &'static str, value: &[u8]) -> PopupMenuItem {
    let value = std::str::from_utf8(value).ok().map(str::to_owned);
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
    path: Option<RemotePath>,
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
        let directory = self.directory();
        let path = directory.map_or_else(|| "Home".into(), |path| display(path.as_bytes()));
        let parent = directory.and_then(RemotePath::parent);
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
            // Windows: the shell of this session has not reported a folder yet.
            #[cfg(windows)]
            State::Waiting => {
                v_flex()
                    .child(status("Waiting for the SSH login…".into()))
                    .child(
                        h_flex().px_3().child(
                            Button::new("ssh-load")
                                .label("Load Files")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.load(this.shell_directory.clone(), window, cx)
                                })),
                        ),
                    )
                    .into_any_element()
            }
            #[cfg(unix)]
            State::Waiting => status("Loading remote directory…".into()).into_any_element(),
            State::Loading => status("Loading remote directory…".into()).into_any_element(),
            #[cfg(windows)]
            State::SignIn(reason) => v_flex()
                .child(status("The file list needs its own SSH sign-in.".into()))
                .child(status(display(reason.as_bytes())).text_xs())
                .child(
                    h_flex().px_3().child(
                        Button::new("ssh-sign-in")
                            .label("Sign In")
                            .primary()
                            .on_click(cx.listener(|this, _, window, cx| this.sign_in(window, cx))),
                    ),
                )
                .into_any_element(),
            State::Failed(message) => status(message.clone()).into_any_element(),
            State::Disconnected => status("SSH disconnected".into()).into_any_element(),
            State::Ready(listing) => {
                let entries = listing
                    .entries
                    .iter()
                    .filter(|entry| self.show_hidden || !entry.name.starts_with(b"."));
                let empty = entries.clone().next().is_none();
                v_flex()
                    .id("ssh-directory-entries")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px_1()
                    .children(entries.map(|entry| {
                        let label = display(&entry.name);
                        let path = listing.directory.join(&entry.name);
                        let is_directory = entry.directory;
                        // Escaped, so names that differ in any byte differ here.
                        let id = format!("ssh-entry {:?}", path.as_bytes());
                        let row = h_flex()
                            .id(ElementId::Name(id.into()))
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
            .children(self.prompt_field(cx))
            .child(body)
    }
}

impl RemoteExplorer {
    #[cfg(unix)]
    fn prompt_field(&self, _: &mut Context<Self>) -> Option<Div> {
        None
    }

    #[cfg(windows)]
    fn prompt_field(&self, cx: &mut Context<Self>) -> Option<Div> {
        let field = self.prompt.as_ref()?;
        let text: String = field
            .text
            .chars()
            .filter(|c| *c == '\n' || !c.is_control())
            .collect();
        Some(
            v_flex()
                .flex_none()
                .px_3()
                .py_2()
                .gap_2()
                .child(div().text_sm().child(text))
                .child(Input::new(&field.input))
                .child(
                    h_flex()
                        .gap_2()
                        .child(Button::new("ssh-answer").label("OK").primary().on_click(
                            cx.listener(|this, _, window, cx| this.answer(true, window, cx)),
                        ))
                        .child(Button::new("ssh-dismiss").label("Cancel").ghost().on_click(
                            cx.listener(|this, _, window, cx| this.answer(false, window, cx)),
                        )),
                ),
        )
    }
}
