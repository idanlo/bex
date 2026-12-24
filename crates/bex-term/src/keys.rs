//! Which key does what in a terminal, and what is sent for it.
//!
//! Keys have GPUI's names: `up`, `pageup`, `f5`, `a`, `enter`, `space`. Text, dead keys, AltGr and input methods don't
//! come through here: when GPUI says `prefer_character_input`, or [`action`] says [`Action::Text`], let the event pass
//! and send what the text input handler gets.

use crate::{emulator::Scroll, screen::Modes};

/// Modifier keys that are held.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Mods {
    /// Shift.
    pub shift: bool,
    /// Alt. With AltGr Windows reports Ctrl and Alt: those keys are text.
    pub alt: bool,
    /// Ctrl.
    pub ctrl: bool,
    /// The Windows key.
    pub windows: bool,
}

/// What to do for a key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    /// Send this to the program with [`Session::input`](crate::Session::input).
    Send(Vec<u8>),
    /// It types something. Don't handle the key: the text comes through the input handler.
    Text,
    /// Copy the selection, then clear it.
    Copy,
    /// Paste, after the warning about several lines.
    Paste,
    /// Open "Find in terminal".
    Find,
    /// Scroll the history.
    Scroll(Scroll),
    /// The key belongs to the window: tabs, palette, full screen. Don't handle it.
    Window,
}

/// What a key does, by ux-spec.md section 16: Bex keeps a few, everything else goes to the program.
pub fn action(key: &str, mods: Mods, modes: Modes, has_selection: bool) -> Action {
    if mods.windows {
        return Action::Window;
    }
    let digit = matches!(key.as_bytes(), [b'1'..=b'9']);
    match (mods.ctrl, mods.shift, mods.alt, key) {
        (true, _, false, "tab")
        | (true, false, false, "`")
        | (true, true, false, "w" | "t" | "n" | "p")
        | (false, _, false, "f6")
        | (false, false, false, "f11")
        | (false, false, true, "f4" | "space") => Action::Window,
        (true, false, false, _) if digit => Action::Window,
        (true, true, false, "f") => Action::Find,
        (true, true, false, "c") => Action::Copy,
        (true, false, false, "c" | "insert") if has_selection => Action::Copy,
        (true, _, false, "v") | (false, true, false, "insert") => Action::Paste,
        (true, true, false, "up") => Action::Scroll(Scroll::Up(1)),
        (true, true, false, "down") => Action::Scroll(Scroll::Down(1)),
        (true, true, false, "pageup") => Action::Scroll(Scroll::PageUp),
        (true, true, false, "pagedown") => Action::Scroll(Scroll::PageDown),
        _ => encode(key, mods, modes).map_or(Action::Text, Action::Send),
    }
}

/// The bytes for a key. `None` for keys that type text, and for combinations nobody could understand.
pub fn encode(key: &str, mods: Mods, modes: Modes) -> Option<Vec<u8>> {
    if modes.contains(Modes::WINDOWS_KEYS)
        && let Some(events) = as_windows_events(key, mods)
    {
        return Some(events);
    }
    let modifiers = 1 + mods.shift as u8 + 2 * mods.alt as u8 + 4 * mods.ctrl as u8;
    let plain = modifiers == 1;
    let cursor = |end: char| {
        if !plain {
            format!("\x1b[1;{modifiers}{end}")
        } else if modes.contains(Modes::APP_CURSOR) {
            format!("\x1bO{end}")
        } else {
            format!("\x1b[{end}")
        }
    };
    let numbered = |number: u8| {
        if plain {
            format!("\x1b[{number}~")
        } else {
            format!("\x1b[{number};{modifiers}~")
        }
    };
    let first_four = |end: char| {
        if plain {
            format!("\x1bO{end}")
        } else {
            format!("\x1b[1;{modifiers}{end}")
        }
    };
    let alt = |text: &str| {
        if mods.alt {
            format!("\x1b{text}")
        } else {
            text.to_owned()
        }
    };
    let bytes = match key {
        "up" => cursor('A'),
        "down" => cursor('B'),
        "right" => cursor('C'),
        "left" => cursor('D'),
        "home" => cursor('H'),
        "end" => cursor('F'),
        "insert" => numbered(2),
        "delete" => numbered(3),
        "pageup" => numbered(5),
        "pagedown" => numbered(6),
        "f1" => first_four('P'),
        "f2" => first_four('Q'),
        "f3" => first_four('R'),
        "f4" => first_four('S'),
        "f5" => numbered(15),
        "f6" => numbered(17),
        "f7" => numbered(18),
        "f8" => numbered(19),
        "f9" => numbered(20),
        "f10" => numbered(21),
        "f11" => numbered(23),
        "f12" => numbered(24),
        "f13" => numbered(25),
        "f14" => numbered(26),
        "f15" => numbered(28),
        "f16" => numbered(29),
        "f17" => numbered(31),
        "f18" => numbered(32),
        "f19" => numbered(33),
        "f20" => numbered(34),
        "enter" => alt("\r"),
        "escape" => alt("\x1b"),
        "tab" if mods.shift => "\x1b[Z".into(),
        "tab" => alt("\t"),
        "backspace" => alt(if mods.ctrl { "\x08" } else { "\x7f" }),
        "space" if mods.ctrl => alt("\0"),
        _ if mods.ctrl => alt(char::from(control_code(key)?).encode_utf8(&mut [0; 4])),
        _ if mods.alt && key.chars().count() == 1 => {
            format!(
                "\x1b{}",
                if mods.shift {
                    key.to_uppercase()
                } else {
                    key.to_owned()
                }
            )
        }
        _ => return None,
    };
    Some(bytes.into_bytes())
}

/// What Ctrl makes of a character.
fn control_code(key: &str) -> Option<u8> {
    let [byte] = key.as_bytes() else { return None };
    Some(match byte {
        b'a'..=b'z' => byte - b'a' + 1,
        b'[' | b'3' => 0x1b,
        b'\\' | b'4' => 0x1c,
        b']' | b'5' => 0x1d,
        b'^' | b'6' => 0x1e,
        b'/' | b'-' | b'_' | b'7' => 0x1f,
        b'8' => 0x7f,
        b'@' | b'2' => 0,
        _ => return None,
    })
}

/// Keys that bytes can't tell apart, such as Shift+Enter and Enter, as the key events Windows programs read.
///
/// ConPTY asks for this form of keyboard input at the start and takes both forms, so only those keys use it that need
/// it, and Escape. The format is Windows Terminal's "win32-input-mode": `CSI key ; scan code ; character ; down ; modifiers ;
/// repeats _`.
fn as_windows_events(key: &str, mods: Mods) -> Option<Vec<u8>> {
    let (code, scan, character) = match key {
        "enter" if mods.ctrl => (13, 28, 10),
        "enter" if mods.shift => (13, 28, 13),
        "space" if mods.ctrl => (32, 57, if mods.shift { 32 } else { 0 }),
        "backspace" if mods.shift => (8, 14, if mods.ctrl { 127 } else { 8 }),
        // Once a key came in this form, the console takes a lone ESC for the beginning of the next, and waits.
        "escape" => (27, 1, 27),
        "[" if mods.ctrl => (219, 26, 27),
        _ if mods.ctrl && mods.shift => match key.as_bytes() {
            &[letter @ b'a'..=b'z'] => {
                let at = usize::from(letter - b'a');
                (letter - 32, SCAN_CODES[at], letter - b'a' + 1)
            }
            _ => return None,
        },
        _ => return None,
    };
    const LEFT_ALT: u8 = 0x02;
    const LEFT_CTRL: u8 = 0x08;
    const SHIFT: u8 = 0x10;
    let held = LEFT_ALT * mods.alt as u8 + LEFT_CTRL * mods.ctrl as u8 + SHIFT * mods.shift as u8;
    let event = |down: u8| format!("\x1b[{code};{scan};{character};{down};{held};1_");
    Some((event(1) + &event(0)).into_bytes())
}

/// Scan codes of A to Z.
#[rustfmt::skip]
const SCAN_CODES: [u8; 26] = [
    30, 48, 46, 32, 18, 33, 34, 35, 23, 36, 37, 38, 50, 49, 24, 25, 16, 19, 31, 20, 22, 47, 17, 45, 21, 44,
];

/// Text from the clipboard as it is sent: Enter for each line break, and nothing that could act as a command to the
/// terminal or the shell.
///
/// Control characters go, because a web page can hide an Escape or a Ctrl+C in what it lets you copy. So does the line
/// break after a single line, which would run the command before anyone has read it.
pub fn paste(text: &str, modes: Modes) -> Vec<u8> {
    let text = match text.trim_end_matches(['\r', '\n']) {
        line if !line.contains(['\r', '\n']) => line,
        _ => text,
    };
    let bracketed = modes.contains(Modes::BRACKETED_PASTE);
    let mut out = String::with_capacity(text.len() + 12);
    if bracketed {
        out.push_str("\x1b[200~");
    }
    let mut before = ' ';
    for char in text.chars() {
        match char {
            '\n' if before == '\r' => {}
            '\r' | '\n' => out.push('\r'),
            '\t' => out.push('\t'),
            char if char.is_control() => {}
            char => out.push(char),
        }
        before = char;
    }
    if bracketed {
        out.push_str("\x1b[201~");
    }
    out.into_bytes()
}

/// How many lines a paste would run or fill. More than one: ask first (ux-spec.md section 16).
pub fn lines_to_paste(text: &str) -> usize {
    text.trim_end_matches(['\r', '\n']).lines().count().max(1)
}

#[cfg(test)]
mod tests {
    use super::*;

    const NONE: Mods = Mods {
        shift: false,
        alt: false,
        ctrl: false,
        windows: false,
    };
    const SHIFT: Mods = Mods {
        shift: true,
        ..NONE
    };
    const ALT: Mods = Mods { alt: true, ..NONE };
    const CTRL: Mods = Mods { ctrl: true, ..NONE };
    const CTRL_SHIFT: Mods = Mods {
        ctrl: true,
        ..SHIFT
    };

    fn sent(key: &str, mods: Mods, modes: Modes) -> String {
        match action(key, mods, modes, false) {
            Action::Send(bytes) => String::from_utf8(bytes).unwrap(),
            other => panic!("{key}: {other:?}"),
        }
    }

    #[test]
    fn bytes() {
        let none = Modes::empty();
        for (key, mods, modes, expected) in [
            ("up", NONE, none, "\x1b[A"),
            ("up", NONE, Modes::APP_CURSOR, "\x1bOA"),
            ("left", CTRL, Modes::APP_CURSOR, "\x1b[1;5D"),
            ("left", CTRL_SHIFT, none, "\x1b[1;6D"),
            ("left", ALT, none, "\x1b[1;3D"),
            ("delete", SHIFT, none, "\x1b[3;2~"),
            ("f1", NONE, none, "\x1bOP"),
            ("f5", NONE, none, "\x1b[15~"),
            ("f12", CTRL, none, "\x1b[24;5~"),
            ("tab", NONE, none, "\t"),
            ("tab", SHIFT, none, "\x1b[Z"),
            ("enter", NONE, none, "\r"),
            ("escape", NONE, none, "\x1b"),
            ("backspace", NONE, none, "\x7f"),
            ("backspace", CTRL, none, "\x08"),
            ("space", CTRL, none, "\0"),
            ("b", ALT, none, "\x1bb"),
            ("b", Mods { shift: true, ..ALT }, none, "\x1bB"),
            ("[", CTRL, none, "\x1b"),
        ] {
            assert_eq!(sent(key, mods, modes), expected, "{key} {mods:?}");
        }
    }

    /// The table of ux-spec.md section 16.
    #[test]
    fn who_gets_the_key() {
        let of = |key, mods| action(key, mods, Modes::empty(), false);
        for (key, mods) in [
            ("tab", CTRL),
            ("tab", CTRL_SHIFT),
            ("1", CTRL),
            ("9", CTRL),
            ("w", CTRL_SHIFT),
            ("t", CTRL_SHIFT),
            ("n", CTRL_SHIFT),
            ("p", CTRL_SHIFT),
            ("`", CTRL),
            ("f6", NONE),
            ("f6", SHIFT),
            ("f11", NONE),
            ("f4", ALT),
        ] {
            assert_eq!(of(key, mods), Action::Window, "{key} {mods:?}");
        }
        for (key, code) in [
            ("w", 23),
            ("t", 20),
            ("l", 12),
            ("f", 6),
            ("n", 14),
            ("c", 3),
        ] {
            assert_eq!(of(key, CTRL), Action::Send(vec![code]), "{key}");
        }
        assert_eq!(sent("left", ALT, Modes::empty()), "\x1b[1;3D");
        assert_eq!(of("f", CTRL_SHIFT), Action::Find);
        assert_eq!(of("c", CTRL_SHIFT), Action::Copy);
        assert_eq!(of("v", CTRL_SHIFT), Action::Paste);
        assert_eq!(of("v", CTRL), Action::Paste);
        assert_eq!(of("insert", SHIFT), Action::Paste);
        assert_eq!(action("c", CTRL, Modes::empty(), true), Action::Copy);
        assert_eq!(of("up", CTRL_SHIFT), Action::Scroll(Scroll::Up(1)));
        assert_eq!(of("pagedown", CTRL_SHIFT), Action::Scroll(Scroll::PageDown));
        for (key, mods) in [("a", NONE), ("a", SHIFT), ("space", NONE), ("ü", NONE)] {
            assert_eq!(of(key, mods), Action::Text, "{key}");
        }
    }

    #[test]
    fn windows_events_only_where_bytes_fall_short() {
        let modes = Modes::WINDOWS_KEYS;
        assert_eq!(
            sent("enter", SHIFT, modes),
            "\x1b[13;28;13;1;16;1_\x1b[13;28;13;0;16;1_"
        );
        assert_eq!(
            sent("k", CTRL_SHIFT, modes),
            "\x1b[75;37;11;1;24;1_\x1b[75;37;11;0;24;1_"
        );
        assert_eq!(sent("enter", NONE, modes), "\r");
        assert_eq!(sent("c", CTRL, modes), "\x03");
        assert_eq!(sent("left", CTRL_SHIFT, modes), "\x1b[1;6D");
        assert_eq!(sent("enter", SHIFT, Modes::empty()), "\r");
    }

    #[test]
    fn pasting() {
        let pasted = |text, modes| String::from_utf8(paste(text, modes)).unwrap();
        let none = Modes::empty();
        assert_eq!(
            pasted("a\r\nb\x1b[201~", Modes::BRACKETED_PASTE),
            "\x1b[200~a\rb[201~\x1b[201~"
        );
        assert_eq!(pasted("a\nb\rc\r\n", none), "a\rb\rc\r");
        assert_eq!(pasted("del *\r\n", none), "del *");
        assert_eq!(pasted("a\x03b\x7f\u{9b}\tc", none), "ab\tc");
        assert_eq!(pasted("שלום\n\n", none), "שלום");
        assert_eq!(
            ["", "a", "a\n", "a\nb", "a\r\nb\r\nc\r\n"].map(lines_to_paste),
            [1, 1, 1, 2, 3]
        );
    }
}
