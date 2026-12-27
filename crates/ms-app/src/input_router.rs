//! Our keymap is authoritative for every keystroke.
//!
//! One app-level interceptor (`cx.intercept_keystrokes`) runs before GPUI's own
//! keymap, so gpui-kit's Root bindings (Tab, Shift-Tab, Ctrl-C) never see keys
//! meant for the shell. See `route` for the decision table.

use gpui_kit::component::WindowExt as _;
use gpui_kit::component::notification::Notification;
use gpui_kit::*;
use ms_keymap::Keymap;
use ms_term_core::{TermMode, encode_key};

use crate::app_state::AppState;
use crate::keys::{is_text_input, to_ms_keystroke};
use crate::terminal::TerminalView;

/// Contexts that belong to this app, outermost first.
const OURS: [&str; 9] = [
    "Workspace",
    "Editor",
    "Terminal",
    "TerminalSearch",
    "ProjectSearch",
    "Explorer",
    "GitPanel",
    "GitDiff",
    "UsageView",
];

/// Contexts of gpui-kit that sit above the focused view and are NOT overlays.
/// Only gpui-base's `Root` (gpui-base-0.11.0/src/root.rs:12, applied at :285)
/// exists: no dock, tab-panel or title-bar element sets a key context (searched
/// gpui-base `dock/`, gpui-component `dock/`, `tab/`, `title_bar.rs`).
const KIT_ALLOWED: [&str; 1] = ["Root"];

/// What the interceptor does with one keystroke.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Route {
    /// An overlay (palette, dialog, ...) owns the key; do nothing (except the palette toggle).
    Ignore,
    /// Our keymap bound it: dispatch this action id and stop propagation.
    Dispatch(String),
    /// Unbound key in a terminal: write these bytes to the PTY and stop propagation.
    Write(Vec<u8>),
    /// Escape while the terminal holds IME preedit: clear the preedit and do
    /// not send Escape to the program.
    ClearPreedit,
    /// Leave it to GPUI: no stop. Text arrives later via the input handler.
    Propagate,
}

/// What the interceptor does with an app toggle while a dialog is open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DialogToggle {
    /// No dialog is in the way: dispatch the action as usual.
    Normal,
    /// The palette toggle with the palette open: close it.
    ClosePalette,
    /// The file-finder toggle with the picker open: close it.
    ClosePicker,
    /// The palette toggle with the picker open: close the picker, then open
    /// the palette. Dialogs never stack.
    PickerToPalette,
    /// Drop the key: a question about unsaved work, or another dialog, is up.
    Swallow,
}

/// Decide `action` (an app toggle) while dialogs may be open.
pub fn dialog_toggle(
    action: &str,
    overlay_open: bool,
    picker_open: bool,
    palette_open: bool,
) -> DialogToggle {
    const PALETTE: &str = "command_palette::Toggle";
    const PICKER: &str = "file_finder::Toggle";
    if !overlay_open || (action != PALETTE && action != PICKER) {
        return DialogToggle::Normal;
    }
    match (action, picker_open) {
        (PALETTE, true) => DialogToggle::PickerToPalette,
        (PALETTE, false) if palette_open => DialogToggle::ClosePalette,
        (_, true) => DialogToggle::ClosePicker,
        (_, false) => DialogToggle::Swallow,
    }
}

fn primary(ctx: &KeyContext) -> Option<&str> {
    ctx.primary().map(|e| e.key.as_ref())
}

/// Our contexts (`Workspace`, `Editor`, `Terminal`, `TerminalSearch`, `ProjectSearch`, `Explorer`, `GitPanel`, `GitDiff`, `UsageView`), in stack order (outer to inner).
pub fn context_stack(ctx: &[KeyContext]) -> Vec<&'static str> {
    ctx.iter()
        .filter_map(|c| {
            let name = primary(c)?;
            OURS.iter().find(|o| **o == name).copied()
        })
        .collect()
}

/// True if any context on the stack is neither ours nor gpui-kit's `Root`:
/// a palette, dialog, popover or input widget owns the keyboard.
/// Contexts without a primary name (the `os=linux` default) are ignored.
///
/// Exceptions:
/// - While one of our `Editor` contexts is on the stack, the kit's editor
///   internals are not overlays: the editor body (`Input mode=editor`), its
///   find bar (`SearchPanel`) and the plain `Input` fields nested after it.
/// - Inside the search tab (our `ProjectSearch` context, an ancestor), the
///   kit's `Input` (the query) and `List` (the results) are not overlays.
///   Without that ancestor they still are: the picker and palette swallow keys.
/// - Inside the explorer (our `Explorer` context, an ancestor), the kit's
///   `List` (the tree) is not an overlay.
/// - Inside the git panel (our `GitPanel` context, an ancestor), the kit's
///   `List` (the changes) and `Input` (the commit message) are not overlays.
/// - Inside a git diff tab (our `GitDiff` context, an ancestor), the kit's
///   `Diff` element is not an overlay.
/// - `Dialog`, `PopupMenu` and `Command` stay overlays everywhere.
/// - Inside the terminal's search bar (our `TerminalSearch` context, an
///   ancestor), the kit's `Input` is not an overlay. A `List` there still is.
pub fn overlay_active(ctx: &[KeyContext]) -> bool {
    let in_editor = ctx.iter().filter_map(primary).any(|n| n == "Editor");
    let mut in_search_panel = false;
    let mut in_project_search = false;
    let mut in_terminal_search = false;
    let mut in_explorer = false;
    let mut in_git_panel = false;
    let mut in_git_diff = false;
    ctx.iter().any(|c| {
        let Some(n) = primary(c) else { return false };
        if n == "ProjectSearch" {
            in_project_search = true;
            return false;
        }
        if n == "TerminalSearch" {
            in_terminal_search = true;
            return false;
        }
        if n == "Explorer" {
            in_explorer = true;
            return false;
        }
        if n == "GitPanel" {
            in_git_panel = true;
            return false;
        }
        if n == "GitDiff" {
            in_git_diff = true;
            return false;
        }
        if OURS.contains(&n) || KIT_ALLOWED.contains(&n) {
            return false;
        }
        if in_terminal_search && n == "Input" {
            return false;
        }
        if in_project_search && matches!(n, "Input" | "List") {
            return false;
        }
        if (in_explorer && n == "List")
            || (in_git_panel && matches!(n, "List" | "Input"))
            || (in_git_diff && n == "Diff")
        {
            return false;
        }
        if !in_editor {
            return true;
        }
        match n {
            "Input" if c.get("mode").is_some_and(|m| m == "editor") => false,
            "SearchPanel" => {
                in_search_panel = true;
                false
            }
            "Input" => !in_search_panel,
            _ => true,
        }
    })
}

/// Decide what to do with `k`. Order: overlays first, then our keymap, then
/// terminal passthrough for unbound keys.
///
/// `composing` is true while the focused terminal holds IME preedit text; keys
/// without Ctrl/Alt are then left to the IME.
pub fn route(
    keymap: &Keymap,
    k: &gpui_kit::Keystroke,
    contexts: &[KeyContext],
    mode: TermMode,
    composing: bool,
) -> Route {
    if overlay_active(contexts) {
        // Quit uses the workspace binding even when a dialog owns focus.
        // Picker and palette toggles can also be bound in the editor context.
        let ms = to_ms_keystroke(k);
        if keymap.resolve(&ms, &["Workspace"]) == Some("workspace::Quit") {
            return Route::Dispatch("workspace::Quit".into());
        }
        let toggle = |stack: &[&str]| {
            keymap
                .resolve(&ms, stack)
                .filter(|a| matches!(*a, "command_palette::Toggle" | "file_finder::Toggle"))
        };
        return match toggle(&["Workspace"]).or_else(|| toggle(&["Workspace", "Editor"])) {
            Some(action) => Route::Dispatch(action.to_string()),
            None => Route::Ignore,
        };
    }
    let ours = context_stack(contexts);
    let ms = to_ms_keystroke(k);
    // Chat TUIs use Ctrl+J (LF) as their portable insert-newline key. Route
    // Shift+Enter straight to the PTY as Ctrl+J before other key bindings
    // can consume it.
    if ours.last() == Some(&"Terminal")
        && ms.key == "enter"
        && ms.shift
        && !ms.ctrl
        && !ms.alt
        && !ms.super_key
        && !composing
    {
        return Route::Write(vec![0x0a]);
    }
    // Workspace-level bindings apply even if no Workspace element is on the path.
    let mut stack = ours.clone();
    if stack.first() != Some(&"Workspace") {
        stack.insert(0, "Workspace");
    }
    if let Some(action) = keymap.resolve(&ms, &stack) {
        return Route::Dispatch(action.to_string());
    }
    if ours.last() != Some(&"Terminal") {
        return Route::Propagate;
    }
    // Escape cancels an IME composition. Without this the key would be left
    // to a stuck preedit that swallows it, or written to the program as well.
    if composing && ms.key == "escape" && !ms.ctrl && !ms.alt && !ms.super_key {
        return Route::ClearPreedit;
    }
    // Typed text (plain, shifted, dead-key/compose result) reaches the PTY once,
    // through the input handler. Encoding it here too would double it.
    if is_text_input(k) || (composing && !ms.ctrl && !ms.alt) {
        return Route::Propagate;
    }
    // On Linux a plain printable key always carries key_char. One without it
    // was consumed by an xkb compose sequence (e.g. the `'` in Compose ' e);
    // the composed text arrives later through the input handler.
    if !ms.ctrl && !ms.alt && !ms.super_key && ms.key.chars().count() == 1 {
        return Route::Propagate;
    }
    match encode_key(&ms, mode) {
        Some(bytes) => Route::Write(bytes),
        None => Route::Propagate,
    }
}

/// Every live terminal, so the interceptor can find the focused one.
#[derive(Default)]
pub struct TerminalRegistry(Vec<WeakEntity<TerminalView>>);

impl Global for TerminalRegistry {}

impl TerminalRegistry {
    pub fn register(view: WeakEntity<TerminalView>, cx: &mut App) {
        let registry = cx.default_global::<Self>();
        registry.0.retain(|w| w.upgrade().is_some());
        registry.0.push(view);
    }

    /// The terminal that has keyboard focus. Drops entries of closed terminals
    /// on the way, so the list does not grow with every tab ever opened.
    pub fn focused(window: &Window, cx: &mut App) -> Option<Entity<TerminalView>> {
        let registry = cx.try_global::<Self>()?;
        let live: Vec<_> = registry.0.iter().filter_map(|w| w.upgrade()).collect();
        if live.len() != registry.0.len() {
            cx.global_mut::<Self>().0 = live.iter().map(|t| t.downgrade()).collect();
        }
        live.into_iter().find(|t| t.read(cx).is_focused(window))
    }
}

impl TerminalRegistry {
    /// The terminal that has focus on its grid or anything inside it (its
    /// search bar). For "is the user in a terminal tab" questions; key
    /// routing keeps using the exact [`Self::focused`].
    pub fn focused_within(window: &Window, cx: &App) -> Option<Entity<TerminalView>> {
        Self::live(cx)
            .into_iter()
            .find(|t| t.read(cx).has_focus_within(window, cx))
    }

    /// Every terminal that is still alive.
    pub fn live(cx: &App) -> Vec<Entity<TerminalView>> {
        cx.try_global::<Self>()
            .map(|r| r.0.iter().filter_map(|w| w.upgrade()).collect())
            .unwrap_or_default()
    }

    /// Ask every live terminal to repaint (after a theme change).
    pub fn notify_all(cx: &mut App) {
        let live: Vec<_> = cx
            .try_global::<Self>()
            .map(|r| r.0.iter().filter_map(|w| w.upgrade()).collect())
            .unwrap_or_default();
        for terminal in live {
            terminal.update(cx, |_, cx| cx.notify());
        }
    }
}

/// Owns the keystroke interceptor for the app's lifetime (stored as a Global).
pub struct InputRouter {
    _interceptor: Subscription,
}

impl Global for InputRouter {}

impl InputRouter {
    pub fn install(cx: &mut App) {
        let interceptor = cx.intercept_keystrokes(on_keystroke);
        cx.set_global(Self {
            _interceptor: interceptor,
        });
    }
}

fn on_keystroke(event: &KeystrokeEvent, window: &mut Window, cx: &mut App) {
    // The settings window uses native controls. Only the application-wide quit
    // binding belongs to the workspace while those controls have focus.
    if cx
        .try_global::<crate::MainWindow>()
        .is_some_and(|main| main.0 != window.window_handle())
    {
        let key = to_ms_keystroke(&event.keystroke);
        if crate::preferences::capture_key(&key, window, cx) {
            cx.stop_propagation();
            return;
        }
        if cx
            .global::<AppState>()
            .keymap
            .get()
            .resolve(&key, &["Workspace"])
            == Some("workspace::Quit")
        {
            window.dispatch_action(Box::new(crate::actions::workspace::Quit), cx);
            cx.stop_propagation();
        }
        return;
    }
    let workspace = cx
        .try_global::<crate::MainWindow>()
        .and_then(|main| main.1.upgrade());
    if event.keystroke.key == "escape"
        && cx.has_active_drag()
        && workspace
            .as_ref()
            .is_some_and(|workspace| workspace.read(cx).is_dragging_tab())
    {
        cx.stop_active_drag(window);
        cx.stop_propagation();
        return;
    }
    if let Some(workspace) = workspace.as_ref()
        && workspace.read(cx).is_switching_tabs()
    {
        workspace.update(cx, |this, cx| {
            this.tab_switch_key(&event.keystroke, window, cx);
        });
        cx.stop_propagation();
        return;
    }
    // AltGr reaches Windows apps as Ctrl+Alt. When it types a character (`@` on
    // Latin American layouts), leave the key to the text input.
    if cfg!(windows) && event.input_preference == InputPreference::CharacterInput {
        return;
    }
    let terminal = TerminalRegistry::focused(window, cx);
    let (mode, composing) = terminal.as_ref().map_or((TermMode::empty(), false), |t| {
        let view = t.read(cx);
        // A terminal whose shell failed to start has no PTY and no mode.
        let mode = view
            .handle()
            .map_or_else(TermMode::empty, |h| h.with_core(|c| c.mode()));
        (mode, view.is_composing())
    });
    let route = route(
        cx.global::<AppState>().keymap.get(),
        &event.keystroke,
        &event.context_stack,
        mode,
        composing,
    );
    match route {
        Route::Ignore | Route::Propagate => {}
        Route::ClearPreedit => {
            if let Some(terminal) = terminal {
                terminal.update(cx, |t, cx| t.clear_preedit(cx));
                cx.stop_propagation();
            }
        }
        Route::Dispatch(name) => {
            // The dialog is not under the Workspace element, so an action
            // dispatched from its focus would never reach Workspace's handler.
            let overlay_open = window.has_active_dialog(cx) || overlay_active(&event.context_stack);
            let toggle = dialog_toggle(
                &name,
                overlay_open,
                crate::picker::is_open(cx),
                crate::palette::is_open(cx),
            );
            match toggle {
                DialogToggle::Normal => {}
                DialogToggle::ClosePalette => {
                    crate::palette::close(window, cx);
                    cx.stop_propagation();
                    return;
                }
                DialogToggle::ClosePicker => {
                    crate::picker::close(window, cx, None);
                    cx.stop_propagation();
                    return;
                }
                DialogToggle::PickerToPalette => {
                    crate::picker::close(window, cx, Some("command_palette::Toggle".into()));
                    cx.stop_propagation();
                    return;
                }
                DialogToggle::Swallow => {
                    cx.stop_propagation();
                    return;
                }
            }
            let key = &event.keystroke;
            if !overlay_open
                && key.key == "tab"
                && key.modifiers.control
                && !key.modifiers.alt
                && !key.modifiers.platform
                && let Some(workspace) = workspace
                && matches!(name.as_str(), "workspace::NextTab" | "workspace::PrevTab")
            {
                workspace.update(cx, |this, cx| {
                    this.start_tab_switch(name == "workspace::NextTab", window, cx);
                });
                cx.stop_propagation();
                return;
            }
            match cx.build_action(&name, None) {
                Ok(action) => window.dispatch_action(action, cx),
                Err(_) => window.defer(cx, move |window, cx| {
                    window.push_notification(
                        Notification::error(format!("Unknown command: {name}")),
                        cx,
                    );
                }),
            }
            cx.stop_propagation();
        }
        Route::Write(bytes) => {
            // No PTY (failed spawn): nothing to write to, leave the key alone.
            if let Some(terminal) = terminal.filter(|t| t.read(cx).handle().is_some()) {
                terminal.update(cx, |view, cx| {
                    // Ctrl+V (0x16) is how Windows users paste. With a picture
                    // or files on the clipboard there is no text for the
                    // program to take, so paste their paths instead.
                    if cfg!(windows) && bytes == [0x16] && view.paste_attachment(window, cx) {
                        return;
                    }
                    view.write_key_input(bytes, cx)
                });
                cx.stop_propagation();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keys::tests::gk;
    // `gpui_kit::*` also exports a `test` attribute macro; keep the std one.
    use std::prelude::v1::test;

    fn ctx(names: &[&str]) -> Vec<KeyContext> {
        names
            .iter()
            .map(|n| KeyContext::parse(n).unwrap())
            .collect()
    }
    fn in_terminal() -> Vec<KeyContext> {
        ctx(&["Root", "Workspace", "Terminal"])
    }
    fn go(k: gpui_kit::Keystroke, contexts: &[KeyContext]) -> Route {
        route(&Keymap::defaults(), &k, contexts, TermMode::empty(), false)
    }
    fn write(bytes: &[u8]) -> Route {
        Route::Write(bytes.to_vec())
    }

    #[test]
    fn context_stack_keeps_ours_in_order() {
        let c = ctx(&["Root", "Workspace", "TabPanel", "Terminal"]);
        assert_eq!(context_stack(&c), ["Workspace", "Terminal"]);
        let c = ctx(&["Root", "Workspace", "Editor"]);
        assert_eq!(context_stack(&c), ["Workspace", "Editor"]);
    }

    #[test]
    fn context_stack_uses_the_primary_name_only() {
        let c = vec![KeyContext::parse("Terminal mode=normal").unwrap()];
        assert_eq!(context_stack(&c), ["Terminal"]);
        assert!(context_stack(&[KeyContext::parse("Input mode=editor").unwrap()]).is_empty());
    }

    #[test]
    fn root_and_ours_are_not_overlays() {
        assert!(!overlay_active(&in_terminal()));
        assert!(!overlay_active(&[]));
        // The default os= context has no primary name.
        let os = KeyContext::new_with_defaults(gpui_kit::OperatingSystem::Linux);
        let mut c = vec![os];
        c.extend(in_terminal());
        assert!(!overlay_active(&c));
    }

    #[test]
    fn palette_context_is_overlay() {
        assert!(overlay_active(&ctx(&["Root", "Workspace", "Command"])));
        assert!(overlay_active(&ctx(&[
            "Root",
            "Dialog",
            "Input mode=editor"
        ])));
    }

    #[test]
    fn ctrl_p_in_terminal_resolves_to_file_picker() {
        let ks = crate::keys::to_ms_keystroke(&gk("c", "p", None));
        assert_eq!(
            Keymap::defaults().resolve(&ks, &["Workspace", "Terminal"]),
            Some("file_finder::Toggle")
        );
    }

    #[test]
    fn overlay_ignores_everything() {
        let c = ctx(&["Root", "Workspace", "Command"]);
        assert_eq!(go(gk("cs", "t", None), &c), Route::Ignore);
        assert_eq!(go(gk("", "tab", None), &c), Route::Ignore);
    }

    #[test]
    fn overlay_still_lets_palette_toggle_close_it() {
        let c = ctx(&["Root", "Dialog", "Command", "Input mode=editor"]);
        assert_eq!(
            go(gk("cs", "p", None), &c),
            Route::Dispatch("command_palette::Toggle".into())
        );
    }

    #[test]
    fn overlay_lets_file_finder_toggle_close_the_picker() {
        let c = ctx(&["Root", "Dialog", "List", "Input mode=editor"]);
        assert_eq!(
            go(gk("c", "p", None), &c),
            Route::Dispatch("file_finder::Toggle".into())
        );
    }

    #[test]
    fn quit_reaches_the_workspace_from_both_navigation_dialogs() {
        for widget in ["List", "Command"] {
            let contexts = ctx(&["Root", "Dialog", widget, "Input"]);
            assert_eq!(
                go(gk("c", "q", None), &contexts),
                Route::Dispatch("workspace::Quit".into())
            );
        }
    }

    #[test]
    fn overlay_still_ignores_other_bound_keys() {
        let c = ctx(&["Root", "Dialog", "List", "Input mode=editor"]);
        assert_eq!(go(gk("c", "s", None), &c), Route::Ignore);
        assert_eq!(go(gk("c", "tab", None), &c), Route::Ignore);
    }

    #[test]
    fn dialog_toggle_without_a_dialog_is_normal() {
        for a in ["command_palette::Toggle", "file_finder::Toggle"] {
            assert_eq!(dialog_toggle(a, false, false, false), DialogToggle::Normal);
        }
    }

    #[test]
    fn palette_toggle_closes_palette_or_swaps_out_the_picker() {
        let a = "command_palette::Toggle";
        assert_eq!(
            dialog_toggle(a, true, false, true),
            DialogToggle::ClosePalette
        );
        assert_eq!(
            dialog_toggle(a, true, true, false),
            DialogToggle::PickerToPalette
        );
    }

    #[test]
    fn file_finder_toggle_closes_the_picker_but_never_stacks() {
        let a = "file_finder::Toggle";
        assert_eq!(
            dialog_toggle(a, true, true, false),
            DialogToggle::ClosePicker
        );
        // Palette (or any other dialog) open: Ctrl+P does nothing.
        assert_eq!(dialog_toggle(a, true, false, false), DialogToggle::Swallow);
    }

    #[test]
    fn unrelated_dialogs_swallow_every_toggle() {
        for a in ["command_palette::Toggle", "file_finder::Toggle"] {
            assert_eq!(dialog_toggle(a, true, false, false), DialogToggle::Swallow);
        }
    }

    #[test]
    fn other_actions_are_left_alone_by_dialog_toggle() {
        assert_eq!(
            dialog_toggle("workspace::Quit", true, false, false),
            DialogToggle::Normal
        );
    }

    #[test]
    fn bound_keys_dispatch_even_in_a_terminal() {
        let c = in_terminal();
        assert_eq!(
            go(gk("cs", "p", None), &c),
            Route::Dispatch("command_palette::Toggle".into())
        );
        assert_eq!(
            go(gk("cs", "c", None), &c),
            Route::Dispatch("terminal::Copy".into())
        );
        assert_eq!(
            go(gk("cs", "v", None), &c),
            Route::Dispatch("terminal::Paste".into())
        );
        assert_eq!(
            go(gk("c", "tab", None), &c),
            Route::Dispatch("workspace::NextTab".into())
        );
    }

    #[test]
    fn unbound_keys_in_a_terminal_reach_the_shell_as_bytes() {
        let c = in_terminal();
        assert_eq!(go(gk("", "tab", None), &c), write(b"\t"));
        assert_eq!(go(gk("s", "tab", None), &c), write(b"\x1b[Z"));
        assert_eq!(go(gk("c", "c", None), &c), write(&[0x03]));
        assert_eq!(go(gk("c", "n", None), &c), write(&[0x0e]));
        assert_eq!(go(gk("c", "f", None), &c), write(&[0x06]));
        assert_eq!(go(gk("", "enter", None), &c), write(b"\r"));
        assert_eq!(go(gk("s", "enter", None), &c), write(b"\n"));
        assert_eq!(go(gk("c", "enter", None), &c), write(b"\r"));
        assert_eq!(go(gk("", "up", None), &c), write(b"\x1b[A"));
        assert_eq!(go(gk("a", "b", Some("b")), &c), write(b"\x1bb"));
        assert_eq!(go(gk("a", "f", Some("f")), &c), write(b"\x1bf"));
    }

    #[test]
    fn arrows_follow_application_cursor_mode() {
        let r = route(
            &Keymap::defaults(),
            &gk("", "up", None),
            &in_terminal(),
            TermMode::APP_CURSOR,
            false,
        );
        assert_eq!(r, write(b"\x1bOA"));
    }

    #[test]
    fn ctrl_q_quits_outside_a_terminal_only() {
        assert_eq!(
            go(gk("c", "q", None), &ctx(&["Root", "Workspace"])),
            Route::Dispatch("workspace::Quit".into())
        );
        assert_eq!(go(gk("c", "q", None), &in_terminal()), write(&[0x11]));
    }

    #[test]
    fn typed_text_is_left_to_the_input_handler() {
        let c = in_terminal();
        assert_eq!(go(gk("", "a", Some("a")), &c), Route::Propagate);
        assert_eq!(go(gk("s", "a", Some("A")), &c), Route::Propagate);
        assert_eq!(go(gk("", "space", Some(" ")), &c), Route::Propagate);
        // Dead key + e composed to é: key is the keysym name, never "e".
        assert_eq!(go(gk("", "eacute", Some("é")), &c), Route::Propagate);
        // The dead key press itself carries no text.
        assert_eq!(go(gk("", "dead_acute", None), &c), Route::Propagate);
    }

    #[test]
    fn compose_consumed_keys_do_not_leak_to_the_pty() {
        let c = in_terminal();
        // Compose ' e: the middle key has no key_char and no preedit.
        assert_eq!(go(gk("", "'", None), &c), Route::Propagate);
        assert_eq!(go(gk("s", "a", None), &c), Route::Propagate);
        // Alt chords and plain typed text are unaffected.
        assert_eq!(go(gk("a", "'", None), &c), write(b"\x1b'"));
        assert_eq!(go(gk("", "a", Some("a")), &c), Route::Propagate);
    }

    #[test]
    fn keys_while_composing_are_left_to_the_ime() {
        let c = in_terminal();
        let r = |k| route(&Keymap::defaults(), &k, &c, TermMode::empty(), true);
        assert_eq!(r(gk("", "enter", None)), Route::Propagate);
        assert_eq!(r(gk("", "backspace", None)), Route::Propagate);
        // Control chords still reach the shell.
        assert_eq!(r(gk("c", "c", None)), write(&[0x03]));
    }

    #[test]
    fn escape_while_composing_clears_the_preedit_instead_of_writing() {
        let c = in_terminal();
        let r = |k, composing| route(&Keymap::defaults(), &k, &c, TermMode::empty(), composing);
        assert_eq!(r(gk("", "escape", None), true), Route::ClearPreedit);
        // Without preedit Escape still reaches the program.
        assert_eq!(r(gk("", "escape", None), false), write(b"\x1b"));
        // Alt+Escape is not a preedit cancel.
        assert_eq!(r(gk("a", "escape", None), true), write(b"\x1b\x1b"));
    }

    #[test]
    fn unbound_keys_outside_a_terminal_are_left_alone() {
        let c = ctx(&["Root", "Workspace", "Editor"]);
        assert_eq!(go(gk("", "tab", None), &c), Route::Propagate);
        assert_eq!(go(gk("c", "c", None), &c), Route::Propagate);
        assert_eq!(
            go(gk("c", "f", None), &c),
            Route::Dispatch("editor::Find".into())
        );
    }

    fn editor_stack() -> Vec<KeyContext> {
        ctx(&["Root", "Workspace", "Editor", "Input mode=editor"])
    }

    #[test]
    fn editor_body_is_not_overlay() {
        assert!(!overlay_active(&editor_stack()));
    }

    #[test]
    fn editor_find_bar_is_not_overlay() {
        let c = ctx(&[
            "Root",
            "Workspace",
            "Editor",
            "Input mode=editor",
            "SearchPanel",
            "Input",
        ]);
        assert!(!overlay_active(&c));
    }

    #[test]
    fn stray_editor_input_without_editor_ancestor_is_overlay() {
        assert!(overlay_active(&ctx(&[
            "Root",
            "Dialog",
            "Input mode=editor"
        ])));
        assert!(overlay_active(&ctx(&[
            "Root",
            "Workspace",
            "Input mode=editor"
        ])));
    }

    #[test]
    fn plain_input_without_search_panel_stays_overlay() {
        assert!(overlay_active(&ctx(&[
            "Root",
            "Workspace",
            "Editor",
            "Input mode=editor",
            "Input"
        ])));
    }

    #[test]
    fn list_and_popup_remain_overlays() {
        for name in ["PopupMenu", "List", "Command", "Dialog"] {
            let c = ctx(&["Root", "Workspace", "Editor", "Input mode=editor", name]);
            assert!(overlay_active(&c), "{name}");
        }
    }

    #[test]
    fn ctrl_s_in_editor_routes_to_save() {
        assert_eq!(
            go(gk("c", "s", None), &editor_stack()),
            Route::Dispatch("editor::Save".into())
        );
    }

    #[test]
    fn new_editor_bindings_dispatch() {
        assert_eq!(
            go(gk("c", "/", None), &editor_stack()),
            Route::Dispatch("editor::ToggleComment".into())
        );
        assert_eq!(
            go(gk("cs", "o", None), &editor_stack()),
            Route::Dispatch("workspace::ReopenClosedFile".into())
        );
        let c = editor_stack();
        let d = |s: &str| Route::Dispatch(s.into());
        assert_eq!(go(gk("c", "x", None), &c), d("editor::Cut"));
        assert_eq!(go(gk("cs", "z", None), &c), d("editor::Redo"));
        assert_eq!(go(gk("a", "z", None), &c), d("editor::ToggleSoftWrap"));
        assert_eq!(
            go(gk("c", "d", None), &c),
            d("editor::SelectNextOccurrence")
        );
    }

    #[test]
    fn ctrl_z_in_editor_propagates_to_kit() {
        assert_eq!(go(gk("c", "z", None), &editor_stack()), Route::Propagate);
        assert_eq!(go(gk("c", "a", None), &editor_stack()), Route::Propagate);
    }

    #[test]
    fn ctrl_p_in_editor_opens_file_finder() {
        assert_eq!(
            go(gk("c", "p", None), &editor_stack()),
            Route::Dispatch("file_finder::Toggle".into())
        );
    }

    #[test]
    fn app_shortcuts_work_in_the_find_bar() {
        let c = ctx(&[
            "Root",
            "Workspace",
            "Editor",
            "Input mode=editor",
            "SearchPanel",
            "Input",
        ]);
        assert_eq!(
            go(gk("c", "s", None), &c),
            Route::Dispatch("editor::Save".into())
        );
        assert_eq!(
            go(gk("c", "tab", None), &c),
            Route::Dispatch("workspace::NextTab".into())
        );
    }

    #[test]
    fn ctrl_alt_f_searches_scrollback_in_terminal_but_not_in_editor() {
        assert_eq!(
            go(gk("ca", "f", None), &in_terminal()),
            Route::Dispatch("terminal::SearchScrollback".into())
        );
        assert_eq!(go(gk("ca", "f", None), &editor_stack()), Route::Propagate);
    }

    #[test]
    fn editor_never_encodes_for_a_pty() {
        // Unbound keys with the editor innermost never become PTY bytes,
        // even if a Terminal context sits further out.
        let c = ctx(&[
            "Root",
            "Workspace",
            "Terminal",
            "Editor",
            "Input mode=editor",
        ]);
        assert_eq!(go(gk("", "tab", None), &c), Route::Propagate);
        assert_eq!(go(gk("", "enter", None), &c), Route::Propagate);
        assert_eq!(go(gk("", "up", None), &c), Route::Propagate);
    }

    fn search_query_stack() -> Vec<KeyContext> {
        ctx(&["Root", "Workspace", "ProjectSearch", "Input"])
    }

    fn search_results_stack() -> Vec<KeyContext> {
        ctx(&["Root", "Workspace", "ProjectSearch", "List"])
    }

    #[test]
    fn project_search_input_and_list_are_not_overlays() {
        assert!(!overlay_active(&search_query_stack()));
        assert!(!overlay_active(&search_results_stack()));
        assert!(!overlay_active(&ctx(&[
            "Root",
            "Workspace",
            "ProjectSearch",
            "List",
            "Input"
        ])));
    }

    #[test]
    fn list_and_input_without_project_search_stay_overlays() {
        for stack in [
            ["Root", "Workspace", "List"],
            ["Root", "Workspace", "Input"],
            ["Root", "Dialog", "List"],
        ] {
            assert!(overlay_active(&ctx(&stack)), "{stack:?}");
        }
        // The picker's own stack: a dialog with a list and its query field.
        assert!(overlay_active(&ctx(&["Root", "Dialog", "List", "Input"])));
        // Order matters: ProjectSearch has to be an ancestor.
        assert!(overlay_active(&ctx(&[
            "Root",
            "Workspace",
            "List",
            "ProjectSearch"
        ])));
    }

    #[test]
    fn project_search_does_not_unblock_other_overlays() {
        for name in ["Dialog", "Command", "PopupMenu"] {
            let c = ctx(&["Root", "Workspace", "ProjectSearch", "List", name]);
            assert!(overlay_active(&c), "{name}");
        }
    }

    #[test]
    fn app_shortcuts_work_in_the_search_query_and_results() {
        for stack in [search_query_stack(), search_results_stack()] {
            let d = |s: &str| Route::Dispatch(s.into());
            assert_eq!(go(gk("c", "tab", None), &stack), d("workspace::NextTab"));
            assert_eq!(go(gk("c", "p", None), &stack), d("file_finder::Toggle"));
            assert_eq!(
                go(gk("cs", "f", None), &stack),
                d("workspace::SearchAllFiles")
            );
            assert_eq!(go(gk("cs", "w", None), &stack), d("workspace::CloseTab"));
            assert_eq!(
                go(gk("ca", "left", None), &stack),
                d("workspace::FocusPaneLeft")
            );
        }
    }

    #[test]
    fn plain_keys_in_project_search_propagate_and_never_reach_a_pty() {
        for stack in [search_query_stack(), search_results_stack()] {
            for key in ["enter", "up", "down", "escape", "tab", "a", "backspace"] {
                assert_eq!(go(gk("", key, None), &stack), Route::Propagate, "{key}");
            }
        }
        // Even with a terminal further out in the stack.
        let c = ctx(&["Root", "Workspace", "Terminal", "ProjectSearch", "Input"]);
        assert_eq!(go(gk("", "enter", None), &c), Route::Propagate);
        assert_eq!(go(gk("c", "c", None), &c), Route::Propagate);
    }

    fn term_search_stack() -> Vec<KeyContext> {
        ctx(&["Root", "Workspace", "Terminal", "TerminalSearch", "Input"])
    }

    #[test]
    fn terminal_search_input_is_not_an_overlay() {
        assert!(!overlay_active(&term_search_stack()));
        assert_eq!(
            context_stack(&term_search_stack()),
            ["Workspace", "Terminal", "TerminalSearch"]
        );
    }

    #[test]
    fn terminal_search_does_not_unblock_other_overlays() {
        // A list or popup inside the bar, or an input outside it, still own the keys.
        for name in ["List", "PopupMenu", "Dialog", "Command"] {
            let c = ctx(&["Root", "Workspace", "Terminal", "TerminalSearch", name]);
            assert!(overlay_active(&c), "{name}");
        }
        assert!(overlay_active(&ctx(&[
            "Root",
            "Workspace",
            "Terminal",
            "Input"
        ])));
        // Order matters: the bar has to be an ancestor of the input.
        assert!(overlay_active(&ctx(&[
            "Root",
            "Workspace",
            "Terminal",
            "Input",
            "TerminalSearch"
        ])));
    }

    #[test]
    fn keys_typed_in_the_terminal_search_bar_never_reach_the_pty() {
        let c = term_search_stack();
        for (mods, key) in [
            ("", "enter"),
            ("s", "enter"),
            ("", "escape"),
            ("", "up"),
            ("", "down"),
            ("", "left"),
            ("", "tab"),
            ("s", "tab"),
            ("", "backspace"),
            ("c", "c"),
            ("c", "v"),
            ("c", "a"),
            ("c", "d"),
            ("c", "z"),
            ("a", "b"),
        ] {
            assert_eq!(
                go(gk(mods, key, None), &c),
                Route::Propagate,
                "{mods}-{key}"
            );
        }
    }

    #[test]
    fn text_and_ime_in_the_terminal_search_bar_are_left_to_the_input() {
        let c = term_search_stack();
        assert_eq!(go(gk("", "a", Some("a")), &c), Route::Propagate);
        assert_eq!(go(gk("s", "a", Some("A")), &c), Route::Propagate);
        assert_eq!(go(gk("", "eacute", Some("é")), &c), Route::Propagate);
        assert_eq!(go(gk("", "dead_acute", None), &c), Route::Propagate);
        // Composition (as if the terminal had preedit) never turns into bytes either.
        let r = |k| route(&Keymap::defaults(), &k, &c, TermMode::empty(), true);
        assert_eq!(r(gk("", "enter", None)), Route::Propagate);
        assert_eq!(r(gk("c", "c", None)), Route::Propagate);
        // Not even with a terminal mode that encodes arrows differently.
        let app = route(
            &Keymap::defaults(),
            &gk("", "up", None),
            &c,
            TermMode::APP_CURSOR,
            false,
        );
        assert_eq!(app, Route::Propagate);
    }

    #[test]
    fn app_shortcuts_dispatch_from_the_terminal_search_bar() {
        let c = term_search_stack();
        let d = |s: &str| Route::Dispatch(s.into());
        assert_eq!(go(gk("cs", "w", None), &c), d("workspace::CloseTab"));
        assert_eq!(go(gk("c", "tab", None), &c), d("workspace::NextTab"));
        assert_eq!(go(gk("cs", "p", None), &c), d("command_palette::Toggle"));
        assert_eq!(go(gk("cs", "f", None), &c), d("workspace::SearchAllFiles"));
        assert_eq!(
            go(gk("ca", "left", None), &c),
            d("workspace::FocusPaneLeft")
        );
        assert_eq!(go(gk("ca", "f", None), &c), d("terminal::SearchScrollback"));
        // Unbound for the program in a terminal, but the bar is not the program.
        assert_eq!(go(gk("c", "p", None), &c), d("file_finder::Toggle"));
        assert_eq!(go(gk("c", "q", None), &c), d("workspace::Quit"));
    }

    #[test]
    fn copy_and_paste_bindings_still_dispatch_in_the_bar() {
        // The bar root handles these actions and applies them to its input.
        let c = term_search_stack();
        assert_eq!(
            go(gk("cs", "c", None), &c),
            Route::Dispatch("terminal::Copy".into())
        );
        assert_eq!(
            go(gk("cs", "v", None), &c),
            Route::Dispatch("terminal::Paste".into())
        );
    }

    #[test]
    fn cocoa_control_characters_do_not_bypass_the_pty_key_encoder() {
        let terminal = ctx(&["Root", "Workspace", "Terminal"]);
        assert_eq!(
            go(gk("", "enter", Some("\n")), &terminal),
            Route::Write(vec![b'\r'])
        );
        assert_eq!(
            go(gk("s", "enter", Some("\n")), &terminal),
            Route::Write(vec![b'\n'])
        );
        assert_eq!(
            go(gk("", "tab", Some("\t")), &terminal),
            Route::Write(vec![b'\t'])
        );
    }

    #[test]
    fn grid_focus_with_the_bar_open_still_writes_to_the_pty() {
        // The bar is a sibling of the grid, not an ancestor: focus on the
        // grid gives the plain terminal stack.
        let c = in_terminal();
        assert_eq!(go(gk("c", "c", None), &c), write(&[0x03]));
        assert_eq!(go(gk("", "enter", None), &c), write(b"\r"));
        assert_eq!(go(gk("", "escape", None), &c), write(b"\x1b"));
    }

    #[test]
    fn ctrl_p_in_a_terminal_with_no_dialog_opens_file_picker() {
        assert_eq!(
            go(gk("c", "p", None), &in_terminal()),
            Route::Dispatch("file_finder::Toggle".into())
        );
    }

    #[test]
    fn bindings_work_with_no_focused_element() {
        let c = ctx(&["Root"]);
        assert_eq!(
            go(gk("cs", "p", None), &c),
            Route::Dispatch("command_palette::Toggle".into())
        );
    }
    #[test]
    fn explorer_list_is_not_overlay() {
        assert!(!overlay_active(&ctx(&[
            "Root",
            "Workspace",
            "Explorer",
            "List"
        ])));
    }

    #[test]
    fn git_panel_input_and_list_are_not_overlays() {
        for last in ["Input", "List"] {
            let c = ctx(&["Root", "Workspace", "GitPanel", last]);
            assert!(!overlay_active(&c), "{last}");
        }
    }

    #[test]
    fn git_diff_view_is_not_overlay() {
        assert!(!overlay_active(&ctx(&[
            "Root",
            "Workspace",
            "GitDiff",
            "Diff"
        ])));
    }

    #[test]
    fn usage_view_is_ours_and_global_keys_route() {
        let c = ctx(&["Root", "Workspace", "UsageView"]);
        assert!(!overlay_active(&c));
        assert_eq!(context_stack(&c), vec!["Workspace", "UsageView"]);
        assert_eq!(
            go(gk("cs", "p", None), &c),
            Route::Dispatch("command_palette::Toggle".into())
        );
        assert_eq!(
            go(gk("cs", "f", None), &c),
            Route::Dispatch("workspace::SearchAllFiles".into())
        );
    }

    #[test]
    fn dialog_and_command_stay_overlays_under_sidebar_and_usage_contexts() {
        for outer in ["Explorer", "GitPanel", "GitDiff", "UsageView"] {
            for inner in ["Dialog", "Command"] {
                let c = ctx(&["Root", "Workspace", outer, inner]);
                assert!(overlay_active(&c), "{inner} under {outer}");
            }
        }
    }

    #[test]
    fn bare_list_or_diff_without_ancestor_is_overlay() {
        assert!(overlay_active(&ctx(&["Root", "Workspace", "List"])));
        assert!(overlay_active(&ctx(&["Root", "Workspace", "Diff"])));
        // Explorer does not exempt Input or Diff; GitPanel does not exempt Diff.
        assert!(overlay_active(&ctx(&[
            "Root",
            "Workspace",
            "Explorer",
            "Input"
        ])));
        assert!(overlay_active(&ctx(&[
            "Root",
            "Workspace",
            "Explorer",
            "Diff"
        ])));
        assert!(overlay_active(&ctx(&[
            "Root",
            "Workspace",
            "GitPanel",
            "Diff"
        ])));
    }

    #[test]
    fn popup_menu_in_explorer_stays_overlay() {
        for outer in ["Explorer", "GitPanel", "GitDiff"] {
            let c = ctx(&["Root", "Workspace", outer, "List", "PopupMenu"]);
            assert!(overlay_active(&c), "{outer}");
        }
    }

    #[test]
    fn ctrl_shift_p_in_explorer_opens_palette() {
        let c = ctx(&["Root", "Workspace", "Explorer", "List"]);
        assert_eq!(
            go(gk("cs", "p", None), &c),
            Route::Dispatch("command_palette::Toggle".into())
        );
    }

    #[test]
    fn f2_in_explorer_routes_to_rename() {
        let c = ctx(&["Root", "Workspace", "Explorer", "List"]);
        assert_eq!(
            go(gk("", "f2", None), &c),
            Route::Dispatch("explorer::Rename".into())
        );
    }

    #[test]
    fn plain_letter_in_git_input_propagates() {
        let c = ctx(&["Root", "Workspace", "GitPanel", "Input"]);
        assert_eq!(go(gk("", "x", None), &c), Route::Propagate);
    }

    #[test]
    fn ctrl_enter_in_git_panel_routes_to_commit() {
        let c = ctx(&["Root", "Workspace", "GitPanel", "Input"]);
        assert_eq!(
            go(gk("c", "enter", None), &c),
            Route::Dispatch("git::Commit".into())
        );
    }
}
