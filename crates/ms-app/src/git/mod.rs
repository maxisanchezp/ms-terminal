//! Git UI: the read-only diff tab and the git panel.

mod diff_view;
mod model;
mod panel;

pub use diff_view::{DiffView, DiffViewEvent};
pub use panel::{GitAction, GitPanel};
