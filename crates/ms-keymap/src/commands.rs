use crate::{Keymap, Keystroke};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommandInfo {
    pub id: &'static str,
    pub title: &'static str,
}

#[derive(Clone, Debug, Default)]
pub struct CommandRegistry {
    commands: Vec<CommandInfo>,
}

impl CommandRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Re-registering an id replaces its title but keeps its original position.
    pub fn register(&mut self, id: &'static str, title: &'static str) {
        match self.commands.iter_mut().find(|c| c.id == id) {
            Some(existing) => existing.title = title,
            None => self.commands.push(CommandInfo { id, title }),
        }
    }

    pub fn get(&self, id: &str) -> Option<&CommandInfo> {
        self.commands.iter().find(|c| c.id == id)
    }

    pub fn all(&self) -> impl Iterator<Item = &CommandInfo> {
        self.commands.iter()
    }

    pub fn with_builtin_commands() -> Self {
        let mut r = Self::new();
        for (id, title) in [
            ("command_palette::Toggle", "Command Palette"),
            ("workspace::SearchAllFiles", "Search in All Files"),
            ("file_finder::Toggle", "Open File"),
            (
                "workspace::FocusSidebar",
                "Switch Focus Between Sidebar and Content",
            ),
            ("workspace::ToggleExplorer", "Toggle File Explorer"),
            ("workspace::ToggleGitPanel", "Toggle Git Panel"),
            ("editor::Find", "Find in File"),
            ("editor::Save", "Save"),
            ("editor::Cut", "Cut Text"),
            ("editor::Redo", "Redo"),
            ("editor::ToggleSoftWrap", "Toggle Soft Wrap"),
            ("editor::SelectNextOccurrence", "Select Next Occurrence"),
            ("editor::DuplicateLineUp", "Duplicate Line Up"),
            ("editor::DuplicateLineDown", "Duplicate Line Down"),
            ("editor::MoveLineUp", "Move Line Up"),
            ("editor::MoveLineDown", "Move Line Down"),
            ("editor::DeleteLine", "Delete Line"),
            ("editor::ToggleComment", "Toggle Line Comment"),
            ("terminal::SearchScrollback", "Search Terminal Scrollback"),
            ("terminal::Copy", "Copy"),
            ("terminal::Paste", "Paste"),
            ("terminal::Cut", "Cut Terminal Selection"),
            ("terminal::SelectAll", "Select All Terminal Output"),
            ("terminal::Reset", "Clear Terminal"),
            ("terminal::PageUp", "Scroll Terminal Up One Page"),
            ("terminal::PageDown", "Scroll Terminal Down One Page"),
            ("terminal::ScrollTop", "Scroll to Top of Terminal"),
            ("terminal::ScrollBottom", "Scroll to Bottom of Terminal"),
            ("workspace::NewWindow", "New Window"),
            ("workspace::OpenKeymap", "Open Keymap File"),
            ("workspace::ToggleAutoSave", "Toggle AutoSave"),
            ("workspace::ShowPreferences", "Open Settings"),
            ("workspace::EditTheme", "Edit Current Theme"),
            ("workspace::DuplicateTheme", "Duplicate Current Theme"),
            ("workspace::OpenSettings", "Open Settings File"),
            ("workspace::NewTerminal", "New Terminal"),
            ("workspace::ConnectSsh", "Connect via SSH..."),
            ("workspace::CheckForUpdates", "Check for Updates"),
            ("workspace::CloseTab", "Close Tab"),
            ("workspace::ReopenClosedFile", "Reopen Closed File"),
            ("workspace::SplitRight", "Split Right"),
            ("workspace::SplitDown", "Split Down"),
            ("workspace::NextTab", "Next Tab"),
            ("workspace::PrevTab", "Previous Tab"),
            ("workspace::FocusPaneLeft", "Focus Pane Left"),
            ("workspace::FocusPaneRight", "Focus Pane Right"),
            ("workspace::FocusPaneUp", "Focus Pane Up"),
            ("workspace::FocusPaneDown", "Focus Pane Down"),
            ("workspace::FontLarger", "Increase Font Size"),
            ("workspace::FontSmaller", "Decrease Font Size"),
            ("workspace::FontReset", "Reset Font Size"),
            ("workspace::Quit", "Quit"),
            ("theme::Select", "Select Theme"),
            ("terminal::RenameTab", "Rename Terminal Tab"),
            ("terminal::Clear", "Clear Scrollback"),
            ("workspace::OpenFolder", "Open Folder"),
            ("explorer::NewFile", "New File"),
            ("explorer::NewFolder", "New Folder"),
            ("explorer::Rename", "Rename"),
            ("explorer::SelectAll", "Select All Explorer Items"),
            ("explorer::Copy", "Copy Files"),
            ("explorer::Cut", "Cut File"),
            ("explorer::Paste", "Paste Files"),
            ("explorer::PasteMove", "Paste and Move Files"),
            ("explorer::Trash", "Move to Trash"),
            ("explorer::Expand", "Expand Folder"),
            ("explorer::Collapse", "Collapse Folder"),
            ("explorer::ToggleHiddenFiles", "Toggle Hidden Files"),
            ("git::Commit", "Git: Commit"),
            ("git::Fetch", "Git: Fetch"),
            ("git::Pull", "Git: Pull"),
            ("git::Push", "Git: Push"),
            ("git::Refresh", "Git: Refresh"),
            ("usage::Open", "Open AI Usage"),
        ] {
            r.register(id, title);
        }
        r
    }
}

impl Keymap {
    /// Actions bound anywhere in the keymap that are not in `registry`,
    /// deduplicated, in order of first appearance (lowest precedence first).
    pub fn unknown_actions(&self, registry: &CommandRegistry) -> Vec<String> {
        let mut unknown: Vec<String> = Vec::new();
        for action in self.bound_actions() {
            if registry.get(action).is_none() && !unknown.iter().any(|u| u == action) {
                unknown.push(action.to_string());
            }
        }
        unknown
    }

    /// Keystrokes that resolve to `action` in `context_stack`, ordered by
    /// first appearance scanning blocks from highest to lowest precedence,
    /// without duplicates.
    pub fn keystrokes_for(&self, action: &str, context_stack: &[&str]) -> Vec<Keystroke> {
        let mut found: Vec<Keystroke> = Vec::new();
        for keystroke in self.candidate_keystrokes(action) {
            if !found.contains(keystroke) && self.resolve(keystroke, context_stack) == Some(action)
            {
                found.push(keystroke.clone());
            }
        }
        found
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_reference_only_builtin_commands() {
        assert!(
            Keymap::defaults()
                .unknown_actions(&CommandRegistry::with_builtin_commands())
                .is_empty()
        );
    }

    #[test]
    fn unknown_user_action_is_reported() {
        let km = Keymap::with_user_overrides(
            &Keymap::defaults(),
            r#"[{"bindings":{"ctrl-k":"nope::Nothing"}}]"#,
        )
        .unwrap();
        assert_eq!(
            km.unknown_actions(&CommandRegistry::with_builtin_commands()),
            vec!["nope::Nothing".to_string()]
        );
    }

    #[test]
    fn reverse_lookup_respects_context() {
        let km = Keymap::defaults();
        let ctrl_p: Keystroke = "ctrl-p".parse().unwrap();
        assert!(
            km.keystrokes_for("file_finder::Toggle", &["Workspace", "Editor"])
                .contains(&ctrl_p)
        );
        assert!(
            km.keystrokes_for("file_finder::Toggle", &["Workspace", "Terminal"])
                .contains(&ctrl_p)
        );
    }

    #[test]
    fn reverse_lookup_skips_unbound_and_shadowed() {
        let km = Keymap::with_user_overrides(
            &Keymap::defaults(),
            r#"[{"bindings":{"ctrl-p":null,"ctrl-k":"file_finder::Toggle"}}]"#,
        )
        .unwrap();
        let ctrl_p: Keystroke = "ctrl-p".parse().unwrap();
        let ctrl_k: Keystroke = "ctrl-k".parse().unwrap();
        let found = km.keystrokes_for("file_finder::Toggle", &["Workspace", "Editor"]);
        assert!(!found.contains(&ctrl_p));
        assert_eq!(found, vec![ctrl_k]);
    }

    #[test]
    fn reverse_lookup_orders_by_precedence_and_dedupes() {
        let km = Keymap::with_user_overrides(
            &Keymap::defaults(),
            r#"[{"bindings":{"ctrl-k":"file_finder::Toggle","ctrl-j":"file_finder::Toggle"}},
                {"bindings":{"ctrl-k":"file_finder::Toggle"}}]"#,
        )
        .unwrap();
        let found = km.keystrokes_for("file_finder::Toggle", &["Workspace", "Editor"]);
        let names: Vec<String> = found.iter().map(|k| k.to_string()).collect();
        assert_eq!(names, ["ctrl-k", "ctrl-j", "ctrl-p"]);
    }

    #[test]
    fn registry_keeps_order_and_dedupes() {
        let mut r = CommandRegistry::new();
        r.register("a::A", "A");
        r.register("b::B", "B");
        r.register("a::A", "A2");
        let ids: Vec<_> = r.all().map(|c| c.id).collect();
        assert_eq!(ids, ["a::A", "b::B"]);
        assert_eq!(r.get("a::A").unwrap().title, "A2");
    }

    fn ks(s: &str) -> Keystroke {
        s.parse().unwrap()
    }

    #[test]
    fn task7_default_bindings_resolve_globally() {
        let km = Keymap::defaults();
        for (key, action) in [
            ("ctrl-shift-t", "workspace::NewTerminal"),
            ("ctrl-shift-w", "workspace::CloseTab"),
            ("ctrl-shift-o", "workspace::ReopenClosedFile"),
            ("ctrl-shift-d", "workspace::SplitRight"),
            ("ctrl-shift-alt-d", "workspace::SplitDown"),
            ("ctrl-tab", "workspace::NextTab"),
            ("ctrl-shift-tab", "workspace::PrevTab"),
            ("ctrl-alt-left", "workspace::FocusPaneLeft"),
            ("ctrl-alt-right", "workspace::FocusPaneRight"),
            ("ctrl-alt-up", "workspace::FocusPaneUp"),
            ("ctrl-alt-down", "workspace::FocusPaneDown"),
            ("ctrl-=", "workspace::FontLarger"),
            ("ctrl--", "workspace::FontSmaller"),
            ("ctrl-0", "workspace::FontReset"),
            ("ctrl-q", "workspace::Quit"),
        ] {
            for stack in [&["Workspace"][..], &["Workspace", "Terminal"][..]] {
                if key == "ctrl-q" && stack.contains(&"Terminal") {
                    continue;
                }
                assert_eq!(
                    km.resolve(&ks(key), stack),
                    Some(action),
                    "{key} in {stack:?}"
                );
            }
        }
        assert_eq!(
            km.resolve(&ks("ctrl-shift-r"), &["Workspace", "Terminal"]),
            Some("terminal::RenameTab")
        );
    }

    #[test]
    fn ctrl_q_reaches_the_program_inside_a_terminal() {
        let km = Keymap::defaults();
        assert_eq!(km.resolve(&ks("ctrl-q"), &["Workspace", "Terminal"]), None);
        assert_eq!(
            km.resolve(&ks("ctrl-q"), &["Workspace", "Editor"]),
            Some("workspace::Quit")
        );
    }

    #[test]
    fn theme_selection_is_palette_only_and_clear_has_a_terminal_shortcut() {
        let reg = CommandRegistry::with_builtin_commands();
        assert_eq!(reg.get("theme::Select").unwrap().title, "Select Theme");
        assert_eq!(
            reg.get("terminal::Clear").unwrap().title,
            "Clear Scrollback"
        );
        assert_eq!(reg.get("terminal::Reset").unwrap().title, "Clear Terminal");
        let km = Keymap::defaults();
        assert!(
            km.keystrokes_for("theme::Select", &["Workspace"])
                .is_empty()
        );
        assert_eq!(
            km.resolve(&ks("ctrl-shift-k"), &["Workspace", "Terminal"]),
            Some("terminal::Clear")
        );
    }

    #[test]
    fn new_bound_commands_have_titles() {
        let reg = CommandRegistry::with_builtin_commands();
        assert_eq!(
            reg.get("workspace::NewTerminal").unwrap().title,
            "New Terminal"
        );
        assert_eq!(reg.get("workspace::CloseTab").unwrap().title, "Close Tab");
        assert_eq!(
            reg.get("workspace::SplitRight").unwrap().title,
            "Split Right"
        );
        assert_eq!(reg.get("workspace::SplitDown").unwrap().title, "Split Down");
        assert_eq!(reg.get("workspace::Quit").unwrap().title, "Quit");
    }
}
