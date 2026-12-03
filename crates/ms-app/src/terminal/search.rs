//! The scrollback search bar: a slim overlay at the top-right of the terminal.
//!
//! The bar root carries the `TerminalSearch` key context. The input router
//! treats it like the project-search tab: its `Input` is not an overlay, app
//! shortcuts still dispatch, and nothing typed there is ever encoded for the
//! PTY. While it has focus the terminal grid does not, so the grid's input
//! handler (IME, plain text) is not registered either.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Escape, Input, InputEvent, InputState};
use gpui_kit::component::{ActiveTheme as _, Selectable as _, Sizable as _, h_flex};
use gpui_kit::*;

use super::view::TerminalView;
use crate::actions::terminal as term_actions;

/// What the bar says about the last search.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum SearchStatus {
    #[default]
    Idle,
    NoMatches,
    InvalidPattern,
}

/// Status after a search. An empty query is "nothing to do", not "no matches".
pub(super) fn status_after(found: bool, query_empty: bool, pattern_valid: bool) -> SearchStatus {
    if found || query_empty {
        SearchStatus::Idle
    } else if !pattern_valid {
        SearchStatus::InvalidPattern
    } else {
        SearchStatus::NoMatches
    }
}

pub(super) fn status_text(status: SearchStatus) -> Option<&'static str> {
    match status {
        SearchStatus::Idle => None,
        SearchStatus::NoMatches => Some("No matches"),
        SearchStatus::InvalidPattern => Some("Invalid pattern"),
    }
}

pub(super) struct SearchBar {
    pub(super) input: Entity<InputState>,
    pub(super) regex: bool,
    pub(super) status: SearchStatus,
    _subscriptions: Vec<Subscription>,
}

impl SearchBar {
    pub(super) fn new(window: &mut Window, cx: &mut Context<TerminalView>) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Find in scrollback"));
        let subscriptions = vec![cx.subscribe_in(
            &input,
            window,
            |this: &mut TerminalView, _, event: &InputEvent, _, cx| match event {
                // Enter goes to the older match, Shift+Enter to the newer one.
                InputEvent::PressEnter { shift, .. } => this.run_search(*shift, cx),
                // Editing makes a "No matches" verdict stale.
                InputEvent::Change => this.search_edited(cx),
                _ => {}
            },
        )];
        Self {
            input,
            regex: false,
            status: SearchStatus::Idle,
            _subscriptions: subscriptions,
        }
    }

    /// Focus the input with its text selected.
    pub(super) fn focus_and_select(&self, window: &mut Window, cx: &mut App) {
        self.input.update(cx, |input, cx| {
            input.focus(window, cx);
            let end = input.value().len();
            input.set_selected_range(0..end, cx);
        });
    }

    pub(super) fn render(&self, cx: &mut Context<TerminalView>) -> AnyElement {
        let theme = cx.theme();
        let status = status_text(self.status).map(|text| {
            let colour = match self.status {
                SearchStatus::InvalidPattern => theme.danger,
                _ => theme.muted_foreground,
            };
            div()
                .flex_shrink_0()
                .text_xs()
                .text_color(colour)
                .child(text)
        });
        h_flex()
            .id("terminal-search")
            .key_context("TerminalSearch")
            // The bar sits over the grid: pointer events must not reach it.
            .occlude()
            .absolute()
            .top_2()
            .right_4()
            .w(px(320.))
            .gap_1()
            .px_1p5()
            .py_1()
            .items_center()
            .rounded_md()
            .border_1()
            .border_color(theme.border)
            .bg(theme.background)
            .shadow_md()
            // Terminal actions reaching the bar act on the input, never on the
            // terminal behind it.
            .on_action(cx.listener(|this, _: &Escape, window, cx| this.close_search(window, cx)))
            .on_action(cx.listener(|this, _: &term_actions::Copy, _, cx| this.search_copy(cx)))
            .on_action(cx.listener(|this, _: &term_actions::Paste, window, cx| {
                this.search_paste(window, cx)
            }))
            .on_action(cx.listener(|_, _: &term_actions::Clear, _, _| {}))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(Input::new(&self.input).small()),
            )
            .children(status)
            .child(
                Button::new("terminal-search-regex")
                    .label(".*")
                    .ghost()
                    .small()
                    .selected(self.regex)
                    .tooltip(if self.regex {
                        "Regular expression: on"
                    } else {
                        "Regular expression: off"
                    })
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.toggle_search_regex(window, cx);
                    })),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    // `gpui_kit::*` also exports a `test` attribute macro; keep the std one.
    use std::prelude::v1::test;

    #[test]
    fn found_or_empty_is_idle() {
        assert_eq!(status_after(true, false, true), SearchStatus::Idle);
        assert_eq!(status_after(false, true, true), SearchStatus::Idle);
        assert_eq!(status_text(SearchStatus::Idle), None);
    }

    #[test]
    fn not_found_says_no_matches() {
        let s = status_after(false, false, true);
        assert_eq!(s, SearchStatus::NoMatches);
        assert_eq!(status_text(s), Some("No matches"));
    }

    #[test]
    fn invalid_regex_says_invalid_pattern() {
        let s = status_after(false, false, false);
        assert_eq!(s, SearchStatus::InvalidPattern);
        assert_eq!(status_text(s), Some("Invalid pattern"));
    }
}
