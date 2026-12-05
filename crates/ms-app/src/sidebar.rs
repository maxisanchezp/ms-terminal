//! The left sidebar: one panel at a time, the explorer or the git panel.
//! Not a dock item: the workspace shows or hides it beside the dock.

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::*;

use crate::explorer::view::ExplorerView;
use crate::git::GitPanel;
use crate::workspace_model::SidebarKind;

pub struct Sidebar {
    explorer: Entity<ExplorerView>,
    git: Entity<GitPanel>,
    kind: SidebarKind,
    /// Ancestor of whatever the sidebar shows.
    focus: FocusHandle,
}

impl Sidebar {
    pub fn new(
        explorer: Entity<ExplorerView>,
        git: Entity<GitPanel>,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            explorer,
            git,
            kind: SidebarKind::Explorer,
            focus: cx.focus_handle(),
        }
    }

    /// Show `shown` (the panel kind the workspace shows), or hide the sidebar
    /// with `None`. The git panel polls only while it is the panel shown.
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
        self.git
            .update(cx, |git, cx| git.set_shown(git_shown, window, cx));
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
        let body = match self.kind {
            SidebarKind::Explorer => self.explorer.clone().into_any_element(),
            SidebarKind::Git => self.git.clone().into_any_element(),
        };
        div()
            .track_focus(&self.focus)
            .size_full()
            .bg(theme.background)
            .border_r_1()
            .border_color(theme.border)
            .child(body)
    }
}
