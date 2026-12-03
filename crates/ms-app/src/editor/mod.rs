//! Editor tabs: a gpui-kit `Editor` wrapped as a dock panel.

mod buffer;
mod occurrence;
mod view;

pub use view::{EditorView, EditorViewEvent, apply_settings_to_all};
