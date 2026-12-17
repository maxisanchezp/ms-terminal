//! Git UI: the read-only diff tab and the git panel.

mod diff_view;
mod model;
mod panel;

pub(crate) use diff_view::diff_title;
pub use diff_view::{DiffView, DiffViewEvent};
pub use panel::{GitAction, GitPanel};

pub(crate) fn change_color(change: ms_git::Change, cx: &gpui_kit::App) -> gpui_kit::Hsla {
    use gpui_kit::component::ActiveTheme as _;
    let theme = cx.theme();
    match change {
        ms_git::Change::Added => theme.success,
        ms_git::Change::Deleted => theme.danger,
        _ => theme.warning,
    }
}
