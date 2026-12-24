//! Finds what the shell says about itself in its output: its folder, where prompts are, how keys should be sent.
//!
//! `alacritty_terminal` throws these sequences away, so the bytes are read here before they get to it.

use memchr::memchr;

/// Something a shell or ConPTY said.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Mark {
    /// The current folder, as written: OSC 7 (a `file:` URL, decoded) or OSC 9;9. Any program can print one.
    Folder(String),
    /// OSC 133;A: a prompt is being shown. (B says where it ends, which makes no difference here: whoever waits for the
    /// prompt may have typed something by then.)
    Prompt,
    /// OSC 133;C: a command starts.
    Running,
    /// OSC 133;D: the command ended, with its exit code if the shell gives one.
    Done(Option<i32>),
    /// `CSI ? 9001 h` or `l`: whether keys can be sent as Windows key events. See [`crate::keys`].
    Win32Input(bool),
}

/// Reads bytes in pieces of any size. Plain output costs one search for ESC.
#[derive(Default)]
pub struct Tap {
    state: State,
    buffer: Vec<u8>,
}

#[derive(Clone, Copy, Default, PartialEq)]
enum State {
    #[default]
    Ground,
    Esc,
    Osc,
    /// ESC inside an OSC: the end of it, if a backslash follows.
    OscEsc,
    Csi,
}

/// Longer strings (pictures, clipboard contents) are skipped, not collected.
const MAX: usize = 4096;
/// `?9001h` and nothing longer.
const MAX_CSI: usize = 6;

impl Tap {
    /// Reads the next piece of output.
    pub fn feed(&mut self, mut bytes: &[u8], mut found: impl FnMut(Mark)) {
        while let Some(&first) = bytes.first() {
            match self.state {
                State::Ground => match memchr(0x1b, bytes) {
                    Some(at) => {
                        bytes = &bytes[at + 1..];
                        self.state = State::Esc;
                    }
                    None => return,
                },
                State::Esc => {
                    self.buffer.clear();
                    self.state = match first {
                        b']' => State::Osc,
                        b'[' => State::Csi,
                        0x1b => State::Esc,
                        _ => State::Ground,
                    };
                    bytes = &bytes[1..];
                }
                State::Csi => {
                    self.buffer.push(first);
                    bytes = &bytes[1..];
                    let ends = (0x40..=0x7e).contains(&first);
                    if ends || first == 0x1b || self.buffer.len() > MAX_CSI {
                        match self.buffer.as_slice() {
                            b"?9001h" => found(Mark::Win32Input(true)),
                            b"?9001l" => found(Mark::Win32Input(false)),
                            _ => {}
                        }
                        self.state = if first == 0x1b {
                            State::Esc
                        } else {
                            State::Ground
                        };
                    }
                }
                State::Osc => {
                    let end = bytes
                        .iter()
                        .position(|byte| matches!(byte, 0x07 | 0x1b))
                        .unwrap_or(bytes.len());
                    if self.buffer.len() <= MAX {
                        self.buffer.extend_from_slice(&bytes[..end.min(MAX + 1)]);
                    }
                    let Some(&terminator) = bytes.get(end) else {
                        return;
                    };
                    if terminator == 0x07 {
                        self.emit(&mut found);
                        self.state = State::Ground;
                    } else {
                        self.state = State::OscEsc;
                    }
                    bytes = &bytes[end + 1..];
                }
                State::OscEsc => {
                    if first == b'\\' {
                        self.emit(&mut found);
                        self.state = State::Ground;
                        bytes = &bytes[1..];
                    } else {
                        self.state = State::Esc;
                    }
                }
            }
        }
    }

    fn emit(&mut self, found: &mut impl FnMut(Mark)) {
        if self.buffer.len() > MAX {
            return;
        }
        let Ok(text) = std::str::from_utf8(&self.buffer) else {
            return;
        };
        if let Some(path) = text.strip_prefix("9;9;") {
            found(Mark::Folder(path.trim_matches('"').to_owned()));
        } else if let Some(url) = text.strip_prefix("7;") {
            if let Some(path) = path_of_file_url(url) {
                found(Mark::Folder(path));
            }
        } else if let Some(mark) = text.strip_prefix("133;") {
            let mut parts = mark.split(';');
            match parts.next() {
                Some("A") => found(Mark::Prompt),
                Some("C") => found(Mark::Running),
                Some("D") => {
                    let code = parts.next().and_then(|code| code.parse::<i64>().ok());
                    // Windows' codes are unsigned, and written either way.
                    found(Mark::Done(code.map(|code| code as i32)));
                }
                _ => {}
            }
        }
    }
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

    fn read(pieces: &[&[u8]]) -> Vec<Mark> {
        let (mut tap, mut marks) = (Tap::default(), Vec::new());
        for piece in pieces {
            tap.feed(piece, |mark| marks.push(mark));
        }
        marks
    }

    fn folder(path: &str) -> Mark {
        Mark::Folder(path.into())
    }

    #[test]
    fn folders() {
        assert_eq!(
            read(&[b"hi\x1b]9;9;C:\\Users\x1b\\PS>"]),
            [folder("C:\\Users")]
        );
        assert_eq!(read(&[b"\x1b]9;9;\"C:\\a b\"\x07"]), [folder("C:\\a b")]);
        assert_eq!(
            read(&[b"\x1b]7;file://host/C:/a%20b\x07"]),
            [folder("C:/a b")]
        );
        assert_eq!(
            read(&[b"\x1b]7;file://host/home/%D7%A9\x07"]),
            [folder("/home/ש")]
        );
        assert_eq!(read(&[b"\x1b]7;file://host/50%zz\x07"]), [folder("/50%zz")]);
        assert_eq!(read(&[b"\x1b]7;http://host/x\x07"]), []);
    }

    #[test]
    fn prompts() {
        assert_eq!(read(&[b"\x1b]133;A\x07\x1b[31mred"]), [Mark::Prompt]);
        assert_eq!(read(&[b"\x1b]133;C\x1b\\"]), [Mark::Running]);
        assert_eq!(read(&[b"\x1b]133;D\x1b\\"]), [Mark::Done(None)]);
        assert_eq!(read(&[b"\x1b]133;D;5\x1b\\"]), [Mark::Done(Some(5))]);
        assert_eq!(
            read(&[b"\x1b]133;D;4294967295\x1b\\"]),
            [Mark::Done(Some(-1))]
        );
    }

    #[test]
    fn windows_keys() {
        assert_eq!(read(&[b"\x1b[?9001h\x1b[?1004h"]), [Mark::Win32Input(true)]);
        assert_eq!(read(&[b"\x1b[?9001l"]), [Mark::Win32Input(false)]);
        assert_eq!(read(&[b"\x1b[?90011h\x1b[38;5;9001hx"]), []);
        // An aborted sequence doesn't hide the next one.
        assert_eq!(read(&[b"\x1b[?90\x1b[?9001h"]), [Mark::Win32Input(true)]);
    }

    #[test]
    fn split_anywhere() {
        let whole = b"x\x1b[0m\x1b[?9001h\x1b]9;9;\\\\srv\\share\x1b\\y\x1b]0;title\x07";
        for i in 0..whole.len() {
            for j in i..whole.len() {
                assert_eq!(
                    read(&[&whole[..i], &whole[i..j], &whole[j..]]),
                    [Mark::Win32Input(true), folder("\\\\srv\\share")]
                );
            }
        }
    }

    #[test]
    fn long_strings_are_skipped() {
        let mut bytes = b"\x1b]52;c;".to_vec();
        bytes.extend(vec![b'A'; 100_000]);
        bytes.extend(b"\x07\x1b]9;9;D:\\\x07");
        let mut tap = Tap::default();
        let mut marks = Vec::new();
        for piece in bytes.chunks(1000) {
            tap.feed(piece, |mark| marks.push(mark));
            assert!(tap.buffer.len() <= 2 * MAX);
        }
        assert_eq!(marks, [folder("D:\\")]);
    }
}
