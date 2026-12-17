//! A small dialog that asks for a file or folder name (New File, New Folder,
//! Rename). The name is checked against its parent folder on every keystroke;
//! Enter submits only a valid one, Escape cancels. At most one dialog is open
//! at a time, and the answer callback runs once, after the dialog has closed
//! and focus has gone back to where it was.

use std::ops::Range;
use std::path::{Path, PathBuf};

use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{ActiveTheme as _, WindowExt as _, v_flex};
use gpui_kit::*;
use ms_files::{NameError, validate_name};

/// What the dialog asks.
pub struct NamePrompt {
    pub title: SharedString,
    /// The text the field starts with (the current name, for a rename).
    pub initial: String,
    pub target: NameTarget,
}

pub enum NameTarget {
    Entry {
        parent: PathBuf,
        select_stem: bool,
    },
    TerminalTab,
    #[cfg(unix)]
    SshDestination,
}

impl NameTarget {
    fn error(&self, text: &str, initial: &str) -> Option<&'static str> {
        match self {
            Self::Entry { parent, .. } => check(parent, text, initial).err().map(error_text),
            Self::TerminalTab => None,
            #[cfg(unix)]
            Self::SshDestination => crate::ssh::validate_destination(text).err(),
        }
    }
}

/// The byte range of `name` before its last `.`, or all of it when there is
/// no `.` or the only one starts the name (a dotfile).
pub fn stem_range(name: &str) -> Range<usize> {
    match name.rfind('.') {
        Some(i) if i > 0 => 0..i,
        _ => 0..name.len(),
    }
}

/// The line shown under the field for a rejected name.
fn error_text(error: NameError) -> &'static str {
    match error {
        NameError::Empty => "Enter a name",
        NameError::HasSlash => "Names can't contain /",
        NameError::Reserved => "That name is reserved",
        NameError::HasNul => "Names can't contain NUL",
        NameError::Exists => "A file or folder with that name already exists",
    }
}

/// `validate_name`, except that a rename may keep the name it started with.
fn check(parent: &Path, text: &str, initial: &str) -> Result<(), NameError> {
    match validate_name(parent, text) {
        Err(NameError::Exists) if text == initial => Ok(()),
        other => other,
    }
}

type OnSubmit = Box<dyn FnOnce(String, &mut Window, &mut App)>;

struct Pending {
    on_submit: OnSubmit,
    /// Focus before the dialog took it.
    prev: Option<FocusHandle>,
}

struct NameDialog {
    input: Entity<InputState>,
    target: NameTarget,
    initial: String,
    /// What is wrong with the text now. Shown once the user has typed.
    error: Option<&'static str>,
    typed: bool,
    pending: Option<Pending>,
    _input_events: Subscription,
}

/// Show the dialog. `on_submit` gets the accepted name. Returns false, without
/// calling `on_submit`, when another dialog is already open.
pub fn open(
    init: NamePrompt,
    window: &mut Window,
    cx: &mut App,
    on_submit: impl FnOnce(String, &mut Window, &mut App) + 'static,
) -> bool {
    if window.has_active_dialog(cx) {
        return false;
    }
    let NamePrompt {
        title,
        initial,
        target,
    } = init;
    let prev = window.focused(cx);
    let selection = match &target {
        NameTarget::TerminalTab => Some(0..initial.len()),
        NameTarget::Entry {
            select_stem: true, ..
        } => Some(stem_range(&initial)),
        _ => None,
    };
    let dialog = cx.new(|cx| {
        NameDialog::new(
            initial,
            target,
            Pending {
                on_submit: Box::new(on_submit),
                prev,
            },
            window,
            cx,
        )
    });
    let focus_once = std::cell::Cell::new(true);
    window.open_dialog(cx, move |builder, window, cx| {
        if focus_once.replace(false) {
            let input = dialog.read(cx).input.clone();
            input.update(cx, |input, cx| {
                input.focus(window, cx);
                if let Some(range) = selection.clone() {
                    input.set_selected_range(range, cx);
                }
            });
        }
        builder
            .w(px(420.))
            .margin_top(px(80.))
            .close_button(false)
            .overlay_closable(false)
            .title(title.clone())
            // Enter is handled by the field, not by the dialog.
            .on_ok(|_, _, _| false)
            // Escape (and any other close the dialog handles itself).
            .on_close({
                let dialog = dialog.downgrade();
                move |_, window, cx| {
                    let _ = dialog.update(cx, |d, cx| d.finish(None, window, cx));
                }
            })
            .child(dialog.clone())
    });
    true
}

impl NameDialog {
    fn new(
        initial: String,
        target: NameTarget,
        pending: Pending,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let input = cx.new(|cx| {
            let placeholder = match target {
                #[cfg(unix)]
                NameTarget::SshDestination => "user@host or SSH config alias",
                _ => "Name",
            };
            let mut state = InputState::new(window, cx).placeholder(placeholder);
            state.set_value(initial.clone(), window, cx);
            state
        });
        let events =
            cx.subscribe_in(
                &input,
                window,
                |this, _, event: &InputEvent, window, cx| match event {
                    InputEvent::Change => this.revalidate(cx),
                    InputEvent::PressEnter { .. } => this.submit(window, cx),
                    _ => {}
                },
            );
        let error = target.error(&initial, &initial);
        Self {
            input,
            target,
            initial,
            error,
            typed: false,
            pending: Some(pending),
            _input_events: events,
        }
    }

    fn text(&self, cx: &App) -> String {
        self.input.read(cx).value().to_string()
    }

    fn revalidate(&mut self, cx: &mut Context<Self>) {
        let text = self.text(cx);
        self.error = self.target.error(&text, &self.initial);
        self.typed = true;
        cx.notify();
    }

    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.text(cx);
        match self.target.error(&text, &self.initial) {
            None => {
                self.finish(Some(text), window, cx);
                window.close_dialog(cx);
            }
            Some(error) => {
                self.error = Some(error);
                self.typed = true;
                cx.notify();
            }
        }
    }

    /// Hand focus back, then run the answer. Runs once however the dialog ends.
    fn finish(&mut self, name: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(pending) = self.pending.take() else {
            return;
        };
        window.defer(cx, move |window, cx| {
            if let Some(prev) = &pending.prev {
                window.focus(prev, cx);
            }
            if let Some(name) = name {
                (pending.on_submit)(name, window, cx);
            }
        });
    }
}

impl Render for NameDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let message = self
            .error
            .filter(|_| self.typed)
            .map(str::to_owned)
            .unwrap_or_else(|| {
                if matches!(self.target, NameTarget::TerminalTab) {
                    "Leave blank to use the shell title.".to_string()
                } else {
                    String::new()
                }
            });
        v_flex().gap_1().child(Input::new(&self.input)).child(
            div()
                .h(px(18.))
                .text_sm()
                .text_color(if self.error.is_some() && self.typed {
                    cx.theme().danger
                } else {
                    cx.theme().muted_foreground
                })
                .child(message),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;

    #[test]
    fn stem_range_stops_before_last_dot() {
        assert_eq!(stem_range("main.rs"), 0..4);
        assert_eq!(stem_range("a.tar.gz"), 0..5);
    }

    #[test]
    fn stem_range_selects_whole_dotfile_or_extensionless() {
        assert_eq!(stem_range(".env"), 0..4);
        assert_eq!(stem_range("Makefile"), 0..8);
    }

    #[test]
    fn every_error_has_its_text() {
        assert_eq!(error_text(NameError::Empty), "Enter a name");
        assert_eq!(error_text(NameError::HasSlash), "Names can't contain /");
        assert_eq!(error_text(NameError::Reserved), "That name is reserved");
        assert_eq!(error_text(NameError::HasNul), "Names can't contain NUL");
        assert_eq!(
            error_text(NameError::Exists),
            "A file or folder with that name already exists"
        );
    }

    #[test]
    fn a_rename_may_keep_its_own_name_but_not_take_another() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.rs"), "").unwrap();
        std::fs::write(dir.path().join("b.rs"), "").unwrap();
        assert_eq!(check(dir.path(), "a.rs", "a.rs"), Ok(()));
        assert_eq!(check(dir.path(), "b.rs", "a.rs"), Err(NameError::Exists));
        assert_eq!(check(dir.path(), "a.rs", ""), Err(NameError::Exists));
        assert_eq!(check(dir.path(), "", ""), Err(NameError::Empty));
        assert_eq!(check(dir.path(), "c.rs", "a.rs"), Ok(()));
    }
}
