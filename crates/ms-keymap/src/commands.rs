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
            ("workspace::ToggleExplorer", "Toggle File Explorer"),
            ("workspace::ToggleGitPanel", "Toggle Git Panel"),
            ("editor::Find", "Find in File"),
            ("terminal::Copy", "Copy"),
            ("terminal::Paste", "Paste"),
            ("workspace::OpenKeymap", "Open Keymap File"),
            ("workspace::OpenSettings", "Open Settings File"),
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
            !km.keystrokes_for("file_finder::Toggle", &["Workspace", "Terminal"])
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
}
