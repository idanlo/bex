//! The four ways in which ID3v2 writes text.

/// The byte in front of a text says which one it is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Encoding {
    Latin1,
    /// With a byte order mark. Without one, as some programs write it, it is what Windows calls Unicode.
    Utf16,
    /// Only in 2.4
    Utf16Be,
    /// Only in 2.4
    Utf8,
}

impl Encoding {
    pub fn from_byte(byte: u8) -> Option<Self> {
        Some(match byte {
            0 => Self::Latin1,
            1 => Self::Utf16,
            2 => Self::Utf16Be,
            3 => Self::Utf8,
            _ => return None,
        })
    }

    /// Up to the zero that ends a text, and what follows it. Everything is the text if there is no zero.
    pub fn split(self, data: &[u8]) -> (&[u8], &[u8]) {
        match self {
            Self::Latin1 | Self::Utf8 => split_at_zero(data),
            Self::Utf16 | Self::Utf16Be => {
                match data
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .position(|unit| *unit == [0, 0])
                {
                    Some(at) => (&data[..at * 2], &data[at * 2 + 2..]),
                    None => (data, &[]),
                }
            }
        }
    }

    /// Zeros in the text stay, see [`values`].
    pub fn decode(self, data: &[u8]) -> String {
        match self {
            Self::Latin1 => latin1(data),
            Self::Utf8 => String::from_utf8_lossy(data).into_owned(),
            Self::Utf16 | Self::Utf16Be => {
                let is_big = match data {
                    [0xFE, 0xFF, ..] => true,
                    [0xFF, 0xFE, ..] => false,
                    _ => self == Self::Utf16Be,
                };
                let units = data.as_chunks().0.iter().map(|unit| match is_big {
                    true => u16::from_be_bytes(*unit),
                    false => u16::from_le_bytes(*unit),
                });
                // The mark is in front of every value, also of those in the middle.
                char::decode_utf16(units)
                    .map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER))
                    .filter(|c| *c != '\u{FEFF}')
                    .collect()
            }
        }
    }
}

pub fn split_at_zero(data: &[u8]) -> (&[u8], &[u8]) {
    match data.iter().position(|byte| *byte == 0) {
        Some(at) => (&data[..at], &data[at + 1..]),
        None => (data, &[]),
    }
}

pub fn latin1(data: &[u8]) -> String {
    data.iter().map(|byte| *byte as char).collect()
}

/// The values of a text with several, which 2.4 separates with zeros.
pub fn values(text: &str) -> impl Iterator<Item = &str> {
    text.split('\0').filter(|value| !value.is_empty())
}

/// Several values in one text, as 2.3 has them.
pub fn joined(text: &str) -> String {
    values(text).collect::<Vec<_>>().join("/")
}

/// The names in a text. With `by_slash` it is one that 2.3 separates with "/", unless there are zeros in it: then the
/// program that wrote it has used those, and a slash is in a name.
pub fn names(text: &str, by_slash: bool) -> Vec<String> {
    let separator = match by_slash && !text.contains('\0') {
        true => '/',
        false => '\0',
    };
    distinct(text.split(separator))
}

/// Without spaces around them, empty ones and those that were there already.
pub fn distinct<'a>(texts: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for name in texts.into_iter().map(str::trim) {
        if !name.is_empty() && !names.iter().any(|known| known == name) {
            names.push(name.to_owned());
        }
    }
    names
}

/// Texts that belong into one frame share one encoding.
///
/// Letters such as "é" would fit in Latin-1 too, but some programs read that as the old code page of the PC, which is
/// another one in Israel than in France. So only what is the same everywhere is written like that.
pub fn encoding_for<'a>(mut texts: impl Iterator<Item = &'a str>) -> Encoding {
    match texts.all(str::is_ascii) {
        true => Encoding::Latin1,
        false => Encoding::Utf16,
    }
}

/// Adds a text in one of the two encodings that Bex writes, and the zero that ends it if something follows.
pub fn push(out: &mut Vec<u8>, encoding: Encoding, text: &str, ends: bool) {
    if encoding == Encoding::Latin1 {
        out.extend_from_slice(text.as_bytes());
    } else {
        out.extend_from_slice(&[0xFF, 0xFE]);
        out.extend(text.encode_utf16().flat_map(u16::to_le_bytes));
    }
    if ends {
        let zeros: &[u8] = match encoding {
            Encoding::Latin1 => &[0],
            _ => &[0, 0],
        };
        out.extend_from_slice(zeros);
    }
}

/// The byte for [`push`].
pub fn byte(encoding: Encoding) -> u8 {
    match encoding {
        Encoding::Latin1 => 0,
        _ => 1,
    }
}
