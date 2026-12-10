//! The non-blocking strip above an editor when its file changed or vanished
//! on disk.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{ActiveTheme as _, Sizable as _, h_flex};
use gpui_kit::*;
use ms_files::DiskState;

use super::view::EditorView;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Banner {
    /// The file changed on disk while the buffer has unsaved edits. Holds
    /// what was seen, so "Keep mine" can accept it as the known state.
    Changed {
        state: DiskState,
        hash: Option<u64>,
    },
    Deleted,
}

impl Banner {
    pub fn message(&self) -> &'static str {
        match self {
            Banner::Changed { .. } => "File changed on disk",
            Banner::Deleted => "File deleted on disk",
        }
    }
}

pub fn render(banner: &Banner, cx: &mut Context<EditorView>) -> AnyElement {
    let theme = cx.theme();
    let strip = h_flex()
        .w_full()
        .flex_none()
        .gap_2()
        .px_3()
        .py_1()
        .items_center()
        .bg(theme.warning)
        .text_color(theme.warning_foreground)
        .child(div().flex_1().child(banner.message()));
    match banner {
        Banner::Deleted => strip.into_any_element(),
        Banner::Changed { .. } => strip
            .child(
                Button::new("banner-reload")
                    .label("Reload (discard mine)")
                    .small()
                    .danger()
                    .on_click(
                        cx.listener(|this, _, window, cx| this.reload_discarding(window, cx)),
                    ),
            )
            .child(
                Button::new("banner-keep")
                    .label("Keep mine")
                    .small()
                    .on_click(cx.listener(|this, _, window, cx| this.keep_mine(window, cx))),
            )
            .into_any_element(),
    }
}

/// Whether closing or quitting would lose work: unsaved edits, or a buffer
/// whose file was deleted on disk (the buffer is then the only copy).
pub fn is_unsaved_work(dirty: bool, banner: Option<&Banner>) -> bool {
    dirty || banner == Some(&Banner::Deleted)
}

#[cfg(test)]
mod tests {
    use super::*;
    // `gpui_kit::*` also exports a `test` attribute macro; keep the std one.
    use std::prelude::v1::test;

    #[test]
    fn messages_match_the_spec() {
        let changed = Banner::Changed {
            state: DiskState {
                mtime: None,
                len: 0,
            },
            hash: None,
        };
        assert_eq!(changed.message(), "File changed on disk");
        assert_eq!(Banner::Deleted.message(), "File deleted on disk");
    }

    #[test]
    fn dirty_buffer_is_unsaved_work() {
        assert!(is_unsaved_work(true, None));
    }

    #[test]
    fn clean_buffer_with_deleted_file_is_unsaved_work() {
        assert!(is_unsaved_work(false, Some(&Banner::Deleted)));
    }

    #[test]
    fn clean_buffer_is_not_unsaved_work() {
        assert!(!is_unsaved_work(false, None));
        let changed = Banner::Changed {
            state: DiskState {
                mtime: None,
                len: 0,
            },
            hash: None,
        };
        // Clean + changed on disk cannot normally show; the disk has the copy.
        assert!(!is_unsaved_work(false, Some(&changed)));
    }
}
