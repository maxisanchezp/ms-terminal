//! The workspace sidebar: one panel at a time, the explorer or the git panel.
//! Not a dock item: the workspace shows or hides it beside the dock.

use crate::actions::{usage, workspace as act};
use gpui_kit::assets::IconName as Glyph;
use gpui_kit::component::Icon;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{ContextMenuExt as _, PopupMenuItem};
use gpui_kit::component::{ActiveTheme as _, Selectable as _, h_flex, v_flex};
use gpui_kit::*;

use crate::explorer::view::ExplorerView;
use crate::git::GitPanel;
use crate::workspace::Workspace;
use crate::workspace_model::SidebarKind;

pub struct Sidebar {
    explorer: Entity<ExplorerView>,
    git: Entity<GitPanel>,
    kind: SidebarKind,
    /// Ancestor of whatever the sidebar shows.
    focus: FocusHandle,
    workspace: WeakEntity<Workspace>,
}

impl Sidebar {
    pub fn new(
        explorer: Entity<ExplorerView>,
        git: Entity<GitPanel>,
        cx: &mut Context<Self>,
        workspace: WeakEntity<Workspace>,
    ) -> Self {
        Self {
            explorer,
            git,
            kind: SidebarKind::Explorer,
            focus: cx.focus_handle(),
            workspace,
        }
    }

    /// Show `shown` (the panel kind the workspace shows), or hide the sidebar
    /// with `None`. Both panels use the Git status poll.
    pub fn set_shown(
        &mut self,
        shown: Option<SidebarKind>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(kind) = shown
            && self.kind != kind
        {
            self.kind = kind;
            cx.notify();
        }
        let git_shown = shown == Some(SidebarKind::Git);
        self.git.update(cx, |git, cx| {
            git.set_shown(git_shown, shown.is_some(), window, cx)
        });
    }

    pub fn kind(&self) -> SidebarKind {
        self.kind
    }

    /// Move keyboard focus into the panel being shown.
    pub fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        match self.kind {
            SidebarKind::Explorer => self.explorer.update(cx, |e, cx| e.focus(window, cx)),
            SidebarKind::Git => self.git.update(cx, |g, cx| g.focus(window, cx)),
        }
    }

    /// True when keyboard focus is anywhere inside the sidebar.
    pub fn has_focus_within(&self, window: &Window, cx: &App) -> bool {
        self.focus.contains_focused(window, cx)
    }
}

impl Render for Sidebar {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let workspace = self.workspace.clone();
        let explorer = self.explorer.downgrade();
        let body = match self.kind {
            SidebarKind::Explorer => self.explorer.clone().into_any_element(),
            SidebarKind::Git => self.git.clone().into_any_element(),
        };
        v_flex()
            .track_focus(&self.focus)
            .size_full()
            .bg(theme.background)
            .context_menu(move |menu, _, _| {
                let left = workspace.clone();
                let right = workspace.clone();
                let explorer = explorer.clone();
                menu.min_w(px(190.))
                    .item(
                        PopupMenuItem::new("Reveal in File Explorer")
                            .icon(Glyph::FolderOpen)
                            .on_click(move |_, _, cx| {
                                if let Some(explorer) = explorer.upgrade() {
                                    explorer.read(cx).open_folder_in_system(cx);
                                }
                            }),
                    )
                    .separator()
                    .item(
                        PopupMenuItem::new("Move sidebar to left")
                            .icon(Glyph::PanelLeft)
                            .on_click(move |_, _, cx| {
                                let _ = left.update(cx, |ws, cx| {
                                    ws.set_sidebar_position(ms_config::SidebarPosition::Left, cx)
                                });
                            }),
                    )
                    .item(
                        PopupMenuItem::new("Move sidebar to right")
                            .icon(Glyph::PanelRight)
                            .on_click(move |_, _, cx| {
                                let _ = right.update(cx, |ws, cx| {
                                    ws.set_sidebar_position(ms_config::SidebarPosition::Right, cx)
                                });
                            }),
                    )
            })
            .child(div().flex_1().min_h_0().overflow_hidden().child(body))
            .child(
                h_flex()
                    .bg(theme.sidebar)
                    .border_t_1()
                    .border_color(theme.sidebar_border)
                    .px_2()
                    .py_2()
                    .justify_around()
                    .flex_shrink_0()
                    .children(
                        [
                            (
                                "Files",
                                Glyph::Files,
                                Some(SidebarKind::Explorer),
                                act::ToggleExplorer.boxed_clone(),
                            ),
                            (
                                "Source control",
                                Glyph::GitBranch,
                                Some(SidebarKind::Git),
                                act::ToggleGitPanel.boxed_clone(),
                            ),
                            (
                                "AI Usage",
                                Glyph::ChartNoAxesColumn,
                                None,
                                usage::Open.boxed_clone(),
                            ),
                            (
                                "Settings",
                                Glyph::Settings2,
                                None,
                                act::ShowPreferences.boxed_clone(),
                            ),
                        ]
                        .map(|(label, icon, kind, action)| {
                            Button::new(label)
                                .accessibility_label(label)
                                .tooltip(label)
                                .icon(Icon::new(icon))
                                .ghost()
                                .size(px(32.))
                                .flex_none()
                                .selected(kind == Some(self.kind))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    if kind == Some(this.kind) {
                                        this.focus(window, cx);
                                        return;
                                    }
                                    window.dispatch_action(action.boxed_clone(), cx);
                                }))
                        }),
                    ),
            )
    }
}
