//! What cameras write into photos: which way is up, a small picture, when and with what.

/// The parts of EXIF data that previews use.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Exif {
    /// 1 to 8, or 0 if it doesn't say.
    pub orientation: u16,
    /// Where in the file a small JPEG is, and its length.
    pub thumbnail: Option<(u64, usize)>,
    /// When the photo was taken, by the camera's clock: `2026-10-04 17:20`.
    pub taken: Option<String>,
    /// The camera, as it calls itself.
    pub camera: Option<String>,
}

/// Finds the data in the start of a JPEG, or in a camera format that is a TIFF.
pub fn find(head: &[u8]) -> Option<Exif> {
    if head.starts_with(b"II") || head.starts_with(b"MM") {
        return parse(head, 0);
    }
    let mut at = 2;
    // Segments: FF, a kind, a length that counts itself. The picture starts at DA.
    loop {
        let [0xFF, kind, high, low] = *head.get(at..at + 4)?.first_chunk()? else {
            return None;
        };
        let len = usize::from(u16::from_be_bytes([high, low]));
        let body = at + 4;
        match kind {
            0xE1 if head.get(body..)?.starts_with(b"Exif\0\0") => {
                return parse(head.get(body + 6..)?, body as u64 + 6);
            }
            0xDA | 0xD9 => return None,
            _ => at += 2 + len.max(2),
        }
    }
}

/// `base` is where `tiff` starts in the file.
fn parse(tiff: &[u8], base: u64) -> Option<Exif> {
    let data = Tiff {
        bytes: tiff,
        little: tiff.starts_with(b"II"),
    };
    let first = data.long(4)? as usize;
    let mut found = Exif::default();
    let (mut make, mut model, mut details) = (None, None, None);
    data.directory(first, |tag, value| match tag {
        0x0112 => found.orientation = data.short(value).unwrap_or(0),
        0x010F => make = data.text(value),
        0x0110 => model = data.text(value),
        0x0132 => found.taken = data.text(value).and_then(date),
        0x8769 => details = data.long(value),
        _ => {}
    });
    // "Canon" and "Canon EOS R5", or "Apple" and "iPhone 15 Pro".
    found.camera = match (make, model) {
        (Some(make), Some(model)) if !model.starts_with(make.split(' ').next()?) => {
            Some(format!("{make} {model}"))
        }
        (_, Some(model)) => Some(model),
        (make, None) => make,
    };
    if let Some(details) = details {
        data.directory(details as usize, |tag, value| {
            if tag == 0x9003 {
                found.taken = data.text(value).and_then(date).or(found.taken.take());
            }
        });
    }
    // The second directory describes the small picture.
    if let Some(second) = data.next(first).filter(|&at| at != 0) {
        let (mut from, mut len) = (0, 0);
        data.directory(second, |tag, value| match tag {
            0x0201 => from = data.long(value).unwrap_or(0),
            0x0202 => len = data.long(value).unwrap_or(0),
            _ => {}
        });
        if from != 0 && (200..=4 << 20).contains(&len) {
            found.thumbnail = Some((base + u64::from(from), len as usize));
        }
    }
    Some(found)
}

/// `2026:10:04 17:20:11` as EXIF writes it, without the seconds. Cameras without a clock write zeros or spaces.
fn date(text: String) -> Option<String> {
    let (day, time) = text.trim().split_once(' ')?;
    let digits = day.bytes().filter(u8::is_ascii_digit).count();
    if digits != 8 || day.starts_with("0000") {
        return None;
    }
    Some(format!("{} {}", day.replace(':', "-"), time.get(..5)?))
}

struct Tiff<'a> {
    bytes: &'a [u8],
    little: bool,
}

impl Tiff<'_> {
    fn short(&self, at: usize) -> Option<u16> {
        let bytes = *self.bytes.get(at..)?.first_chunk()?;
        Some(if self.little {
            u16::from_le_bytes(bytes)
        } else {
            u16::from_be_bytes(bytes)
        })
    }

    fn long(&self, at: usize) -> Option<u32> {
        let bytes = *self.bytes.get(at..)?.first_chunk()?;
        Some(if self.little {
            u32::from_le_bytes(bytes)
        } else {
            u32::from_be_bytes(bytes)
        })
    }

    /// Calls back with each entry's tag and where its value is.
    fn directory(&self, at: usize, mut entry: impl FnMut(u16, usize)) {
        for i in 0..usize::from(self.short(at).unwrap_or(0)).min(200) {
            let at = at + 2 + i * 12;
            let Some(tag) = self.short(at) else { return };
            entry(tag, at + 8);
        }
    }

    /// Where the directory after this one is.
    fn next(&self, at: usize) -> Option<usize> {
        let count = usize::from(self.short(at)?);
        Some(self.long(at + 2 + count * 12)? as usize)
    }

    /// The text of an entry whose value is at `value`.
    fn text(&self, value: usize) -> Option<String> {
        let count = self.long(value.checked_sub(4)?)? as usize;
        let from = if count <= 4 {
            value
        } else {
            self.long(value)? as usize
        };
        let bytes = self.bytes.get(from..from.checked_add(count.min(200))?)?;
        let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
        let text = String::from_utf8_lossy(&bytes[..end]).trim().to_owned();
        (!text.is_empty()).then_some(text)
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// A TIFF block with the tags above, in either byte order.
    pub fn sample(little: bool, orientation: u16, small: &[u8]) -> Vec<u8> {
        let mut out: Vec<u8> = if little {
            b"II*\0".into()
        } else {
            b"MM\0*".into()
        };
        let long = |v: u32| {
            if little {
                v.to_le_bytes()
            } else {
                v.to_be_bytes()
            }
        };
        let short = |v: u16| {
            if little {
                v.to_le_bytes()
            } else {
                v.to_be_bytes()
            }
        };
        out.extend(long(8));
        let texts: [(u16, &[u8]); 3] = [
            (0x010F, b"Apple\0"),
            (0x0110, b"iPhone 15 Pro\0"),
            (0x0132, b"2026:10:04 17:20:11\0"),
        ];
        let after_first = 8 + 2 + 4 * 12 + 4;
        let second = after_first + texts.iter().map(|t| t.1.len()).sum::<usize>();
        let picture = second + 2 + 2 * 12 + 4;
        out.extend(short(4));
        out.extend(short(0x0112));
        out.extend(short(3));
        out.extend(long(1));
        out.extend(short(orientation));
        out.extend([0, 0]);
        let mut at = after_first;
        for (tag, text) in texts {
            out.extend(short(tag));
            out.extend(short(2));
            out.extend(long(text.len() as u32));
            out.extend(long(at as u32));
            at += text.len();
        }
        out.extend(long(second as u32));
        texts.iter().for_each(|t| out.extend(t.1));
        out.extend(short(2));
        for (tag, value) in [(0x0201, picture), (0x0202, small.len())] {
            out.extend(short(tag));
            out.extend(short(4));
            out.extend(long(1));
            out.extend(long(value as u32));
        }
        out.extend(long(0));
        assert_eq!(out.len(), picture);
        out.extend(small);
        out
    }

    /// A JPEG with an EXIF segment put in front of its picture.
    pub fn with_exif(jpeg: &[u8], exif: &[u8]) -> Vec<u8> {
        let len = (exif.len() + 8) as u16;
        let segment = [&[0xFF, 0xE1], &len.to_be_bytes()[..], b"Exif\0\0", exif].concat();
        [&jpeg[..2], &segment, &jpeg[2..]].concat()
    }

    #[test]
    fn both_byte_orders() {
        for little in [true, false] {
            let small = [7; 300];
            let file = with_exif(b"\xFF\xD8\xFF\xDA\0\0", &sample(little, 6, &small));
            let exif = find(&file).unwrap();
            assert_eq!(exif.orientation, 6);
            assert_eq!(exif.camera.as_deref(), Some("Apple iPhone 15 Pro"));
            assert_eq!(exif.taken.as_deref(), Some("2026-10-04 17:20"));
            let (from, len) = exif.thumbnail.unwrap();
            assert_eq!(&file[from as usize..][..len], small);
        }
    }

    #[test]
    fn broken_data_is_no_data() {
        let good = with_exif(b"\xFF\xD8\xFF\xDA\0\0", &sample(true, 6, &[7; 300]));
        for end in 0..good.len() {
            let _ = find(&good[..end]);
        }
        for at in 0..good.len() {
            for value in [0, 0x7F, 0xFF] {
                let mut bad = good.clone();
                bad[at] = value;
                let _ = find(&bad);
            }
        }
        assert_eq!(find(b"\xFF\xD8"), None);
        assert_eq!(date("0000:00:00 00:00:00".into()), None);
        assert_eq!(date("    :  :     :  :  ".into()), None);
    }
}
