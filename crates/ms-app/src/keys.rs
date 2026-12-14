//! Conversion from GPUI keystrokes to ms-keymap keystrokes.

/// GPUI's key names for named keys (`"enter"`, `"pageup"`, `"f5"`, `"space"`, ...)
/// already match ms-keymap's, and letters are lowercase with the shift flag set
/// for capitals, so the conversion is a plain field mapping. `modifiers.platform`
/// (the Super key on Linux) becomes `super_key`; `function` has no counterpart.
pub fn to_ms_keystroke(k: &gpui_kit::Keystroke) -> ms_keymap::Keystroke {
    ms_keymap::Keystroke {
        ctrl: k.modifiers.control,
        shift: k.modifiers.shift,
        alt: k.modifiers.alt,
        super_key: k.modifiers.platform,
        key: k.key.to_lowercase(),
    }
}

/// True when the platform delivers this keystroke as text to the focused input
/// handler (`replace_text_in_range`) instead of the app having to encode it:
/// it carries printable text and its modifiers are at most Shift. macOS also
/// attaches control characters to named keys like Return and Tab, which the
/// terminal must encode as keys.
pub fn is_text_input(k: &gpui_kit::Keystroke) -> bool {
    k.key_char
        .as_deref()
        .is_some_and(|text| text.chars().any(|ch| !ch.is_control()))
        && k.modifiers.is_subset_of(&gpui_kit::Modifiers::shift())
}

/// A keystroke as shown in the palette, e.g. `Ctrl+Shift+P`, `Alt+PageUp`.
pub fn display_keystroke(k: &ms_keymap::Keystroke) -> String {
    let key = match k.key.as_str() {
        "pageup" => "PageUp".to_string(),
        "pagedown" => "PageDown".to_string(),
        name => {
            let mut chars = name.chars();
            chars
                .next()
                .map(|c| c.to_uppercase().chain(chars).collect())
                .unwrap_or_default()
        }
    };
    [
        (k.ctrl, "Ctrl"),
        (k.alt, "Alt"),
        (k.shift, "Shift"),
        (k.super_key, "Super"),
    ]
    .into_iter()
    .filter(|(on, _)| *on)
    .map(|(_, name)| name.to_string())
    .chain(std::iter::once(key))
    .collect::<Vec<_>>()
    .join("+")
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use gpui_kit::{Keystroke, Modifiers};

    pub fn gk(mods: &str, key: &str, key_char: Option<&str>) -> Keystroke {
        Keystroke {
            modifiers: Modifiers {
                control: mods.contains('c'),
                shift: mods.contains('s'),
                alt: mods.contains('a'),
                platform: mods.contains('p'),
                function: false,
            },
            key: key.into(),
            key_char: key_char.map(Into::into),
        }
    }

    #[test]
    fn ctrl_shift_p_converts() {
        assert_eq!(
            to_ms_keystroke(&gk("cs", "p", None)),
            "ctrl-shift-p".parse().unwrap()
        );
    }

    #[test]
    fn named_keys_convert() {
        for name in ["escape", "enter", "up", "pageup", "f5", "space", "tab"] {
            assert_eq!(
                to_ms_keystroke(&gk("", name, None)),
                name.parse().unwrap(),
                "{name}"
            );
        }
    }

    #[test]
    fn platform_modifier_is_super() {
        let k = to_ms_keystroke(&gk("p", "k", None));
        assert!(k.super_key && !k.ctrl && !k.alt && !k.shift);
    }

    #[test]
    fn shifted_letter_keeps_lowercase_key_and_shift() {
        // GPUI reports key "p" + shift + key_char "P"; encode_key uppercases.
        let k = to_ms_keystroke(&gk("s", "p", Some("P")));
        assert_eq!(k, "shift-p".parse().unwrap());
    }

    #[test]
    fn symbol_and_digit_keys_convert() {
        assert_eq!(
            to_ms_keystroke(&gk("c", "=", None)),
            "ctrl-=".parse().unwrap()
        );
        assert_eq!(
            to_ms_keystroke(&gk("c", "-", None)),
            "ctrl--".parse().unwrap()
        );
        assert_eq!(
            to_ms_keystroke(&gk("c", "0", None)),
            "ctrl-0".parse().unwrap()
        );
    }

    #[test]
    fn plain_and_shifted_chars_are_text_input() {
        assert!(is_text_input(&gk("", "a", Some("a"))));
        assert!(is_text_input(&gk("s", "a", Some("A"))));
        assert!(is_text_input(&gk("", "space", Some(" "))));
        // A dead-key / compose result: key is the keysym name, key_char the text.
        assert!(is_text_input(&gk("", "eacute", Some("é"))));
    }

    #[test]
    fn modified_or_charless_keys_are_not_text_input() {
        assert!(!is_text_input(&gk("a", "b", Some("b"))));
        assert!(!is_text_input(&gk("c", "c", None)));
        assert!(!is_text_input(&gk("", "tab", None)));
        assert!(!is_text_input(&gk("", "enter", None)));
        assert!(!is_text_input(&gk("", "enter", Some("\n"))));
        assert!(!is_text_input(&gk("", "tab", Some("\t"))));
        assert!(!is_text_input(&gk("", "dead_acute", None)));
    }

    #[test]
    fn display_shows_modifiers_in_order_and_capitalised_key() {
        let d = |s: &str| display_keystroke(&s.parse().unwrap());
        assert_eq!(d("ctrl-shift-p"), "Ctrl+Shift+P");
        assert_eq!(d("ctrl-alt-super-k"), "Ctrl+Alt+Super+K");
        assert_eq!(d("alt-shift-x"), "Alt+Shift+X");
    }

    #[test]
    fn display_prettifies_named_and_symbol_keys() {
        let d = |s: &str| display_keystroke(&s.parse().unwrap());
        assert_eq!(d("alt-pageup"), "Alt+PageUp");
        assert_eq!(d("pagedown"), "PageDown");
        assert_eq!(d("ctrl-f5"), "Ctrl+F5");
        assert_eq!(d("escape"), "Escape");
        assert_eq!(d("ctrl-="), "Ctrl+=");
        assert_eq!(d("ctrl-0"), "Ctrl+0");
    }
}
