//! The command palette (Ctrl+Shift+P) and its theme-picker sub-mode.

mod fuzzy;
mod view;

pub(crate) use view::restore_focus;
pub use view::{Mode, close, is_open, open};
