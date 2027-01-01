//! A text from the bytes of a file and back into the same bytes.
//!
//! The preview decodes whatever it gets and shows a sign for what it can't read. Written back, that would be damage. So
//! only what is sure to come out as it went in is taken here.

/// A longer file is only shown. All of it is in memory while it is edited, and is written anew.
pub const LARGEST_EDITED: u64 = 1 << 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Letters {
    Utf8,
    Utf16 { big_endian: bool },
}

/// How a text is written in its file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Spelling {
    letters: Letters,
    /// It begins with a byte order mark.
    mark: bool,
}

impl Spelling {
    /// The text in these bytes without its mark, and how to write it again. `None` if that would give other bytes, or if it
    /// is no text.
    pub fn read(mut bytes: Vec<u8>) -> Option<(String, Self)> {
        let (letters, skip) = match bytes.as_slice() {
            [0xEF, 0xBB, 0xBF, ..] => (Letters::Utf8, 3),
            [0xFF, 0xFE, ..] => (Letters::Utf16 { big_endian: false }, 2),
            [0xFE, 0xFF, ..] => (Letters::Utf16 { big_endian: true }, 2),
            _ => (Letters::Utf8, 0),
        };
        bytes.drain(..skip);
        let text = match letters {
            Letters::Utf8 => String::from_utf8(bytes).ok()?,
            Letters::Utf16 { big_endian } => {
                let (units, []) = bytes.as_chunks::<2>() else {
                    return None;
                };
                let units = units.iter().map(|unit| match big_endian {
                    true => u16::from_be_bytes(*unit),
                    false => u16::from_le_bytes(*unit),
                });
                char::decode_utf16(units).collect::<Result<_, _>>().ok()?
            }
        };
        // UTF-16 without a mark, or no text at all.
        let mark = skip > 0;
        (!text.contains('\0')).then_some((text, Self { letters, mark }))
    }

    /// The bytes for a file.
    pub fn write(self, text: &str) -> Vec<u8> {
        let mark = if self.mark { "\u{FEFF}" } else { "" };
        match self.letters {
            Letters::Utf8 => [mark, text].concat().into_bytes(),
            Letters::Utf16 { big_endian } => {
                let mut bytes = Vec::with_capacity(2 + text.len() * 2);
                for unit in mark.encode_utf16().chain(text.encode_utf16()) {
                    bytes.extend(match big_endian {
                        true => unit.to_be_bytes(),
                        false => unit.to_le_bytes(),
                    });
                }
                bytes
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn utf16(text: &str, unit: fn(u16) -> [u8; 2]) -> Vec<u8> {
        text.encode_utf16().flat_map(unit).collect()
    }

    #[test]
    fn what_is_read_is_written_as_it_was() {
        let text = "a\r\nשלום 👩\n\u{FEFF}b";
        let marked = format!("\u{FEFF}{text}");
        for bytes in [
            Vec::new(),
            text.as_bytes().to_vec(),
            marked.as_bytes().to_vec(),
            utf16(&marked, u16::to_le_bytes),
            utf16(&marked, u16::to_be_bytes),
            vec![0xEF, 0xBB, 0xBF],
            vec![0xFF, 0xFE],
        ] {
            let (read, spelling) = Spelling::read(bytes.clone()).expect("a text");
            assert!(read.is_empty() || read == text);
            assert_eq!(spelling.write(&read), bytes);
        }
    }

    #[test]
    fn what_would_come_out_changed_is_refused() {
        for bytes in [
            b"caf\xE9".to_vec(),
            // Cut in the middle of a letter.
            b"\xD7".to_vec(),
            b"a\0b".to_vec(),
            utf16("no mark", u16::to_le_bytes),
            b"\xFF\xFEa\0b".to_vec(),
            // Half of a pair.
            b"\xFF\xFE\x00\xD8a\0".to_vec(),
            // UTF-32, whose mark begins like that of UTF-16.
            b"\xFF\xFE\0\0a\0\0\0".to_vec(),
        ] {
            assert_eq!(Spelling::read(bytes.clone()), None, "{bytes:?}");
        }
    }
}
