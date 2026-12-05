//! The left sidebar: one panel at a time, the explorer or the git panel.
//! Not a dock item: the workspace shows or hides it beside the dock.

use gpui_kit::component::{ActiveTheme as _, h_flex};
use gpui_kit::*;

use crate::explorer::view::ExplorerView;
use crate::workspace_model::SidebarKind;

pub struct Sidebar {
    explorer: Entity<ExplorerView>,
    kind: SidebarKind,
    /// Ancestor of whatever the sidebar shows; the git placeholder focuses it.
    focus: FocusHandle,
}

impl Sidebar {
    pub fn new(explorer: Entity<ExplorerView>, cx: &mut Context<Self>) -> Self {
        Self {
            explorer,
            kind: SidebarKind::Explorer,
            focus: cx.focus_handle(),
        }
    }

    pub fn set_kind(&mut self, kind: SidebarKind, cx: &mut Context<Self>) {
        if self.kind != kind {
            self.kind = kind;
            cx.notify();
        }
    }

    /// Move keyboard focus into the panel being shown.
    pub fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        match self.kind {
            SidebarKind::Explorer => self.explorer.update(cx, |e, cx| e.focus(window, cx)),
            SidebarKind::Git => window.focus(&self.focus, cx),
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
            // Replaced by the git panel in a later task.
            SidebarKind::Git => h_flex()
                .size_full()
                .justify_center()
                .pt_6()
                .text_color(theme.muted_foreground)
                .child("Git panel is not available yet")
                .into_any_element(),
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
