//! Editor tabs: a gpui-kit `Editor` wrapped as a dock panel.

mod banner;
mod buffer;
mod conflict;
mod occurrence;
pub mod prompt;
mod sync;
mod view;
mod watch;

pub use sync::SaveResult;
pub use view::{EditorView, EditorViewEvent, apply_settings_to_all};
