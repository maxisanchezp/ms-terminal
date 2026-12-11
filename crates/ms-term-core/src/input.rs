//! Encoding of keystrokes and pastes into the bytes sent to the PTY.

use alacritty_terminal::term::TermMode;
use ms_keymap::Keystroke;

/// Encode a keystroke for the PTY.
///
/// Handles named keys and single chars only: the UI must send typed/IME text
/// directly, and shifted symbols arrive as the already-shifted char.
/// `None` means nothing should be sent.
pub fn encode_key(k: &Keystroke, mode: TermMode) -> Option<Vec<u8>> {
    if k.super_key {
        return None;
    }
    let has_mod = k.shift || k.alt || k.ctrl;
    let m = 1 + u8::from(k.shift) + 2 * u8::from(k.alt) + 4 * u8::from(k.ctrl);
    let app_cursor = mode.contains(TermMode::APP_CURSOR);

    // Ctrl+Enter in interactive terminal composers maps to Ctrl+J, the
    // portable line-insertion key supported by Codex CLI and Claude Code.
    if k.key == "enter" && k.ctrl && !k.shift && !k.alt {
        return Some(vec![b'\n']);
    }

    // Keys that carry the modifier as a CSI parameter (no ESC prefix).
    let csi_final = |c: char| -> Vec<u8> {
        if has_mod {
            format!("\x1b[1;{m}{c}").into_bytes()
        } else if app_cursor {
            format!("\x1bO{c}").into_bytes()
        } else {
            format!("\x1b[{c}").into_bytes()
        }
    };
    let tilde = |n: u8| -> Vec<u8> {
        if has_mod {
            format!("\x1b[{n};{m}~").into_bytes()
        } else {
            format!("\x1b[{n}~").into_bytes()
        }
    };
    let function = |c: char| -> Vec<u8> {
        if has_mod {
            format!("\x1b[1;{m}{c}").into_bytes()
        } else {
            format!("\x1bO{c}").into_bytes()
        }
    };

    let body: Vec<u8> = match k.key.as_str() {
        "up" => return Some(csi_final('A')),
        "down" => return Some(csi_final('B')),
        "right" => return Some(csi_final('C')),
        "left" => return Some(csi_final('D')),
        "home" => return Some(csi_final('H')),
        "end" => return Some(csi_final('F')),
        "pageup" => return Some(tilde(5)),
        "pagedown" => return Some(tilde(6)),
        "delete" => return Some(tilde(3)),
        "insert" => return Some(tilde(2)),
        "f1" => return Some(function('P')),
        "f2" => return Some(function('Q')),
        "f3" => return Some(function('R')),
        "f4" => return Some(function('S')),
        "f5" => return Some(tilde(15)),
        "f6" => return Some(tilde(17)),
        "f7" => return Some(tilde(18)),
        "f8" => return Some(tilde(19)),
        "f9" => return Some(tilde(20)),
        "f10" => return Some(tilde(21)),
        "f11" => return Some(tilde(23)),
        "f12" => return Some(tilde(24)),
        // Ctrl+J (LF) inserts a line break in multiline terminal prompts.
        "enter" if k.ctrl && !k.shift && !k.alt => vec![b'\n'],
        "enter" => b"\r".to_vec(),
        "escape" => vec![0x1b],
        "backspace" => vec![if k.ctrl { 0x08 } else { 0x7f }],
        "space" => vec![if k.ctrl { 0x00 } else { b' ' }],
        "tab" => {
            if k.ctrl {
                return None;
            }
            if k.shift {
                b"\x1b[Z".to_vec()
            } else {
                b"\t".to_vec()
            }
        }
        key => {
            let mut chars = key.chars();
            let c = chars.next()?;
            if chars.next().is_some() {
                return None;
            }
            if k.ctrl {
                vec![ctrl_byte(c)?]
            } else if k.shift && c.is_alphabetic() {
                c.to_uppercase().to_string().into_bytes()
            } else {
                c.to_string().into_bytes()
            }
        }
    };

    if k.alt {
        let mut out = vec![0x1b];
        out.extend(body);
        Some(out)
    } else {
        Some(body)
    }
}

/// Control byte for `ctrl-<c>`, if one exists.
fn ctrl_byte(c: char) -> Option<u8> {
    match c {
        'a'..='z' | 'A'..='Z' => Some(c.to_ascii_lowercase() as u8 - b'a' + 1),
        '[' => Some(0x1b),
        '\\' => Some(0x1c),
        ']' => Some(0x1d),
        '/' => Some(0x1f),
        _ => None,
    }
}

/// Encode pasted text, bracketed when the program asked for it.
pub fn encode_paste(text: &str, mode: TermMode) -> Vec<u8> {
    const END: &str = "\x1b[201~";
    if mode.contains(TermMode::BRACKETED_PASTE) {
        let mut out = b"\x1b[200~".to_vec();
        let mut clean = text.to_owned();
        while clean.contains(END) {
            clean = clean.replace(END, "");
        }
        out.extend(clean.into_bytes());
        out.extend(END.as_bytes());
        out
    } else {
        text.replace("\r\n", "\n").replace('\n', "\r").into_bytes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ks(s: &str) -> Keystroke {
        s.parse().unwrap()
    }
    fn enc(s: &str) -> Option<Vec<u8>> {
        encode_key(&ks(s), TermMode::empty())
    }
    fn b(s: &str) -> Option<Vec<u8>> {
        Some(s.as_bytes().to_vec())
    }

    #[test]
    fn ctrl_p_is_0x10() {
        assert_eq!(enc("ctrl-p"), Some(vec![0x10]));
    }
    #[test]
    fn ctrl_f_is_0x06() {
        assert_eq!(enc("ctrl-f"), Some(vec![0x06]));
    }
    #[test]
    fn alt_prefixes_escape() {
        assert_eq!(enc("alt-b"), b("\x1bb"));
    }
    #[test]
    fn arrows_respect_app_cursor() {
        assert_eq!(enc("up"), b("\x1b[A"));
        assert_eq!(encode_key(&ks("up"), TermMode::APP_CURSOR), b("\x1bOA"));
        assert_eq!(encode_key(&ks("left"), TermMode::APP_CURSOR), b("\x1bOD"));
    }
    #[test]
    fn ctrl_right_is_modified() {
        assert_eq!(enc("ctrl-right"), b("\x1b[1;5C"));
        assert_eq!(
            encode_key(&ks("ctrl-right"), TermMode::APP_CURSOR),
            b("\x1b[1;5C")
        );
        assert_eq!(enc("shift-alt-up"), b("\x1b[1;4A"));
    }
    #[test]
    fn shift_tab() {
        assert_eq!(enc("shift-tab"), b("\x1b[Z"));
        assert_eq!(enc("tab"), b("\t"));
        assert_eq!(enc("ctrl-tab"), None);
    }
    #[test]
    fn f5() {
        assert_eq!(enc("f5"), b("\x1b[15~"));
        assert_eq!(enc("f12"), b("\x1b[24~"));
        assert_eq!(enc("f1"), b("\x1bOP"));
        assert_eq!(enc("f4"), b("\x1bOS"));
    }
    #[test]
    fn super_is_not_sent() {
        assert_eq!(enc("super-k"), None);
    }
    #[test]
    fn utf8_char() {
        let k = Keystroke {
            ctrl: false,
            shift: false,
            alt: false,
            super_key: false,
            key: "é".into(),
        };
        assert_eq!(
            encode_key(&k, TermMode::empty()),
            Some("é".as_bytes().to_vec())
        );
    }
    #[test]
    fn plain_and_shifted_letters() {
        assert_eq!(enc("a"), b("a"));
        assert_eq!(enc("shift-a"), b("A"));
        assert_eq!(enc("shift-1"), b("1"));
    }
    #[test]
    fn ctrl_punctuation() {
        assert_eq!(enc("ctrl-["), Some(vec![0x1b]));
        assert_eq!(enc("ctrl-\\"), Some(vec![0x1c]));
        assert_eq!(enc("ctrl-]"), Some(vec![0x1d]));
        assert_eq!(enc("ctrl-/"), Some(vec![0x1f]));
        assert_eq!(enc("ctrl-space"), Some(vec![0x00]));
        assert_eq!(enc("ctrl-shift-p"), Some(vec![0x10]));
        assert_eq!(enc("ctrl-1"), None);
        assert_eq!(enc("alt-ctrl-p"), Some(vec![0x1b, 0x10]));
    }
    #[test]
    fn simple_named_keys() {
        assert_eq!(enc("enter"), b("\r"));
        assert_eq!(enc("ctrl-enter"), b("\n"));
        assert_eq!(enc("backspace"), Some(vec![0x7f]));
        assert_eq!(enc("escape"), Some(vec![0x1b]));
        assert_eq!(enc("space"), b(" "));
        assert_eq!(enc("alt-space"), b("\x1b "));
        assert_eq!(enc("alt-enter"), b("\x1b\r"));
        assert_eq!(enc("alt-backspace"), Some(vec![0x1b, 0x7f]));
        assert_eq!(enc("ctrl-backspace"), Some(vec![0x08]));
    }
    #[test]
    fn navigation_keys() {
        assert_eq!(enc("home"), b("\x1b[H"));
        assert_eq!(enc("end"), b("\x1b[F"));
        assert_eq!(encode_key(&ks("home"), TermMode::APP_CURSOR), b("\x1bOH"));
        assert_eq!(encode_key(&ks("end"), TermMode::APP_CURSOR), b("\x1bOF"));
        assert_eq!(enc("pageup"), b("\x1b[5~"));
        assert_eq!(enc("pagedown"), b("\x1b[6~"));
        assert_eq!(enc("delete"), b("\x1b[3~"));
        assert_eq!(enc("insert"), b("\x1b[2~"));
    }
    #[test]
    fn modified_non_arrow_keys() {
        assert_eq!(enc("ctrl-home"), b("\x1b[1;5H"));
        assert_eq!(enc("shift-end"), b("\x1b[1;2F"));
        assert_eq!(enc("ctrl-delete"), b("\x1b[3;5~"));
        assert_eq!(enc("alt-pageup"), b("\x1b[5;3~"));
        assert_eq!(enc("ctrl-f5"), b("\x1b[15;5~"));
        assert_eq!(enc("shift-f1"), b("\x1b[1;2P"));
    }
    #[test]
    fn unknown_names_are_none() {
        assert_eq!(enc("capslock"), None);
        assert_eq!(enc("f13"), None);
    }
    #[test]
    fn bracketed_paste_wraps_and_sanitizes() {
        assert_eq!(
            encode_paste("a\x1b[201~b", TermMode::BRACKETED_PASTE),
            b"\x1b[200~ab\x1b[201~".to_vec()
        );
    }
    #[test]
    fn bracketed_paste_nested_end_marker_is_removed() {
        let out = encode_paste("x\x1b[20\x1b[201~1~y", TermMode::BRACKETED_PASTE);
        assert_eq!(out, b"\x1b[200~xy\x1b[201~".to_vec());
        let body = &out[6..out.len() - 6];
        assert!(!body.windows(6).any(|w| w == b"\x1b[201~"));
    }
    #[test]
    fn plain_paste_normalizes_crlf() {
        assert_eq!(encode_paste("a\r\nb", TermMode::empty()), b"a\rb".to_vec());
    }
    #[test]
    fn plain_paste_converts_newlines() {
        assert_eq!(encode_paste("a\nb", TermMode::empty()), b"a\rb".to_vec());
    }
}
