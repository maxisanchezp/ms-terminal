//! A small modal question with buttons (Save / Don't Save / Cancel, ...).
//!
//! The buttons are focusable (Tab cycles inside the dialog) and Enter presses
//! the focused one. Escape is Cancel. At most one prompt is open at a time.
//! The answer callback runs exactly once, after the dialog has closed and
//! focus has gone back to where it was.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{ActiveTheme as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::*;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Primary,
    Plain,
    /// Throws something away.
    Danger,
}

#[derive(Clone)]
pub struct Prompt {
    pub title: String,
    pub lines: Vec<String>,
    pub buttons: Vec<(&'static str, Kind)>,
    /// Button that has focus when the dialog opens.
    pub initial_focus: usize,
}

type OnDone = Box<dyn FnOnce(Option<usize>, &mut Window, &mut App)>;

struct Pending {
    on_done: OnDone,
    /// Focus before the dialog took it.
    prev: Option<FocusHandle>,
}

type Slot = Rc<RefCell<Option<Pending>>>;

struct OpenFlag(bool);

impl Global for OpenFlag {}

/// Dropped with the dialog; its release is the last-resort cleanup.
struct Guard;

/// True while a prompt is on screen.
pub fn is_open(cx: &App) -> bool {
    cx.try_global::<OpenFlag>().is_some_and(|f| f.0)
}

/// Show `prompt`. `on_done` gets the pressed button's index, or `None` for
/// Escape (or the dialog going away). Returns false, without calling
/// `on_done`, when another prompt is already open.
pub fn open(
    prompt: Prompt,
    window: &mut Window,
    cx: &mut App,
    on_done: impl FnOnce(Option<usize>, &mut Window, &mut App) + 'static,
) -> bool {
    if is_open(cx) {
        return false;
    }
    cx.set_global(OpenFlag(true));
    let slot: Slot = Rc::new(RefCell::new(Some(Pending {
        on_done: Box::new(on_done),
        prev: window.focused(cx),
    })));
    let handles: Vec<FocusHandle> = prompt.buttons.iter().map(|_| cx.focus_handle()).collect();

    let guard = cx.new(|_| Guard);
    let release_slot = slot.clone();
    cx.observe_release(&guard, move |_, cx| {
        // Already answered: the flag may belong to a newer prompt by now.
        let Some(pending) = release_slot.borrow_mut().take() else {
            return;
        };
        cx.set_global(OpenFlag(false));
        cx.defer(move |cx| {
            if let Some(handle) = cx.windows().first().copied() {
                let _ = handle.update(cx, |_, window, cx| (pending.on_done)(None, window, cx));
            }
        });
    })
    .detach();

    let focus_once = Cell::new(true);
    window.open_dialog(cx, move |dialog, window, cx| {
        let _alive = &guard;
        if focus_once.replace(false)
            && let Some(handle) = handles.get(prompt.initial_focus)
        {
            window.focus(handle, cx);
        }
        let muted = cx.theme().muted_foreground;
        let buttons = prompt.buttons.iter().enumerate().map(|(i, (label, kind))| {
            let slot = slot.clone();
            let button = Button::new(("prompt-button", i))
                .label(*label)
                .track_focus(&handles[i])
                .on_click(move |_, window, cx| {
                    answer(&slot, Some(i), window, cx);
                    window.close_dialog(cx);
                });
            match kind {
                Kind::Primary => button.primary(),
                Kind::Plain => button,
                Kind::Danger => button.danger(),
            }
        });
        let cancel_slot = slot.clone();
        dialog
            .w(px(460.))
            .close_button(false)
            .overlay_closable(false)
            .title(prompt.title.clone())
            .child(
                v_flex().gap_1().children(
                    prompt
                        .lines
                        .iter()
                        .map(|l| div().text_color(muted).child(l.clone())),
                ),
            )
            .footer(h_flex().gap_2().justify_end().children(buttons))
            // Enter on the dialog itself must not pick a button for the user.
            .on_ok(|_, _, _| false)
            .on_cancel(move |_, window, cx| {
                answer(&cancel_slot, None, window, cx);
                true
            })
    });
    true
}

/// Record the answer: run the callback once, after focus is back.
fn answer(slot: &Slot, choice: Option<usize>, window: &mut Window, cx: &mut App) {
    let Some(pending) = slot.borrow_mut().take() else {
        return;
    };
    cx.set_global(OpenFlag(false));
    window.defer(cx, move |window, cx| {
        if let Some(prev) = &pending.prev {
            window.focus(prev, cx);
        }
        (pending.on_done)(choice, window, cx);
    });
}
