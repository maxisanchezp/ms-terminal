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
/// it carries a `key_char` and its modifiers are at most Shift. This mirrors the
/// condition under which the Linux backends insert `key_char`
/// (gpui-pre-linux wayland/window.rs `handle_input`, x11/window.rs).
pub fn is_text_input(k: &gpui_kit::Keystroke) -> bool {
    k.key_char.is_some() && k.modifiers.is_subset_of(&gpui_kit::Modifiers::shift())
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
        assert!(!is_text_input(&gk("", "dead_acute", None)));
    }
}
