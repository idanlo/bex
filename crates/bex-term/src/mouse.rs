//! What a program is told about the mouse, when it asked.

use crate::{keys::Mods, screen::Modes};

/// A mouse button.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Button {
    /// Left.
    Left,
    /// Middle.
    Middle,
    /// Right.
    Right,
}

/// Something the mouse did over a cell.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MouseEvent {
    /// A button went down.
    Press(Button),
    /// A button went up.
    Release(Button),
    /// The pointer moved to another cell, with this button held.
    Move(Option<Button>),
    /// One notch up.
    WheelUp,
    /// One notch down.
    WheelDown,
}

/// The bytes to send with [`Session::report`](crate::Session::report), for a cell of the screen. `None` if the
/// program doesn't want to know: then the event selects text or scrolls as usual.
///
/// Holding Shift is how a person selects text in a program that uses the mouse. Don't call this then.
pub fn encode(
    event: MouseEvent,
    mods: Mods,
    row: usize,
    column: usize,
    modes: Modes,
) -> Option<Vec<u8>> {
    let wanted = match event {
        MouseEvent::Move(None) => Modes::MOUSE_MOVE,
        MouseEvent::Move(Some(_)) => Modes::MOUSE_MOVE | Modes::MOUSE_DRAG,
        _ => Modes::ANY_MOUSE,
    };
    if !modes.intersects(wanted) {
        return None;
    }
    let number = |button| match button {
        Button::Left => 0,
        Button::Middle => 1,
        Button::Right => 2,
    };
    let sgr = modes.contains(Modes::MOUSE_SGR);
    let code = match event {
        MouseEvent::Press(button) => number(button),
        // The older forms can't say which button it was.
        MouseEvent::Release(button) => {
            if sgr {
                number(button)
            } else {
                3
            }
        }
        MouseEvent::Move(button) => 32 + button.map_or(3, number),
        MouseEvent::WheelUp => 64,
        MouseEvent::WheelDown => 65,
    } + 4 * mods.shift as u8
        + 8 * mods.alt as u8
        + 16 * mods.ctrl as u8;
    let (column, row) = (column + 1, row + 1);
    if sgr {
        let end = if matches!(event, MouseEvent::Release(_)) {
            'm'
        } else {
            'M'
        };
        return Some(format!("\x1b[<{code};{column};{row}{end}").into_bytes());
    }
    let mut out = b"\x1b[M".to_vec();
    out.push(32 + code);
    for at in [column, row] {
        if modes.contains(Modes::MOUSE_UTF8) {
            let char = char::from_u32(32 + at as u32).filter(|_| at <= 2015)?;
            out.extend_from_slice(char.encode_utf8(&mut [0; 4]).as_bytes());
        } else {
            out.push(u8::try_from(32 + at).ok()?);
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sent(event: MouseEvent, column: usize, modes: Modes) -> Option<Vec<u8>> {
        encode(event, Mods::default(), 3, column, modes)
    }

    #[test]
    fn forms() {
        let left = MouseEvent::Press(Button::Left);
        let sgr = Modes::MOUSE_CLICKS | Modes::MOUSE_SGR;
        assert_eq!(sent(left, 2, sgr).unwrap(), b"\x1b[<0;3;4M");
        assert_eq!(
            sent(MouseEvent::Release(Button::Right), 2, sgr).unwrap(),
            b"\x1b[<2;3;4m"
        );
        assert_eq!(sent(MouseEvent::WheelUp, 2, sgr).unwrap(), b"\x1b[<64;3;4M");
        let ctrl = Mods {
            ctrl: true,
            ..Mods::default()
        };
        assert_eq!(encode(left, ctrl, 3, 2, sgr).unwrap(), b"\x1b[<16;3;4M");
        assert_eq!(
            sent(left, 2, Modes::MOUSE_CLICKS).unwrap(),
            [27, b'[', b'M', 32, 35, 36]
        );
        assert_eq!(sent(left, 300, Modes::MOUSE_CLICKS), None);
        let utf8 = Modes::MOUSE_CLICKS | Modes::MOUSE_UTF8;
        assert_eq!(sent(left, 300, utf8).unwrap()[4..6], *"ō".as_bytes());
    }

    #[test]
    fn only_what_was_asked_for() {
        let drag = MouseEvent::Move(Some(Button::Left));
        let hover = MouseEvent::Move(None);
        let sgr = Modes::MOUSE_SGR;
        assert_eq!(sent(MouseEvent::Press(Button::Left), 0, sgr), None);
        assert_eq!(sent(drag, 0, sgr | Modes::MOUSE_CLICKS), None);
        assert_eq!(
            sent(drag, 0, sgr | Modes::MOUSE_DRAG).unwrap(),
            b"\x1b[<32;1;4M"
        );
        assert_eq!(sent(hover, 0, sgr | Modes::MOUSE_DRAG), None);
        assert_eq!(
            sent(hover, 0, sgr | Modes::MOUSE_MOVE).unwrap(),
            b"\x1b[<35;1;4M"
        );
    }
}
