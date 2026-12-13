//! The palette as a gpui-kit `Command` inside a dialog (map §7).
//!
//! gpui-kit's own filter is substring-only, so the list is built with
//! `filterable(false)`: on every query change we re-rank with `fuzzy::rank`
//! and rebuild the items. Row `n` of the list is `ranked[n]` of `items`.

use std::cell::Cell;

use gpui_kit::component::command::{Command, CommandItem, CommandState};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::{ActiveTheme as _, WindowExt as _};
use gpui_kit::*;
use ms_config::config_dir;
use ms_theme::ThemeDef;

use super::fuzzy::rank;
use crate::app_state::{AppState, write_setting_theme};
use crate::input_router::TerminalRegistry;
use crate::theme_apply::apply_theme;

/// The command that opens this palette; listing it would be pointless.
const TOGGLE_ID: &str = "command_palette::Toggle";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Commands,
    Themes,
}

/// One list row: what is searched and shown, and what confirming it does.
struct Row {
    title: String,
    /// Command id, or the theme name in theme mode.
    id: String,
    /// Display form of the first keystroke bound to it.
    hint: Option<String>,
}

pub struct CommandPalette {
    state: Entity<CommandState>,
    mode: Mode,
    rows: Vec<Row>,
    /// `(title, id)` of every row, the shape `rank` takes.
    haystack: Vec<(String, String)>,
    /// Indices into `rows`, best match first.
    ranked: Vec<usize>,
    /// Focus before the dialog took it; restored when the palette closes.
    prev_focus: Option<FocusHandle>,
    /// Whether `prev_focus` was a terminal (which may have exited meanwhile).
    prev_was_terminal: bool,
    /// Theme to go back to when the theme picker is dismissed.
    original_theme: ThemeDef,
    /// True once the theme choice is final: confirmed, or already reverted.
    settled: bool,
}

/// A theme preview must be undone when the palette goes away unless the
/// choice was confirmed (or was already undone).
fn should_revert(mode: Mode, settled: bool) -> bool {
    mode == Mode::Themes && !settled
}

/// The open palette, so `close` can revert a theme preview. Weak: the dialog
/// owns the palette.
struct ActivePalette(WeakEntity<CommandPalette>);

impl Global for ActivePalette {}

pub fn is_open(cx: &App) -> bool {
    cx.try_global::<ActivePalette>()
        .and_then(|active| active.0.upgrade())
        .is_some_and(|palette| !palette.read(cx).settled)
}

/// Close the open palette (if any), undoing an unconfirmed theme preview.
pub fn close(window: &mut Window, cx: &mut App) {
    if let Some(active) = cx.try_global::<ActivePalette>().and_then(|a| a.0.upgrade())
        && !active.read(cx).settled
    {
        active.update(cx, |palette, cx| palette.cancel(window, cx));
        window.close_dialog(cx);
    }
}

/// Open the palette as a dialog. Call before the dialog takes focus: the
/// focused element decides the context stack used to look up shortcuts.
pub fn open(mode: Mode, window: &mut Window, cx: &mut App) {
    if window.has_active_dialog(cx) {
        return;
    }
    let in_terminal = TerminalRegistry::focused_within(window, cx).is_some();
    let prev_focus = window.focused(cx);
    let state = cx.new(|cx| CommandState::new(window, cx));
    let model = CommandPalette::new(mode, in_terminal, prev_focus, state.clone(), cx);
    let palette = cx.new(|cx| {
        // Single source of truth for reverting: runs however the dialog closes.
        cx.on_release(|this: &mut CommandPalette, cx| this.revert_preview(cx))
            .detach();
        model
    });
    cx.set_global(ActivePalette(palette.downgrade()));
    let initial_focus = Cell::new(true);
    window.open_dialog(cx, move |dialog, window, cx| {
        if initial_focus.replace(false) {
            let state = state.clone();
            state.update(cx, |state, cx| state.focus(window, cx));
        }
        dialog
            .w(px(560.))
            .margin_top(px(80.))
            .bg(cx.theme().tokens.background)
            .border_color(cx.theme().border)
            .rounded(px(10.))
            .close_button(false)
            // A backdrop click would dismiss without reverting a theme preview.
            .overlay_closable(mode == Mode::Commands)
            // Runs on every close the dialog handles itself (Escape on the
            // dialog, backdrop). `revert_preview` is a no-op once settled.
            .on_close({
                let palette = palette.downgrade();
                move |_, _, cx| {
                    let _ = palette.update(cx, |p, cx| p.revert_preview(cx));
                }
            })
            .child(palette.clone())
    });
}

impl CommandPalette {
    fn new(
        mode: Mode,
        in_terminal: bool,
        prev_focus: Option<FocusHandle>,
        state: Entity<CommandState>,
        cx: &App,
    ) -> Self {
        let config = cx.global::<AppState>();
        let rows: Vec<Row> = match mode {
            Mode::Commands => {
                let stack: &[&str] = if in_terminal {
                    &["Workspace", "Terminal"]
                } else {
                    &["Workspace"]
                };
                config
                    .registry
                    .all()
                    .filter(|c| c.id != TOGGLE_ID && (in_terminal || c.id != "terminal::RenameTab"))
                    .map(|c| Row {
                        title: c.title.to_string(),
                        id: c.id.to_string(),
                        hint: config
                            .keymap
                            .get()
                            .keystrokes_for(c.id, stack)
                            .first()
                            .map(crate::keys::display_keystroke),
                    })
                    .collect()
            }
            Mode::Themes => config
                .themes
                .names()
                .into_iter()
                .map(|name| Row {
                    title: name.clone(),
                    id: name,
                    hint: None,
                })
                .collect(),
        };
        let haystack: Vec<(String, String)> = rows
            .iter()
            .map(|r| (r.title.clone(), r.id.clone()))
            .collect();
        let mut ranked = rank("", &haystack);
        if mode == Mode::Themes
            && let Some(position) = ranked.iter().position(|&i| rows[i].id == config.theme.name)
        {
            let active = ranked.remove(position);
            ranked.insert(0, active);
        }
        Self {
            state,
            mode,
            rows,
            haystack,
            ranked,
            prev_focus,
            prev_was_terminal: in_terminal,
            original_theme: config.theme.clone(),
            settled: false,
        }
    }

    fn row_at(&self, position: usize) -> Option<&Row> {
        self.rows.get(*self.ranked.get(position)?)
    }

    fn set_query(&mut self, query: &str, cx: &mut Context<Self>) {
        if self.settled {
            return;
        }
        self.ranked = rank(query, &self.haystack);
        // The list resets its highlight to the first row on a query change, and
        // may not report it (row 0 before and after), so preview it here.
        self.highlight(0, cx);
        cx.notify();
    }

    /// Theme mode: the highlight moved; show that theme live.
    fn highlight(&mut self, position: usize, cx: &mut Context<Self>) {
        if self.mode != Mode::Themes || self.settled {
            return;
        }
        let def = self
            .row_at(position)
            .map(|r| cx.global::<AppState>().themes.get_or_default(&r.id).clone())
            .unwrap_or_else(|| self.original_theme.clone());
        set_theme(def, cx);
    }

    fn confirm(&mut self, position: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.settled {
            return;
        }
        let Some(id) = self.row_at(position).map(|r| r.id.clone()) else {
            return;
        };
        let prev_focus = self.prev_focus.clone();
        let was_terminal = self.prev_was_terminal;
        self.settled = true;
        match self.mode {
            Mode::Themes => {
                let def = cx.global::<AppState>().themes.get_or_default(&id).clone();
                cx.global_mut::<AppState>().set_theme_name(&def.name);
                set_theme(def.clone(), cx);
                if let Err(message) = persist_theme(&def.name) {
                    window.push_notification(Notification::error(message), cx);
                }
                window.close_dialog(cx);
                restore_focus(prev_focus, was_terminal, None, window, cx);
            }
            Mode::Commands => {
                window.close_dialog(cx);
                restore_focus(prev_focus, was_terminal, Some(id), window, cx);
            }
        }
    }

    /// Put the original theme back unless the choice was confirmed.
    fn revert_preview(&mut self, cx: &mut App) {
        if should_revert(self.mode, self.settled) && cx.try_global::<AppState>().is_some() {
            set_theme(self.original_theme.clone(), cx);
        }
        self.settled = true;
    }

    /// Escape: leave the palette, undoing any theme preview.
    fn cancel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.revert_preview(cx);
        restore_focus(
            self.prev_focus.clone(),
            self.prev_was_terminal,
            None,
            window,
            cx,
        );
    }
}

/// Save the chosen theme to `settings.json`; the error is a notification text.
fn persist_theme(name: &str) -> Result<(), String> {
    let dir = config_dir().ok_or("no config directory — theme not saved")?;
    write_setting_theme(&dir, name).map_err(|e| format!("settings.json: {e} — theme not saved"))
}

/// Apply `def` to the whole app and make terminals repaint with it.
fn set_theme(def: ThemeDef, cx: &mut App) {
    let state = cx.global_mut::<AppState>();
    if state.theme == def {
        return;
    }
    state.theme = def.clone();
    let settings = state.settings.get().clone();
    apply_theme(&def, &settings, cx);
    TerminalRegistry::notify_all(cx);
}

/// Give focus back to the element that had it, then run `command` there.
/// Deferred so it lands after the dialog's own focus handling.
pub(crate) fn restore_focus(
    prev: Option<FocusHandle>,
    was_terminal: bool,
    command: Option<String>,
    window: &mut Window,
    cx: &mut App,
) {
    window.defer(cx, move |window, cx| {
        // A replacement dialog (such as the unsaved-work prompt) now owns focus.
        if window.has_active_dialog(cx) {
            return;
        }
        // A terminal that exited while the palette was open leaves a dead
        // handle; focus a live terminal instead of leaving the keyboard dead.
        let live = TerminalRegistry::live(cx);
        let stale = was_terminal
            && prev
                .as_ref()
                .is_some_and(|h| !live.iter().any(|t| t.focus_handle(cx) == *h));
        if stale {
            if let Some(t) = live.first() {
                let handle = t.focus_handle(cx);
                window.focus(&handle, cx);
            }
        } else if let Some(handle) = &prev {
            window.focus(handle, cx);
        }
        let Some(id) = command else { return };
        match cx.build_action(&id, None) {
            Ok(action) => window.dispatch_action(action, cx),
            Err(_) => {
                window.push_notification(Notification::error(format!("Unknown command: {id}")), cx)
            }
        }
    });
}

impl Render for CommandPalette {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let items = self
            .ranked
            .iter()
            .filter_map(|&i| self.rows.get(i))
            .map(|row| {
                let (title, hint) = (row.title.clone(), row.hint.clone());
                CommandItem::new().label(title.clone()).child(move |_, cx| {
                    div()
                        .flex()
                        .w_full()
                        .items_center()
                        .justify_between()
                        .gap_4()
                        .child(title.clone())
                        .children(hint.clone().map(|h| {
                            div()
                                .text_sm()
                                .text_color(cx.theme().muted_foreground)
                                .child(h)
                        }))
                })
            });
        // Weak: the callbacks live in `state`, which this palette owns; a strong
        // handle would make a cycle and leak both.
        let this = cx.weak_entity();
        let (on_query, on_select, on_confirm, on_cancel) =
            (this.clone(), this.clone(), this.clone(), this);
        Command::new(&self.state)
            .filterable(false)
            .bordered(false)
            .w_full()
            .placeholder(match self.mode {
                Mode::Commands => "Type a command...",
                Mode::Themes => "Select a theme...",
            })
            .items(items)
            .on_query(move |query, _, cx| {
                let _ = on_query.update(cx, |p, cx| p.set_query(query, cx));
            })
            .on_select(move |ix, _, cx| {
                let _ = on_select.update(cx, |p, cx| p.highlight(ix.row, cx));
            })
            .on_confirm(move |ix, window, cx| {
                let _ = on_confirm.update(cx, |p, cx| p.confirm(ix.row, window, cx));
            })
            .on_cancel(move |window, cx| {
                let _ = on_cancel.update(cx, |p, cx| p.cancel(window, cx));
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;

    #[test]
    fn only_unsettled_theme_previews_revert() {
        assert!(should_revert(Mode::Themes, false));
        assert!(!should_revert(Mode::Themes, true));
        assert!(!should_revert(Mode::Commands, false));
    }
}
