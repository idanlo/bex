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

/// Keys as the events Windows programs read, for those where bytes fall short.
///
/// ConPTY asks for this form of keyboard input at the start and takes both forms. The format is Windows Terminal's
/// "win32-input-mode": `CSI key ; scan code ; character ; down ; modifiers ; repeats _`.
///
/// Some keys are the same bytes as others, such as Shift+Enter and Enter. And once a single key came in this form, as
/// Escape has to, the console no longer takes the end of what is typed for the end of a sequence: after ESC it waits.
/// So nothing may be sent that begins like a longer one, or everything after it is swallowed. Alt+] is `ESC ]`, and
/// after that not even Ctrl+C would stop a program. All keys with Alt that type something go this way for that reason,
/// and Ctrl+C itself, to be sure of it. Ctrl+Alt and a letter is an ESC with a control character, which the console
/// takes for whole. As an event it would reach programs from Unix without the ESC.
fn as_windows_events(key: &str, mut mods: Mods) -> Option<Vec<u8>> {
    let (code, scan, character) = match key {
        "enter" if mods.ctrl => (13, 28, 10),
        "enter" if mods.shift => (13, 28, 13),
        "space" if mods.ctrl => (32, 57, if mods.shift { 32 } else { 0 }),
        "backspace" if mods.shift || mods.alt => (8, 14, if mods.ctrl { 127 } else { 8 }),
        "escape" => (27, 1, 27),
        _ => {
            let &[char @ b'!'..=b'~'] = key.as_bytes() else {
                return None;
            };
            let letter = char.is_ascii_alphabetic();
            let as_bytes = mods.ctrl && letter && !mods.shift && (mods.alt || char != b'c');
            if as_bytes || !(mods.ctrl || mods.alt) {
                return None;
            }
            let (code, scan, shift) = place_of(char)?;
            mods.shift |= shift;
            let character = match (mods.ctrl, mods.shift && letter) {
                (true, _) => control_code(key).unwrap_or(0),
                (false, true) => char.to_ascii_uppercase(),
                (false, false) => char,
            };
            (code, scan, character)
        }
    };
    const LEFT_ALT: u8 = 0x02;
    const LEFT_CTRL: u8 = 0x08;
    const SHIFT: u8 = 0x10;
    let held = LEFT_ALT * mods.alt as u8 + LEFT_CTRL * mods.ctrl as u8 + SHIFT * mods.shift as u8;
    let event = |down: u8| format!("\x1b[{code};{scan};{character};{down};{held};1_");
    Some((event(1) + &event(0)).into_bytes())
}

/// Windows' number for the key that types a character, its scan code, and whether that takes Shift.
fn place_of(char: u8) -> Option<(u8, u8, bool)> {
    if char.is_ascii_alphabetic() {
        let at = usize::from(char.to_ascii_lowercase() - b'a');
        return Some((char.to_ascii_uppercase(), LETTERS[at], false));
    }
    // Elsewhere they are in other places than on an American keyboard.
    #[cfg(windows)]
    if let Some(place) = crate::win::keyboard::place_of(char) {
        return Some(place);
    }
    OTHERS.iter().find_map(|&(code, scan, plain, shifted)| {
        [(plain, false), (shifted, true)]
            .into_iter()
            .find_map(|(other, shift)| (other == char).then_some((code, scan, shift)))
    })
}

/// Scan codes of A to Z.
#[rustfmt::skip]
const LETTERS: [u8; 26] = [
    30, 48, 46, 32, 18, 33, 34, 35, 23, 36, 37, 38, 50, 49, 24, 25, 16, 19, 31, 20, 22, 47, 17, 45, 21, 44,
];

/// The other keys of an American keyboard: number, scan code, and what they type without and with Shift.
#[rustfmt::skip]
const OTHERS: [(u8, u8, u8, u8); 21] = [
    (0x30, 11, b'0', b')'), (0x31, 2, b'1', b'!'), (0x32, 3, b'2', b'@'), (0x33, 4, b'3', b'#'),
    (0x34, 5, b'4', b'$'), (0x35, 6, b'5', b'%'), (0x36, 7, b'6', b'^'), (0x37, 8, b'7', b'&'),
    (0x38, 9, b'8', b'*'), (0x39, 10, b'9', b'('), (0xBA, 39, b';', b':'), (0xBB, 13, b'=', b'+'),
    (0xBC, 51, b',', b'<'), (0xBD, 12, b'-', b'_'), (0xBE, 52, b'.', b'>'), (0xBF, 53, b'/', b'?'),
    (0xC0, 41, b'`', b'~'), (0xDB, 26, b'[', b'{'), (0xDC, 43, b'\\', b'|'), (0xDD, 27, b']', b'}'),
    (0xDE, 40, b'\'', b'"'),
];

/// Text from the clipboard as it is sent: Enter for each line break, and nothing that could act as a command to the
/// terminal or the shell.
///
/// Control characters go, because a web page can hide an Escape or a Ctrl+C in what it lets you copy. So does the line
/// break after a single line, which would run the command before anyone has read it.
pub fn paste(text: &str, modes: Modes) -> Vec<u8> {
    let typed = as_typed(text);
    if modes.contains(Modes::BRACKETED_PASTE) {
        return format!("\x1b[200~{typed}\x1b[201~").into_bytes();
    }
    typed.into_bytes()
}

/// How many lines a paste would run or fill. More than one: ask first (ux-spec.md section 16). With one, [`paste`]
/// sends no Enter.
pub fn lines_to_paste(text: &str) -> usize {
    as_typed(text).trim_end_matches('\r').split('\r').count()
}

/// The text with an Enter for each line break, however it is written: old Macs had a CR alone, and any program can put
/// one on the clipboard. What people are asked about and what is sent both come from here.
fn as_typed(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 12);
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
    let line = out.trim_end_matches('\r');
    if !line.contains('\r') {
        out.truncate(line.len());
    }
    out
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
        assert_eq!(sent("d", CTRL, modes), "\x04");
        assert_eq!(sent("b", CTRL, modes), "\x02");
        assert_eq!(sent("left", CTRL_SHIFT, modes), "\x1b[1;6D");
        assert_eq!(sent("enter", SHIFT, Modes::empty()), "\r");
    }

    /// After an Escape as an event the console waits for the rest of anything that begins like a sequence.
    #[test]
    fn nothing_begins_a_sequence_that_does_not_end() {
        let modes = Modes::WINDOWS_KEYS;
        let events = |code, scan, character, held| {
            let event = |down| format!("\x1b[{code};{scan};{character};{down};{held};1_");
            event(1) + &event(0)
        };
        let alt_shift = Mods { shift: true, ..ALT };
        let ctrl_alt = Mods { ctrl: true, ..ALT };
        for (key, mods, wanted) in [
            ("]", ALT, events(221, 27, 93, 2)),
            ("}", ALT, events(221, 27, 125, 18)), // GPUI's name for it with Shift
            ("p", alt_shift, events(80, 25, 80, 18)),
            ("p", ALT, events(80, 25, 112, 2)),
            ("7", ALT, events(55, 8, 55, 2)),
            ("backspace", ALT, events(8, 14, 8, 2)),
            ("c", CTRL, events(67, 46, 3, 8)),
            ("c", ctrl_alt, "\x1b\x03".to_owned()),
            ("3", ctrl_alt, events(51, 4, 27, 10)),
            ("0", CTRL, events(48, 11, 0, 8)),
            (".", CTRL, events(190, 52, 0, 8)),
            ("+", CTRL, events(187, 13, 0, 24)),
            ("/", CTRL, events(191, 53, 31, 8)),
        ] {
            assert_eq!(sent(key, mods, modes), wanted, "{key} {mods:?}");
        }
        for key in (b'!'..=b'~').map(char::from) {
            if key.is_ascii_uppercase() {
                continue; // GPUI says the small letter and Shift
            }
            for mods in [ALT, alt_shift, ctrl_alt, CTRL, CTRL_SHIFT] {
                let Action::Send(bytes) = action(&key.to_string(), mods, modes, false) else {
                    continue;
                };
                let alone = match bytes.as_slice() {
                    [0x1b, code] => (1..=26).contains(code),
                    [code] => *code < 0x20 && *code != 0x1b,
                    _ => false,
                };
                let whole = bytes.starts_with(b"\x1b[") && bytes.ends_with(b"_");
                assert!(alone || whole, "{key} {mods:?}: {bytes:?}");
            }
        }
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
        for (text, lines) in [
            ("", 1),
            ("\n\n", 1),
            ("a", 1),
            ("a\n", 1),
            ("a\nb", 2),
            ("a\rb", 2),
            ("echo a\rdel *\r", 2),
            ("del *\r\x01", 1),
            ("\ra", 2),
            ("a\r\nb\r\nc\r\n\r\n", 3),
            ("a\n\rb", 3),
        ] {
            assert_eq!(lines_to_paste(text), lines, "{text:?}");
            // Whatever runs something is asked about.
            assert_eq!(pasted(text, none).contains('\r'), lines > 1, "{text:?}");
        }
    }
}
