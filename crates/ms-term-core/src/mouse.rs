//! Encoding of mouse events and wheel scrolling into PTY bytes.

use crate::selection::GridPoint;
use alacritty_terminal::term::TermMode;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MouseButton {
    Left,
    Middle,
    Right,
    WheelUp,
    WheelDown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MouseAction {
    Press,
    Release,
    Drag,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MouseEvent {
    pub button: MouseButton,
    pub action: MouseAction,
    pub at: GridPoint,
    pub shift: bool,
    pub alt: bool,
    pub ctrl: bool,
}

/// True if the program asked for any kind of mouse reporting.
pub fn mouse_reporting_active(mode: TermMode) -> bool {
    mode.intersects(TermMode::MOUSE_REPORT_CLICK | TermMode::MOUSE_DRAG | TermMode::MOUSE_MOTION)
}

/// Encode a mouse event for the PTY; `None` means nothing should be sent.
pub fn encode_mouse(ev: &MouseEvent, mode: TermMode) -> Option<Vec<u8>> {
    if !mouse_reporting_active(mode) {
        return None;
    }
    if ev.action == MouseAction::Drag
        && !mode.intersects(TermMode::MOUSE_DRAG | TermMode::MOUSE_MOTION)
    {
        return None;
    }

    let sgr = mode.contains(TermMode::SGR_MOUSE);
    let base: u32 = match ev.button {
        MouseButton::Left => 0,
        MouseButton::Middle => 1,
        MouseButton::Right => 2,
        MouseButton::WheelUp => 64,
        MouseButton::WheelDown => 65,
    };
    // Non-SGR encodings cannot say which button was released.
    let base = if !sgr && ev.action == MouseAction::Release {
        3
    } else {
        base
    };
    let code = base
        + 4 * u32::from(ev.shift)
        + 8 * u32::from(ev.alt)
        + 16 * u32::from(ev.ctrl)
        + 32 * u32::from(ev.action == MouseAction::Drag);
    let col = u32::from(ev.at.col) + 1;
    let row = u32::from(ev.at.row) + 1;

    if sgr {
        let end = if ev.action == MouseAction::Release {
            'm'
        } else {
            'M'
        };
        Some(format!("\x1b[<{code};{col};{row}{end}").into_bytes())
    } else {
        if col > 223 || row > 223 {
            return None;
        }
        Some(vec![
            0x1b,
            b'[',
            b'M',
            (32 + code) as u8,
            (32 + col) as u8,
            (32 + row) as u8,
        ])
    }
}

/// Alternate scroll: in the alternate screen the wheel becomes arrow keys.
/// Positive `lines` means up.
pub fn wheel_to_keys(lines: i32, mode: TermMode) -> Option<Vec<u8>> {
    if lines == 0
        || !mode.contains(TermMode::ALT_SCREEN | TermMode::ALTERNATE_SCROLL)
        || mouse_reporting_active(mode)
    {
        return None;
    }
    let key: &[u8] = if lines > 0 { b"\x1bOA" } else { b"\x1bOB" };
    Some(key.repeat(lines.unsigned_abs() as usize))
}

#[cfg(test)]
mod tests {
    use super::MouseButton::*;
    use super::*;

    fn ev(button: MouseButton, action: MouseAction, row: u16, col: u16) -> MouseEvent {
        MouseEvent {
            button,
            action,
            at: GridPoint { row, col },
            shift: false,
            alt: false,
            ctrl: false,
        }
    }
    fn press(b: MouseButton, row: u16, col: u16) -> MouseEvent {
        ev(b, MouseAction::Press, row, col)
    }
    fn release(b: MouseButton, row: u16, col: u16) -> MouseEvent {
        ev(b, MouseAction::Release, row, col)
    }
    fn drag(b: MouseButton, row: u16, col: u16) -> MouseEvent {
        ev(b, MouseAction::Drag, row, col)
    }
    fn sgr() -> TermMode {
        TermMode::MOUSE_REPORT_CLICK | TermMode::SGR_MOUSE
    }

    #[test]
    fn no_reporting_mode_sends_nothing() {
        assert_eq!(encode_mouse(&press(Left, 0, 0), TermMode::empty()), None);
        assert!(!mouse_reporting_active(TermMode::SGR_MOUSE));
        assert!(mouse_reporting_active(TermMode::MOUSE_MOTION));
    }

    #[test]
    fn sgr_left_press_and_release() {
        assert_eq!(
            encode_mouse(&press(Left, 2, 4), sgr()),
            Some(b"\x1b[<0;5;3M".to_vec())
        );
        assert_eq!(
            encode_mouse(&release(Left, 2, 4), sgr()),
            Some(b"\x1b[<0;5;3m".to_vec())
        );
    }

    #[test]
    fn sgr_wheel_up_with_ctrl() {
        let mut e = press(WheelUp, 0, 0);
        e.ctrl = true;
        assert_eq!(encode_mouse(&e, sgr()), Some(b"\x1b[<80;1;1M".to_vec()));
    }

    #[test]
    fn sgr_modifiers_add_shift_alt() {
        let mut e = press(Right, 0, 0);
        e.shift = true;
        e.alt = true;
        assert_eq!(encode_mouse(&e, sgr()), Some(b"\x1b[<14;1;1M".to_vec()));
    }

    #[test]
    fn drag_requires_drag_mode() {
        assert_eq!(encode_mouse(&drag(Left, 0, 0), sgr()), None);
        let m = TermMode::MOUSE_DRAG | TermMode::SGR_MOUSE;
        assert_eq!(
            encode_mouse(&drag(Left, 0, 0), m),
            Some(b"\x1b[<32;1;1M".to_vec())
        );
        let m = TermMode::MOUSE_MOTION | TermMode::SGR_MOUSE;
        assert_eq!(
            encode_mouse(&drag(Left, 0, 0), m),
            Some(b"\x1b[<32;1;1M".to_vec())
        );
    }

    #[test]
    fn x10_encoding_and_limit() {
        let m = TermMode::MOUSE_REPORT_CLICK;
        assert_eq!(
            encode_mouse(&press(Left, 0, 0), m),
            Some(b"\x1b[M\x20\x21\x21".to_vec())
        );
        assert_eq!(encode_mouse(&press(Left, 0, 300), m), None);
        assert_eq!(encode_mouse(&press(Left, 300, 0), m), None);
        assert_eq!(
            encode_mouse(&press(Left, 0, 222), m).map(|v| v[4]),
            Some(255)
        );
        assert_eq!(encode_mouse(&press(Left, 0, 223), m), None);
    }

    #[test]
    fn x10_release_uses_code_3_and_drag_adds_32() {
        let m = TermMode::MOUSE_DRAG;
        assert_eq!(
            encode_mouse(&release(Left, 0, 0), m),
            Some(b"\x1b[M\x23\x21\x21".to_vec())
        );
        let mut e = release(Left, 0, 0);
        e.ctrl = true;
        assert_eq!(encode_mouse(&e, m), Some(b"\x1b[M\x33\x21\x21".to_vec()));
        assert_eq!(
            encode_mouse(&drag(Left, 0, 0), m),
            Some(b"\x1b[M\x40\x21\x21".to_vec())
        );
    }

    #[test]
    fn alternate_scroll_turns_wheel_into_arrows() {
        let m = TermMode::ALT_SCREEN | TermMode::ALTERNATE_SCROLL;
        assert_eq!(wheel_to_keys(2, m), Some(b"\x1bOA\x1bOA".to_vec()));
        assert_eq!(wheel_to_keys(-1, m), Some(b"\x1bOB".to_vec()));
        assert_eq!(wheel_to_keys(1, TermMode::empty()), None);
        assert_eq!(wheel_to_keys(0, m), None);
        assert_eq!(wheel_to_keys(1, TermMode::ALT_SCREEN), None);
        assert_eq!(wheel_to_keys(1, TermMode::ALTERNATE_SCROLL), None);
        assert_eq!(wheel_to_keys(1, m | TermMode::MOUSE_REPORT_CLICK), None);
        assert_eq!(
            wheel_to_keys(1, m | TermMode::APP_CURSOR),
            Some(b"\x1bOA".to_vec())
        );
    }
}
