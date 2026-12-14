//! Context-specific edits to the same layered keymap used by the input router.

use std::path::Path;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, IconName, Sizable as _, h_flex, v_flex,
};
use gpui_kit::*;
use ms_config::{KEYMAP_FILE, config_dir, read_config_file};
use ms_keymap::{Keymap, Keystroke};
use serde_json::{Value, json};

use crate::app_state::AppState;
use crate::keys::display_keystroke;

const CONTEXTS: &[&str] = &[
    "Global",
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

fn stack(context: &str) -> Vec<&str> {
    match context {
        "Global" => vec![],
        "Workspace" => vec!["Workspace"],
        "TerminalSearch" => vec!["Workspace", "Terminal", "TerminalSearch"],
        other => vec!["Workspace", other],
    }
}

struct Edit {
    action: &'static str,
    title: &'static str,
    old: Option<Keystroke>,
    new: Option<Keystroke>,
    error: Option<String>,
}

struct Recorder(WeakEntity<Shortcuts>);
impl Global for Recorder {}

pub(super) struct Shortcuts {
    context: &'static str,
    query: String,
    focus: FocusHandle,
    save_focus: FocusHandle,
    edit: Option<Edit>,
}

pub(crate) fn capture_key(key: &Keystroke, window: &mut Window, cx: &mut App) -> bool {
    let Some(view) = cx.try_global::<Recorder>().and_then(|r| r.0.upgrade()) else {
        return false;
    };
    if view.read(cx).edit.is_none() || !view.read(cx).focus.is_focused(window) {
        return false;
    }
    view.update(cx, |view, cx| {
        if key.key == "escape" && !key.ctrl && !key.alt && !key.shift && !key.super_key {
            view.cancel(cx);
        } else if let Some(edit) = &mut view.edit {
            edit.new = Some(key.clone());
            edit.error = None;
            window.focus(&view.save_focus, cx);
            cx.notify();
        }
    });
    true
}

fn persist(dir: &Path, context: &str, edit: &Edit, new: Option<&Keystroke>) -> Result<(), String> {
    let source = read_config_file(dir, KEYMAP_FILE)
        .map_err(|e| e.to_string())?
        .unwrap_or_else(|| "[]".into());
    let current =
        Keymap::with_user_overrides(&Keymap::defaults(), &source).map_err(|e| e.to_string())?;
    let contexts = stack(context);
    if let Some(old) = &edit.old
        && current.resolve(old, &contexts) != Some(edit.action)
    {
        return Err("This binding changed on disk. Cancel and select it again.".into());
    }
    if let Some(new) = new
        && let Some(owner) = current.resolve(new, &contexts)
        && owner != edit.action
    {
        return Err(format!(
            "{} is assigned to {owner} in this context.",
            display_keystroke(new)
        ));
    }
    let mut blocks: Vec<Value> = serde_json::from_str(&source).map_err(|e| e.to_string())?;
    let scope = (context != "Global").then_some(context);
    let index = blocks
        .iter()
        .rposition(|b| b["context"].as_str() == scope)
        .unwrap_or_else(|| {
            let mut block = json!({"bindings": {}});
            if let Some(context) = scope {
                block["context"] = context.into();
            }
            blocks.push(block);
            blocks.len() - 1
        });
    let bindings = blocks[index]["bindings"]
        .as_object_mut()
        .ok_or("Invalid bindings object")?;
    let mut set = |key: &Keystroke, value: Value| {
        bindings.retain(|s, _| s.parse::<Keystroke>().as_ref() != Ok(key));
        bindings.insert(key.to_string(), value);
    };
    if let Some(old) = &edit.old
        && Some(old) != new
    {
        set(old, Value::Null);
    }
    if let Some(new) = new {
        set(new, edit.action.into());
    }
    let encoded = serde_json::to_string_pretty(&blocks).map_err(|e| e.to_string())?;
    Keymap::with_user_overrides(&Keymap::defaults(), &encoded).map_err(|e| e.to_string())?;
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    ms_files::atomic_write(&dir.join(KEYMAP_FILE), (encoded + "\n").as_bytes())
        .map_err(|e| e.to_string())
}

impl Shortcuts {
    pub(super) fn new(cx: &mut Context<Self>) -> Self {
        cx.set_global(Recorder(cx.weak_entity()));
        Self {
            context: "Editor",
            query: String::new(),
            focus: cx.focus_handle(),
            save_focus: cx.focus_handle(),
            edit: None,
        }
    }

    pub(super) fn set_query(&mut self, query: String, cx: &mut Context<Self>) {
        if self.query != query {
            self.query = query;
            self.cancel(cx);
        }
    }

    fn matches(&self, command: &ms_keymap::CommandInfo) -> bool {
        let namespace = command
            .id
            .split_once("::")
            .map_or("", |(namespace, _)| namespace);
        super::matches_query(
            &self.query,
            &[
                "shortcuts keybindings",
                namespace,
                command.title,
                command.id,
            ],
        )
    }

    pub(super) fn has_matches(&self, cx: &App) -> bool {
        cx.global::<AppState>()
            .registry
            .all()
            .any(|command| self.matches(command))
    }

    pub(super) fn cancel(&mut self, cx: &mut Context<Self>) {
        self.edit = None;
        cx.notify();
    }

    fn start(
        &mut self,
        action: &'static str,
        title: &'static str,
        old: Option<Keystroke>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.edit = Some(Edit {
            action,
            title,
            old,
            new: None,
            error: None,
        });
        window.focus(&self.focus, cx);
        cx.notify();
    }

    fn commit(&mut self, remove: bool, cx: &mut Context<Self>) {
        let Some(edit) = &mut self.edit else { return };
        let result = config_dir()
            .ok_or_else(|| "No config directory is available".to_string())
            .and_then(|dir| {
                persist(
                    &dir,
                    self.context,
                    edit,
                    if remove { None } else { edit.new.as_ref() },
                )?;
                cx.global_mut::<AppState>().reload_keymap(&dir);
                Ok(())
            });
        match result {
            Ok(()) => self.edit = None,
            Err(e) => edit.error = Some(e),
        }
        cx.notify();
    }
}

impl Render for Shortcuts {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let context = self.context;
        let view = cx.weak_entity();
        let scope = Button::new("shortcut-context")
            .label(context)
            .small()
            .dropdown_caret(true)
            .dropdown_menu(move |mut menu, _, _| {
                for &name in CONTEXTS {
                    let view = view.clone();
                    menu = menu.item(PopupMenuItem::new(name).checked(name == context).on_click(
                        move |_, _, cx| {
                            let _ = view.update(cx, |this, cx| {
                                this.context = name;
                                this.cancel(cx);
                            });
                        },
                    ));
                }
                menu.scrollable(true)
            });
        let header = h_flex()
            .justify_between()
            .child("Shortcut context")
            .child(scope);
        if let Some(edit) = &self.edit {
            let label = edit
                .new
                .as_ref()
                .map(display_keystroke)
                .unwrap_or_else(|| "Press a shortcut…".into());
            return v_flex()
                .gap_3()
                .child(header)
                .child(edit.title)
                .child(
                    div()
                        .id("capture-shortcut")
                        .track_focus(&self.focus)
                        .p_3()
                        .border_1()
                        .border_color(cx.theme().primary)
                        .child(label)
                        .on_click(cx.listener(|this, _, w, cx| w.focus(&this.focus, cx))),
                )
                .children(
                    edit.error
                        .clone()
                        .map(|s| div().text_color(cx.theme().danger).child(s)),
                )
                .child(
                    h_flex()
                        .gap_2()
                        .child(
                            Button::new("save-shortcut")
                                .track_focus(&self.save_focus)
                                .label("Save")
                                .primary()
                                .disabled(edit.new.is_none())
                                .on_click(cx.listener(|this, _, _, cx| this.commit(false, cx))),
                        )
                        .children(edit.old.as_ref().map(|_| {
                            Button::new("remove-shortcut")
                                .label("Unbind")
                                .on_click(cx.listener(|this, _, _, cx| this.commit(true, cx)))
                        }))
                        .child(
                            Button::new("cancel-shortcut")
                                .label("Cancel")
                                .on_click(cx.listener(|this, _, _, cx| this.cancel(cx))),
                        ),
                )
                .into_any_element();
        }
        let state = cx.global::<AppState>();
        let contexts = stack(context);
        let mut commands: Vec<_> = state
            .registry
            .all()
            .filter(|command| self.matches(command))
            .collect();
        commands.sort_by_key(|c| c.title);
        let rows = commands.into_iter().enumerate().map(|(index, command)| {
            let (action, title) = (command.id, command.title);
            let keys = state.keymap.get().keystrokes_for(action, &contexts);
            let bindings = keys.into_iter().enumerate().map(|(i, key)| {
                Button::new(("shortcut", i))
                    .small()
                    .label(display_keystroke(&key))
                    .on_click(cx.listener(move |this, _, w, cx| {
                        this.start(action, title, Some(key.clone()), w, cx)
                    }))
            });
            h_flex()
                .id(("shortcut-row", index))
                .py_1()
                .gap_2()
                .border_b_1()
                .border_color(cx.theme().border)
                .child(div().flex_1().min_w_0().text_sm().child(title))
                .child(h_flex().gap_1().flex_wrap().children(bindings))
                .child(
                    Button::new("add-binding")
                        .small()
                        .ghost()
                        .icon(IconName::Plus)
                        .accessibility_label(format!("Add shortcut for {title}"))
                        .tooltip("Add shortcut")
                        .on_click(cx.listener(move |this, _, w, cx| {
                            this.start(action, title, None, w, cx)
                        })),
                )
        });
        v_flex()
            .gap_1()
            .child(header)
            .children(rows)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{Edit, persist, stack};
    use ms_config::KEYMAP_FILE;
    use ms_keymap::{Keymap, Keystroke};
    use std::fs;

    fn key(key: &str) -> Keystroke {
        key.parse().unwrap()
    }
    fn edit(action: &'static str, old: Option<&str>) -> Edit {
        Edit {
            action,
            title: action,
            old: old.map(key),
            new: None,
            error: None,
        }
    }
    #[test]
    fn replaces_an_inherited_binding_only_in_the_selected_context() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let source =
            r#"[{"context":"Terminal","bindings":{"Ctrl-Alt-K":"terminal::Copy"},"extra":true}]"#;
        fs::write(dir.join(KEYMAP_FILE), source).unwrap();
        let action = "workspace::NewTerminal";
        persist(
            dir,
            "Editor",
            &edit(action, Some("ctrl-shift-t")),
            Some(&key("ctrl-k")),
        )
        .unwrap();
        let saved = fs::read_to_string(dir.join(KEYMAP_FILE)).unwrap();
        assert!(saved.contains("\"extra\": true"));
        let km = Keymap::with_user_overrides(&Keymap::defaults(), &saved).unwrap();
        assert_eq!(km.resolve(&key("ctrl-shift-t"), &stack("Editor")), None);
        assert_eq!(km.resolve(&key("ctrl-k"), &stack("Editor")), Some(action));
        assert_eq!(
            km.resolve(&key("ctrl-shift-t"), &stack("Terminal")),
            Some(action)
        );
        assert_eq!(
            km.resolve(&key("ctrl-alt-k"), &stack("Terminal")),
            Some("terminal::Copy")
        );
    }

    #[test]
    fn can_add_and_unbind_a_previously_unassigned_command() {
        let tmp = tempfile::tempdir().unwrap();
        let action = "terminal::RenameTab";
        persist(
            tmp.path(),
            "Terminal",
            &edit(action, None),
            Some(&key("f8")),
        )
        .unwrap();
        persist(tmp.path(), "Terminal", &edit(action, Some("f8")), None).unwrap();
        let saved = fs::read_to_string(tmp.path().join(KEYMAP_FILE)).unwrap();
        assert_eq!(
            Keymap::with_user_overrides(&Keymap::defaults(), &saved)
                .unwrap()
                .resolve(&key("f8"), &stack("Terminal")),
            None
        );
    }

    #[test]
    fn conflicts_invalid_files_and_stale_bindings_are_preserved() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join(KEYMAP_FILE);
        for source in [
            "[]",
            "{",
            r#"[{"bindings":{"ctrl-p":"workspace::OpenFolder"}}]"#,
        ] {
            fs::write(&path, source).unwrap();
            let edit = edit("file_finder::Toggle", Some("ctrl-p"));
            assert!(persist(tmp.path(), "Global", &edit, Some(&key("ctrl-q"))).is_err());
            assert_eq!(fs::read_to_string(&path).unwrap(), source);
        }
    }

    #[test]
    fn terminal_search_can_override_its_inherited_quit_shortcut() {
        let tmp = tempfile::tempdir().unwrap();
        let action = "workspace::Quit";
        persist(
            tmp.path(),
            "TerminalSearch",
            &edit(action, Some("ctrl-q")),
            None,
        )
        .unwrap();
        let saved = fs::read_to_string(tmp.path().join(KEYMAP_FILE)).unwrap();
        let km = Keymap::with_user_overrides(&Keymap::defaults(), &saved).unwrap();
        assert_eq!(km.resolve(&key("ctrl-q"), &stack("TerminalSearch")), None);
        assert_eq!(km.resolve(&key("ctrl-q"), &stack("Global")), Some(action));
    }
}
