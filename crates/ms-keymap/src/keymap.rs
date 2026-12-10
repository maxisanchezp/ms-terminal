use std::fmt;

use serde::Deserialize;
use serde_json::{Map, Value};

use crate::Keystroke;

#[derive(Clone, Debug, PartialEq)]
struct Block {
    context: Option<String>,
    bindings: Vec<(Keystroke, Option<String>)>,
}

#[derive(Deserialize)]
struct RawBlock {
    context: Option<String>,
    bindings: Map<String, Value>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum KeymapError {
    Json(String),
    Keystroke {
        context: Option<String>,
        key: String,
        reason: String,
    },
}

impl fmt::Display for KeymapError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            KeymapError::Json(msg) => write!(f, "invalid keymap JSON: {msg}"),
            KeymapError::Keystroke {
                context,
                key,
                reason,
            } => match context {
                Some(c) => write!(
                    f,
                    "invalid keystroke \"{key}\" in context \"{c}\": {reason}"
                ),
                None => write!(
                    f,
                    "invalid keystroke \"{key}\" in global bindings: {reason}"
                ),
            },
        }
    }
}

impl std::error::Error for KeymapError {}

/// Layered, context-aware keymap. Blocks are stored in precedence order
/// (earlier = lower precedence): defaults first, then user blocks.
#[derive(Clone, Debug, PartialEq)]
pub struct Keymap {
    blocks: Vec<Block>,
}

impl Keymap {
    pub fn defaults() -> Keymap {
        let blocks = parse_blocks(include_str!("../default-keymap.json"))
            .expect("default-keymap.json must be valid");
        Keymap { blocks }
    }

    pub fn with_user_overrides(defaults: &Keymap, user_json: &str) -> Result<Keymap, KeymapError> {
        let mut blocks = defaults.blocks.clone();
        blocks.extend(parse_blocks(user_json)?);
        Ok(Keymap { blocks })
    }

    /// `context_stack` is ordered outer to inner. `None` means unbound or
    /// explicitly unbound (pass through to the focused element).
    pub fn resolve(&self, keystroke: &Keystroke, context_stack: &[&str]) -> Option<&str> {
        let contexts = context_stack
            .iter()
            .rev()
            .map(|c| Some(*c))
            .chain(std::iter::once(None));
        for ctx in contexts {
            for block in self.blocks.iter().rev() {
                if block.context.as_deref() != ctx {
                    continue;
                }
                if let Some((_, action)) = block.bindings.iter().rev().find(|(k, _)| k == keystroke)
                {
                    // A terminal pass-through belongs to the shell. In its search field,
                    // continue to the workspace bindings. An explicit TerminalSearch
                    // override (including null) has already taken precedence.
                    if action.is_none()
                        && ctx == Some("Terminal")
                        && context_stack.last() == Some(&"TerminalSearch")
                    {
                        break;
                    }
                    return action.as_deref();
                }
            }
        }
        None
    }
}

impl Keymap {
    /// Every bound (non-null) action, lowest-precedence block first.
    pub(crate) fn bound_actions(&self) -> impl Iterator<Item = &str> {
        self.blocks
            .iter()
            .flat_map(|b| b.bindings.iter())
            .filter_map(|(_, a)| a.as_deref())
    }

    /// Keystrokes bound to `action` in any block, highest-precedence block first.
    pub(crate) fn candidate_keystrokes<'a>(
        &'a self,
        action: &'a str,
    ) -> impl Iterator<Item = &'a Keystroke> {
        self.blocks
            .iter()
            .rev()
            .flat_map(|b| b.bindings.iter())
            .filter(move |(_, a)| a.as_deref() == Some(action))
            .map(|(k, _)| k)
    }
}

fn parse_blocks(json: &str) -> Result<Vec<Block>, KeymapError> {
    let raw: Vec<RawBlock> =
        serde_json::from_str(json).map_err(|e| KeymapError::Json(e.to_string()))?;
    raw.into_iter()
        .map(|rb| {
            let bindings = rb
                .bindings
                .into_iter()
                .map(|(key, value)| {
                    let keystroke =
                        key.parse::<Keystroke>()
                            .map_err(|e| KeymapError::Keystroke {
                                context: rb.context.clone(),
                                key: key.clone(),
                                reason: e.0,
                            })?;
                    let action = match value {
                        Value::Null => None,
                        Value::String(s) => Some(s),
                        other => {
                            return Err(KeymapError::Json(format!(
                                "binding \"{key}\" must be a string or null, got {other}"
                            )));
                        }
                    };
                    Ok((keystroke, action))
                })
                .collect::<Result<Vec<_>, KeymapError>>()?;
            Ok(Block {
                context: rb.context,
                bindings,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ks(s: &str) -> Keystroke {
        s.parse().unwrap()
    }

    #[test]
    fn global_binding_resolves_everywhere() {
        let km = Keymap::defaults();
        assert_eq!(
            km.resolve(&ks("ctrl-shift-p"), &["Workspace", "Terminal"]),
            Some("command_palette::Toggle")
        );
        assert_eq!(
            km.resolve(&ks("ctrl-shift-p"), &["Workspace", "Editor"]),
            Some("command_palette::Toggle")
        );
    }

    #[test]
    fn ctrl_p_opens_file_in_editor_and_terminal() {
        let km = Keymap::defaults();
        assert_eq!(
            km.resolve(&ks("ctrl-p"), &["Workspace", "Editor"]),
            Some("file_finder::Toggle")
        );
        assert_eq!(
            km.resolve(&ks("ctrl-p"), &["Workspace", "Terminal"]),
            Some("file_finder::Toggle")
        );
    }

    #[test]
    fn ctrl_f_is_find_in_editor_and_unbound_in_terminal() {
        let km = Keymap::defaults();
        assert_eq!(
            km.resolve(&ks("ctrl-f"), &["Workspace", "Editor"]),
            Some("editor::Find")
        );
        assert_eq!(km.resolve(&ks("ctrl-f"), &["Workspace", "Terminal"]), None);
    }

    #[test]
    fn user_override_beats_default_in_same_context() {
        let km = Keymap::with_user_overrides(
            &Keymap::defaults(),
            r#"[{"bindings":{"ctrl-shift-p":"workspace::ToggleExplorer"}}]"#,
        )
        .unwrap();
        assert_eq!(
            km.resolve(&ks("ctrl-shift-p"), &["Workspace"]),
            Some("workspace::ToggleExplorer")
        );
    }

    #[test]
    fn user_can_unbind_with_null() {
        let km =
            Keymap::with_user_overrides(&Keymap::defaults(), r#"[{"bindings":{"ctrl-p":null}}]"#)
                .unwrap();
        assert_eq!(km.resolve(&ks("ctrl-p"), &["Workspace", "Editor"]), None);
    }

    #[test]
    fn invalid_json_is_error_not_panic() {
        assert!(matches!(
            Keymap::with_user_overrides(&Keymap::defaults(), "[{"),
            Err(KeymapError::Json(_))
        ));
    }

    #[test]
    fn bad_keystroke_is_reported_with_context() {
        let err = Keymap::with_user_overrides(
            &Keymap::defaults(),
            r#"[{"context":"Editor","bindings":{"hyper-x":"editor::Find"}}]"#,
        )
        .unwrap_err();
        assert!(matches!(err, KeymapError::Keystroke { ref key, .. } if key == "hyper-x"));
    }

    #[test]
    fn non_string_binding_value_is_error() {
        let r = Keymap::with_user_overrides(&Keymap::defaults(), r#"[{"bindings":{"ctrl-k":42}}]"#);
        assert!(r.is_err());
    }

    #[test]
    fn empty_user_file_equals_defaults() {
        let km = Keymap::with_user_overrides(&Keymap::defaults(), "[]").unwrap();
        assert_eq!(
            km.resolve(&ks("ctrl-p"), &["Workspace", "Editor"]),
            Some("file_finder::Toggle")
        );
    }

    #[test]
    fn user_global_does_not_beat_default_context_block() {
        let km =
            Keymap::with_user_overrides(&Keymap::defaults(), r#"[{"bindings":{"ctrl-q":"x::Y"}}]"#)
                .unwrap();
        assert_eq!(km.resolve(&ks("ctrl-q"), &["Workspace", "Terminal"]), None);
    }

    #[test]
    fn user_context_block_beats_default_context_block() {
        let km = Keymap::with_user_overrides(
            &Keymap::defaults(),
            r#"[{"context":"Terminal","bindings":{"ctrl-p":"x::Y"}}]"#,
        )
        .unwrap();
        assert_eq!(
            km.resolve(&ks("ctrl-p"), &["Workspace", "Terminal"]),
            Some("x::Y")
        );
    }
}
