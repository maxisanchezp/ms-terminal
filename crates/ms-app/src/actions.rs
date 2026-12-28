//! GPUI action types for every command id, one namespace per module.
//!
//! Our `ms_keymap::Keymap` resolves keystrokes to ids like `"workspace::Quit"`;
//! the router turns an id into one of these types with `cx.build_action`.

use ms_keymap::CommandRegistry;

/// Defines `pub mod <ns> { pub struct <Name>; .. }` per namespace (via
/// `gpui_kit::actions!`) and `ALL_NAMES` from the same list, so the two
/// cannot drift apart.
macro_rules! define_actions {
    ($($ns:ident: [$($name:ident),+ $(,)?]),+ $(,)?) => {
        $( pub mod $ns { gpui_kit::actions!($ns, [$($name),+]); } )+

        /// Every action id defined above, as `"namespace::Name"`.
        pub const ALL_NAMES: &[&str] = &[
            $( $( concat!(stringify!($ns), "::", stringify!($name)) ),+ ),+
        ];
    };
}

define_actions! {
    workspace: [
        SearchAllFiles, FocusSidebar, ToggleAutoSave, ShowPreferences, EditTheme, DuplicateTheme, ToggleExplorer, ToggleGitPanel, OpenKeymap, OpenSettings,
        NewWindow, NewTerminal, CloseTab, ReopenClosedFile, SplitRight, SplitDown, NextTab, PrevTab,
        FocusPaneLeft, FocusPaneRight, FocusPaneUp, FocusPaneDown,
        FontLarger, FontSmaller, FontReset, Quit,
        OpenFolder, ConnectSsh, CheckForUpdates,
    ],
    explorer: [NewFile, NewFolder, Rename, Trash, Expand, Collapse, ToggleHiddenFiles, Copy, Cut, Paste, PasteMove, SelectAll],
    git: [Commit, Fetch, Pull, Push, Refresh],
    usage: [Open],
    editor: [Find, Save, Cut, Redo, ToggleSoftWrap, SelectNextOccurrence, DuplicateLineUp, DuplicateLineDown, MoveLineUp, MoveLineDown, DeleteLine, ToggleComment],
    terminal: [Copy, Cut, Paste, SelectAll, Clear, Reset, PageUp, PageDown, ScrollTop, ScrollBottom, RenameTab, SearchScrollback],
    command_palette: [Toggle],
    file_finder: [Toggle],
    theme: [Select],
}

/// Make sure every action type has a registry entry. The built-in registry
/// already carries titles for all of them; any id it lacks gets its bare type
/// name as a title so it is still listed and runnable.
pub fn register_commands(reg: &mut CommandRegistry) {
    for id in ALL_NAMES {
        if reg.get(id).is_none() {
            let title = id.split_once("::").map_or(*id, |(_, name)| name);
            reg.register(id, title);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ms_keymap::Keymap;

    #[test]
    fn every_default_binding_has_an_action_type() {
        let mut reg = CommandRegistry::new();
        register_commands(&mut reg);
        assert_eq!(
            Keymap::defaults().unknown_actions(&reg),
            Vec::<String>::new()
        );
    }

    #[test]
    fn every_builtin_command_has_an_action_type() {
        for c in CommandRegistry::with_builtin_commands().all() {
            assert!(ALL_NAMES.contains(&c.id), "no action type for {}", c.id);
        }
    }

    #[test]
    fn action_names_are_unique() {
        let mut seen = std::collections::HashSet::new();
        for n in ALL_NAMES {
            assert!(seen.insert(*n), "duplicate {n}");
        }
    }

    #[test]
    fn register_commands_fills_missing_ids_only() {
        let mut reg = CommandRegistry::with_builtin_commands();
        let before: Vec<_> = reg.all().cloned().collect();
        register_commands(&mut reg);
        assert_eq!(reg.all().cloned().collect::<Vec<_>>(), before);

        let mut empty = CommandRegistry::new();
        register_commands(&mut empty);
        assert_eq!(empty.all().count(), ALL_NAMES.len());
        assert_eq!(empty.get("workspace::Quit").unwrap().title, "Quit");
    }
}
