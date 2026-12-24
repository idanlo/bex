//! Finds what the shell says about itself in its output: its folder, where prompts are, how keys should be sent.
//!
//! `alacritty_terminal` throws these sequences away, so the bytes are read here before they get to it. Operating system
//! commands (OSC, `ESC ] number ; text`) stop here altogether, and only those go on that the emulator knows and that
//! have a sensible length. It would collect one without an end for ever, and spell out each byte of one that it
//! doesn't know, such as a picture.

use base64::{
    Engine as _,
    alphabet::STANDARD,
    engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig},
};
use memchr::memchr;

/// Something a shell or ConPTY said.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Mark {
    /// The current folder, as written: OSC 7 (a `file:` URL, decoded) or OSC 9;9. Any program can print one.
    Folder(String),
    /// OSC 133;A: a prompt is being shown. With who says so, if the prompt has `aid=` ("application identifier"): Bex's
    /// own prompts carry a secret there.
    ///
    /// B says where the prompt ends, which makes no difference here: whoever waits for it may have typed something by
    /// then.
    Prompt(Option<String>),
    /// OSC 133;C: a command starts.
    Running,
    /// OSC 133;D: the command ended, with its exit code if the shell gives one.
    Done(Option<i32>),
    /// OSC 52: text for the clipboard, to be read with [`copied_text`].
    Copy(Vec<u8>),
    /// `CSI ? 9001 h` or `l`: whether keys can be sent as Windows key events. See [`crate::keys`].
    Win32Input(bool),
}

/// What becomes of the output, in its order.
#[derive(Debug, PartialEq, Eq)]
pub enum Piece<'a> {
    /// For the emulator.
    Output(&'a [u8]),
    /// The emulator has had an ESC, and what followed isn't for it. [`REST`] ends the sequence there.
    Skipped,
    /// Not for the emulator, but for us.
    Mark(Mark),
}

/// Makes a whole sequence of an ESC, one that says nothing.
pub const REST: &[u8] = b"\\";

/// Reads bytes in pieces of any size. Plain output costs one search for ESC.
#[derive(Default)]
pub struct Tap {
    state: State,
    buffer: Vec<u8>,
    /// The command was longer than what is worth collecting, and is thrown away.
    too_long: bool,
}

#[derive(Clone, Copy, Default, PartialEq)]
enum State {
    #[default]
    Ground,
    Esc,
    Osc,
    /// ESC has ended an OSC. A backslash belongs to it, anything else is the next sequence.
    OscEsc,
    Csi,
}

const BEL: u8 = 0x07;
const CAN: u8 = 0x18;
const SUB: u8 = 0x1a;
const ESC: u8 = 0x1b;

/// Longer commands are thrown away, except for the clipboard.
const MAX: usize = 4096;
/// 8 MB of text for the clipboard, and what base64 makes of it.
const MAX_COPY: usize = (8 << 20) / 3 * 4;
/// `?9001h` and nothing longer.
const MAX_CSI: usize = 6;

impl Tap {
    /// Reads the next piece of output.
    pub fn feed(&mut self, bytes: &[u8], mut out: impl FnMut(Piece<'_>)) {
        // Where we are, and up to where everything has been passed on.
        let (mut at, mut passed) = (0, 0);
        while let Some(&byte) = bytes.get(at) {
            match self.state {
                State::Ground => match memchr(ESC, &bytes[at..]) {
                    Some(length) => {
                        at += length + 1;
                        self.state = State::Esc;
                    }
                    None => break,
                },
                State::Esc => {
                    self.buffer.clear();
                    self.state = match byte {
                        b']' => {
                            if passed < at {
                                out(Piece::Output(&bytes[passed..at]));
                            }
                            State::Osc
                        }
                        b'[' => State::Csi,
                        // The emulator does what these say, and still waits for the rest of the sequence.
                        CAN | SUB => State::Ground,
                        ..0x20 | 0x7f.. => State::Esc,
                        _ => State::Ground,
                    };
                    at += 1;
                }
                State::Csi => {
                    self.buffer.push(byte);
                    at += 1;
                    let ends = (0x40..=0x7e).contains(&byte);
                    if ends || byte == ESC || self.buffer.len() > MAX_CSI {
                        match self.buffer.as_slice() {
                            b"?9001h" => out(Piece::Mark(Mark::Win32Input(true))),
                            b"?9001l" => out(Piece::Mark(Mark::Win32Input(false))),
                            _ => {}
                        }
                        self.state = if byte == ESC {
                            State::Esc
                        } else {
                            State::Ground
                        };
                    }
                }
                State::Osc => {
                    let rest = &bytes[at..];
                    let end = rest
                        .iter()
                        .position(|byte| matches!(*byte, BEL | CAN | SUB | ESC));
                    self.collect(&rest[..end.unwrap_or(rest.len())]);
                    let Some(end) = end else {
                        return;
                    };
                    at += end + 1;
                    passed = at;
                    self.state = match rest[end] {
                        BEL => {
                            self.finish(&[BEL], &mut out);
                            State::Ground
                        }
                        ESC => {
                            self.finish(b"\x1b\\", &mut out);
                            State::OscEsc
                        }
                        // Called off.
                        _ => {
                            out(Piece::Skipped);
                            State::Ground
                        }
                    };
                    self.too_long = false;
                }
                State::OscEsc => {
                    if byte == b'\\' {
                        at += 1;
                        self.state = State::Ground;
                    } else {
                        out(Piece::Output(&[ESC]));
                        self.state = State::Esc;
                    }
                    passed = at;
                }
            }
        }
        if self.state != State::Osc && passed < bytes.len() {
            out(Piece::Output(&bytes[passed..]));
        }
    }

    fn collect(&mut self, bytes: &[u8]) {
        if self.too_long {
            return;
        }
        let (first, rest) = bytes.split_at(bytes.len().min(MAX.saturating_sub(self.buffer.len())));
        self.buffer.extend_from_slice(first);
        if rest.is_empty() {
            return;
        }
        if self.buffer.starts_with(b"52;") && self.buffer.len() + rest.len() <= MAX_COPY {
            self.buffer.extend_from_slice(rest);
        } else {
            self.too_long = true;
            self.buffer = Vec::new();
        }
    }

    fn finish(&mut self, end: &[u8], out: &mut impl FnMut(Piece<'_>)) {
        if self.too_long {
            return out(Piece::Skipped);
        }
        let number = self.buffer.split(|byte| *byte == b';').next();
        match number.unwrap_or_default() {
            // Title, colours, links, the form of the cursor.
            b"0" | b"2" | b"4" | b"8" | b"10" | b"11" | b"12" | b"50" | b"104" | b"110"
            | b"111" | b"112" => {
                for piece in [b"]", self.buffer.as_slice(), end] {
                    out(Piece::Output(piece));
                }
            }
            b"52" => {
                let command = std::mem::take(&mut self.buffer);
                out(Piece::Skipped);
                out(Piece::Mark(Mark::Copy(command)));
            }
            _ => {
                out(Piece::Skipped);
                if let Some(mark) = std::str::from_utf8(&self.buffer).ok().and_then(read) {
                    out(Piece::Mark(mark));
                }
            }
        }
    }
}

/// What a command of a shell says.
fn read(text: &str) -> Option<Mark> {
    if let Some(path) = text.strip_prefix("9;9;") {
        return Some(Mark::Folder(path.trim_matches('"').to_owned()));
    }
    if let Some(url) = text.strip_prefix("7;") {
        return path_of_file_url(url).map(Mark::Folder);
    }
    let mut parts = text.strip_prefix("133;")?.split(';');
    match parts.next()? {
        "A" => {
            let from = parts.find_map(|part| part.strip_prefix("aid="));
            Some(Mark::Prompt(from.map(str::to_owned)))
        }
        "C" => Some(Mark::Running),
        "D" => {
            let code = parts.next().and_then(|code| code.parse::<i64>().ok());
            // Windows' codes are unsigned, and written either way.
            Some(Mark::Done(code.map(|code| code as i32)))
        }
        _ => None,
    }
}

/// The text in a [`Mark::Copy`]: `52 ; which clipboard ; base64`. `None` for a question what is on the clipboard, which
/// is never answered: any web page shown with `curl` could ask it.
///
/// Can take some milliseconds.
pub(crate) fn copied_text(command: &[u8]) -> Option<String> {
    const BASE64: GeneralPurpose = GeneralPurpose::new(
        &STANDARD,
        GeneralPurposeConfig::new().with_decode_padding_mode(DecodePaddingMode::Indifferent),
    );
    let data = command.splitn(3, |byte| *byte == b';').nth(2)?;
    let decoded = match data.iter().any(u8::is_ascii_whitespace) {
        // Unix's `base64` breaks its lines.
        true => {
            let data: Vec<u8> = data
                .iter()
                .copied()
                .filter(|byte| !byte.is_ascii_whitespace())
                .collect();
            BASE64.decode(data)
        }
        false => BASE64.decode(data),
    };
    let text = String::from_utf8(decoded.ok()?).ok()?;
    (!text.is_empty()).then_some(text)
}

/// The path in `file://host/C:/a%20b`, with the escapes resolved. `None` for other URLs.
pub(crate) fn path_of_file_url(url: &str) -> Option<String> {
    let rest = url.strip_prefix("file://")?;
    let path = &rest[rest.find('/')?..];
    let (bytes, mut out, mut at) = (path.as_bytes(), Vec::new(), 0);
    while let Some(&byte) = bytes.get(at) {
        let escaped = (byte == b'%')
            .then(|| path.get(at + 1..at + 3))
            .flatten()
            .and_then(|digits| u8::from_str_radix(digits, 16).ok());
        out.push(escaped.unwrap_or(byte));
        at += if escaped.is_some() { 3 } else { 1 };
    }
    let path = String::from_utf8(out).ok()?;
    let has_drive = path.as_bytes().get(2) == Some(&b':');
    Some(if has_drive {
        path[1..].to_owned()
    } else {
        path
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The marks in some output, and what the emulator gets of it.
    fn both(pieces: &[&[u8]]) -> (Vec<Mark>, String) {
        let (mut tap, mut marks, mut passed) = (Tap::default(), Vec::new(), Vec::new());
        for piece in pieces {
            tap.feed(piece, |piece| match piece {
                Piece::Mark(mark) => marks.push(mark),
                Piece::Skipped => passed.extend_from_slice(REST),
                Piece::Output(bytes) => passed.extend_from_slice(bytes),
            });
        }
        (marks, String::from_utf8_lossy(&passed).replace('\x1b', "^"))
    }

    fn marks(output: &[u8]) -> Vec<Mark> {
        both(&[output]).0
    }

    fn passed(output: &[u8]) -> String {
        both(&[output]).1
    }

    fn folder(path: &str) -> Mark {
        Mark::Folder(path.into())
    }

    #[test]
    fn folders() {
        assert_eq!(
            marks(b"hi\x1b]9;9;C:\\Users\x1b\\PS>"),
            [folder("C:\\Users")]
        );
        assert_eq!(marks(b"\x1b]9;9;\"C:\\a b\"\x07"), [folder("C:\\a b")]);
        assert_eq!(
            marks(b"\x1b]7;file://host/C:/a%20b\x07"),
            [folder("C:/a b")]
        );
        assert_eq!(
            marks(b"\x1b]7;file://host/home/%D7%A9\x07"),
            [folder("/home/ש")]
        );
        assert_eq!(marks(b"\x1b]7;file://host/50%zz\x07"), [folder("/50%zz")]);
        assert_eq!(marks(b"\x1b]7;http://host/x\x07"), []);
    }

    #[test]
    fn prompts() {
        assert_eq!(marks(b"\x1b]133;A\x07\x1b[31mred"), [Mark::Prompt(None)]);
        assert_eq!(
            marks(b"\x1b]133;A;cl=m;aid=x1\x07"),
            [Mark::Prompt(Some("x1".into()))]
        );
        assert_eq!(marks(b"\x1b]133;C\x1b\\"), [Mark::Running]);
        assert_eq!(marks(b"\x1b]133;D\x1b\\"), [Mark::Done(None)]);
        assert_eq!(marks(b"\x1b]133;D;5\x1b\\"), [Mark::Done(Some(5))]);
        assert_eq!(
            marks(b"\x1b]133;D;4294967295\x1b\\"),
            [Mark::Done(Some(-1))]
        );
    }

    #[test]
    fn windows_keys() {
        assert_eq!(marks(b"\x1b[?9001h\x1b[?1004h"), [Mark::Win32Input(true)]);
        assert_eq!(marks(b"\x1b[?9001l"), [Mark::Win32Input(false)]);
        assert_eq!(marks(b"\x1b[?90011h\x1b[38;5;9001hx"), []);
        // An aborted sequence doesn't hide the next one.
        assert_eq!(marks(b"\x1b[?90\x1b[?9001h"), [Mark::Win32Input(true)]);
    }

    #[test]
    fn what_the_emulator_gets() {
        for (output, wanted) in [
            ("plain שלום", "plain שלום"),
            ("a\x1b[31mb\x1b(Bc\x1b\\", "a^[31mb^(Bc^\\"),
            // Titles, colours and links are for it, however they end.
            ("a\x1b]0;title\x07b", "a^]0;title\x07b"),
            ("a\x1b]2;title\x1b\\b", "a^]2;title^\\b"),
            ("\x1b]104\x07", "^]104\x07"),
            ("\x1b]8;;http://a\x1b\\x", "^]8;;http://a^\\x"),
            ("\x1b]0;title\x1b[0mb", "^]0;title^\\^[0mb"),
            // These aren't.
            ("a\x1b]133;A\x07b", "a^\\b"),
            ("a\x1b]1337;File=:AAAA\x1b\\b", "a^\\b"),
            ("a\x1b]\x07b", "a^\\b"),
            // Called off.
            ("a\x1b]0;title\x18b", "a^\\b"),
            // What was open before ends all the same, and ESC with something odd after it is still ESC.
            ("\x1b[3\x1b]133;A\x07mb", "^[3^\\mb"),
            ("\x1b\n]133;A\x07b", "^\n\\b"),
            ("\x1b\x1b]133;A\x07b", "^^\\b"),
        ] {
            assert_eq!(passed(output.as_bytes()), wanted, "{output:?}");
        }
    }

    #[test]
    fn split_anywhere() {
        let whole =
            b"x\x1b[0m\x1b[?9001h\x1b]9;9;\\\\srv\\share\x1b\\y\x1b]0;title\x07z\x1b]0;b\x1b[1m";
        let (_, passed) = both(&[whole]);
        for i in 0..whole.len() {
            for j in i..whole.len() {
                let (marks, others) = both(&[&whole[..i], &whole[i..j], &whole[j..]]);
                assert_eq!(marks, [Mark::Win32Input(true), folder("\\\\srv\\share")]);
                assert_eq!(others, passed);
            }
        }
    }

    #[test]
    fn long_strings_are_thrown_away() {
        let long = |start: &str, length: usize, end: &str| {
            [start.as_bytes(), &vec![b'A'; length], end.as_bytes()].concat()
        };
        for start in ["\x1b]0;", "\x1b]1337;File=:", "\x1b]9;9;"] {
            let bytes = long(start, 100_000, "\x07b\x1b]9;9;D:\\\x07");
            let (mut tap, mut marks, mut passed) = (Tap::default(), Vec::new(), Vec::new());
            for piece in bytes.chunks(1000) {
                tap.feed(piece, |piece| match piece {
                    Piece::Mark(mark) => marks.push(mark),
                    Piece::Skipped => passed.extend_from_slice(REST),
                    Piece::Output(bytes) => passed.extend_from_slice(bytes),
                });
                assert!(tap.buffer.capacity() <= 2 * MAX);
            }
            assert_eq!(marks, [folder("D:\\")]);
            assert_eq!(passed, b"\x1b\\b\x1b\\");
        }
        // The clipboard gets more.
        let marks = marks(&long("\x1b]52;c;", 100_000, "\x07"));
        let [Mark::Copy(command)] = marks.as_slice() else {
            panic!("{}", marks.len());
        };
        assert_eq!(copied_text(command).map(|text| text.len()), Some(75_000));
        assert_eq!(
            super::tests::marks(&long("\x1b]52;c;", MAX_COPY, "\x07")),
            []
        );
    }

    #[test]
    fn clipboard() {
        let text = |command: &str| copied_text(command.as_bytes());
        assert_eq!(text("52;c;aGk=").as_deref(), Some("hi"));
        assert_eq!(text("52;;aGk").as_deref(), Some("hi"));
        assert_eq!(text("52;c;16nX\r\nnNeV150=").as_deref(), Some("שלום"));
        for nothing in ["52;c;?", "52;c;", "52;c", "52", "52;c;/w=="] {
            assert_eq!(text(nothing), None, "{nothing}");
        }
    }
}
