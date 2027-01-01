//! The frames of an ID3v2 tag, all in the form of 2.3. Those of a 2.4 tag also keep the form they had there.

use std::{borrow::Cow, io::Read};

use crate::{
    Version, convert,
    text::{self, Encoding},
};

/// A frame that inflates to more than this isn't read. No text and no picture in a tag comes near it.
const LARGEST_INFLATED: u64 = 32 << 20;

/// In the second byte of the flags of a 2.3 frame.
const COMPRESSED: u8 = 0x80;
const ENCRYPTED: u8 = 0x40;
pub const GROUPED: u8 = 0x20;

/// The length of the header of a tag, and of a 2.3 frame.
pub const HEADER: usize = 10;

pub type Id = [u8; 4];

/// A frame as a 2.3 file has it, without its header.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Frame {
    pub id: Id,
    pub flags: [u8; 2],
    pub body: Vec<u8>,
    /// The same as 2.4 has it. Usually one frame, two for the two lists of people, and none if this one comes from
    /// another version or was made here.
    pub newer: Vec<Newer>,
    /// The values of a text in `newer`. In `body` they are joined, and a slash in one of them looks like the end of it.
    pub values: Option<Vec<String>>,
    /// Only `newer` counts: 2.3 has nothing that says the same, or nobody knows what is in it.
    pub only_newer: bool,
}

/// A frame as a 2.4 file has it, without its header and never unsynchronised.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Newer {
    pub id: Id,
    pub flags: [u8; 2],
    pub body: Vec<u8>,
}

impl Newer {
    pub fn write(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.id);
        out.extend_from_slice(&as_synchsafe(self.body.len() as u32));
        out.extend_from_slice(&self.flags);
        out.extend_from_slice(&self.body);
    }
}

impl Frame {
    pub fn new(id: &Id, body: Vec<u8>) -> Self {
        Self {
            id: *id,
            body,
            ..Self::default()
        }
    }

    fn only_newer(newer: Newer) -> Self {
        Self {
            id: newer.id,
            newer: vec![newer],
            only_newer: true,
            ..Self::default()
        }
    }

    /// What is in it, without what the flags add. `None` if that can't be read.
    pub fn content(&self) -> Option<Cow<'_, [u8]>> {
        let mut data = &self.body[..];
        let flags = self.flags[1];
        if flags & ENCRYPTED != 0 || self.only_newer {
            return None;
        }
        let mut is_compressed = false;
        if flags & COMPRESSED != 0 {
            data = data.get(4..)?;
            is_compressed = true;
        }
        if flags & GROUPED != 0 {
            data = data.get(1..)?;
        }
        match is_compressed {
            true => inflate(data).map(Cow::Owned),
            false => Some(Cow::Borrowed(data)),
        }
    }

    /// The text, if it is a text frame, with the zeros between its values.
    pub fn text(&self) -> Option<String> {
        text_of(&self.content()?)
    }

    /// The flags of 2.4 for this frame, and what it has there in front of `content`.
    pub fn flags_2_4(&self) -> ([u8; 2], &[u8]) {
        let at = if self.flags[1] & COMPRESSED != 0 {
            4
        } else {
            0
        };
        let status = self.flags[0] >> 1 & 0x70;
        match self.body.get(at..at + 1) {
            Some(group) if self.flags[1] & GROUPED != 0 => ([status, 0x40], group),
            _ => ([status, 0], &[]),
        }
    }

    /// As 2.4 has a frame that can't be looked into. What the flags add is there in another order.
    pub fn closed_2_4(&self) -> Option<Newer> {
        let mut rest = &self.body[..];
        let mut take = |flag: u8, count: usize| match self.flags[1] & flag != 0 {
            true => {
                let (first, after) = rest.split_at_checked(count)?;
                rest = after;
                Some(first)
            }
            false => Some(&[][..]),
        };
        let (size, method, group) = (take(COMPRESSED, 4)?, take(ENCRYPTED, 1)?, take(GROUPED, 1)?);
        let mut format = 0;
        let mut body = Vec::with_capacity(self.body.len());
        for (part, flag) in [(group, 0x40), (method, 0x04)] {
            if !part.is_empty() {
                format |= flag;
                body.extend_from_slice(part);
            }
        }
        if let Some(size) = size.first_chunk::<4>() {
            let size = Some(u32::from_be_bytes(*size)).filter(|size| *size < 1 << 28)?;
            format |= 0x08 | 0x01;
            body.extend_from_slice(&as_synchsafe(size));
        }
        body.extend_from_slice(rest);
        Some(Newer {
            id: self.id,
            flags: [self.flags[0] >> 1 & 0x70, format],
            body,
        })
    }

    pub fn write(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.id);
        out.extend_from_slice(&(self.body.len() as u32).to_be_bytes());
        out.extend_from_slice(&self.flags);
        out.extend_from_slice(&self.body);
    }
}

fn inflate(data: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let read = flate2::read::ZlibDecoder::new(data)
        .take(LARGEST_INFLATED + 1)
        .read_to_end(&mut out);
    (read.is_ok() && out.len() as u64 <= LARGEST_INFLATED).then_some(out)
}

/// The first ten bytes of a tag.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Header {
    pub version: Version,
    flags: u8,
    /// Everything that belongs to the tag: header, frames, padding, and the footer that 2.4 may have.
    pub length: u64,
}

impl Header {
    /// `None` if there is no tag that can be read here.
    pub fn parse(data: &[u8]) -> Option<Self> {
        let &[b'I', b'D', b'3', major, minor, flags, a, b, c, d] = data.get(..HEADER)? else {
            return None;
        };
        let version = match major {
            2 => Version::V2_2,
            3 => Version::V2_3,
            4 => Version::V2_4,
            _ => return None,
        };
        let size = synchsafe([a, b, c, d]).filter(|_| minor != 0xFF)?;
        let footer = match version == Version::V2_4 && flags & 0x10 != 0 {
            true => HEADER,
            false => 0,
        };
        Some(Self {
            version,
            flags,
            length: (HEADER + footer) as u64 + size as u64,
        })
    }

    /// Whether the tag is written in the plainest way of this version, which is ours.
    pub fn is_plain(&self, version: Version) -> bool {
        self.version == version && self.flags == 0
    }
}

/// Four bytes with seven bits each.
fn synchsafe(bytes: [u8; 4]) -> Option<u32> {
    let is_safe = bytes.iter().all(|byte| byte & 0x80 == 0);
    is_safe.then(|| bytes.iter().fold(0, |n, byte| n << 7 | *byte as u32))
}

pub fn as_synchsafe(n: u32) -> [u8; 4] {
    [21, 14, 7, 0].map(|shift| (n >> shift) as u8 & 0x7F)
}

/// Takes out the zeros that were put after every 0xFF.
fn resynchronise(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len());
    let mut after_ff = false;
    for byte in data {
        if !(after_ff && *byte == 0) {
            out.push(*byte);
        }
        after_ff = *byte == 0xFF;
    }
    out
}

/// Some programs set the flag and write the bytes as they are. Then there is something that the scheme never leaves.
fn is_unsynchronised(data: &[u8]) -> bool {
    !data
        .windows(2)
        .any(|pair| pair[0] == 0xFF && pair[1] >= 0xE0)
        && data.last() != Some(&0xFF)
}

/// Reads the frames of a tag. `body` is what follows the header, as much of it as there is. Ends at the first frame
/// that makes no sense: what comes after it can't be found.
pub fn parse(header: &Header, body: &[u8]) -> Vec<Frame> {
    let mut body = Cow::Borrowed(body);
    let is_unsync = header.flags & 0x80 != 0;
    match header.version {
        Version::V2_4 => {}
        // It would be a compression that was never defined.
        Version::V2_2 if header.flags & 0x40 != 0 => return Vec::new(),
        _ if is_unsync => body = Cow::Owned(resynchronise(&body)),
        _ => {}
    }
    let mut at = 0;
    if header.version != Version::V2_2 && header.flags & 0x40 != 0 {
        at = extended_header(header.version, &body);
    }
    let body = body.get(at..).unwrap_or_default();
    frames(header.version, body, is_unsync, 0)
}

/// The length of the extended header. None of what it says matters to a reader.
fn extended_header(version: Version, body: &[u8]) -> usize {
    let Some(&[a, b, c, d]) = body.first_chunk::<4>() else {
        return 0;
    };
    // The flag is set, and there is a frame. Some programs do that.
    if is_id(&[a, b, c, d]) {
        return 0;
    }
    match version {
        Version::V2_4 => synchsafe([a, b, c, d]).map_or(0, |size| size as usize),
        _ => (u32::from_be_bytes([a, b, c, d]) as usize).saturating_add(4),
    }
}

fn is_id(id: &[u8]) -> bool {
    id.iter()
        .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit())
}

/// A frame as it is in the file.
struct Raw<'a> {
    id: &'a [u8],
    flags: [u8; 2],
    body: &'a [u8],
}

/// What is in a frame of 2.4.
pub struct Frame24<'a> {
    pub id: Id,
    /// The first byte of the flags, as 2.3 has it.
    pub status: u8,
    pub group: Option<u8>,
    pub data: Cow<'a, [u8]>,
}

/// Reads one frame off the front of `data`.
fn next<'a>(version: Version, plain_sizes: bool, data: &mut &'a [u8]) -> Option<Raw<'a>> {
    let raw = match version {
        Version::V2_2 => {
            let (head, rest) = data.split_first_chunk::<6>()?;
            let size = u32::from_be_bytes([0, head[3], head[4], head[5]]) as usize;
            Raw {
                id: &data[..3],
                flags: [0, 0],
                body: rest.get(..size)?,
            }
        }
        _ => {
            let (head, rest) = data.split_first_chunk::<HEADER>()?;
            let size = [head[4], head[5], head[6], head[7]];
            let size = match version == Version::V2_4 && !plain_sizes {
                true => synchsafe(size)?,
                false => u32::from_be_bytes(size),
            };
            Raw {
                id: &data[..4],
                flags: [head[8], head[9]],
                body: rest.get(..size as usize)?,
            }
        }
    };
    // Some programs that turned 2.2 into 2.3 left the names three letters long.
    let (name, end) = raw.id.split_at(3);
    if !is_id(name) || !(is_id(end) || matches!(end, [0 | b' '])) {
        return None;
    }
    let head = if raw.id.len() == 3 { 6 } else { HEADER };
    *data = &data[head + raw.body.len()..];
    Some(raw)
}

/// iTunes wrote the sizes of 2.4 as plain numbers for years. They are the same below 128, so this looks which way more
/// frames follow each other, and whether they end where they should.
fn has_plain_sizes(body: &[u8]) -> bool {
    let walk = |plain_sizes| {
        let (mut rest, mut count) = (body, 0);
        while next(Version::V2_4, plain_sizes, &mut rest).is_some() {
            count += 1;
        }
        (count, rest.first().is_none_or(|byte| *byte == 0))
    };
    walk(true) > walk(false)
}

/// `depth` is how many frames this is inside of: chapters have frames in them.
pub fn frames(version: Version, mut data: &[u8], is_unsync: bool, depth: u8) -> Vec<Frame> {
    let plain_sizes = version == Version::V2_4 && has_plain_sizes(data);
    let mut found = Vec::new();
    while let Some(raw) = next(version, plain_sizes, &mut data) {
        if version == Version::V2_2 {
            let frame = convert::from_2_2(raw.id, raw.body);
            found.extend(frame.map(|(id, body)| Frame::new(&id, body)));
            continue;
        }
        let id = match raw.id {
            &[a, b, c, d] if is_id(&[d]) => [a, b, c, d],
            short => match convert::name(&short[..3]) {
                Some(id) => id,
                None => continue,
            },
        };
        if version == Version::V2_4 {
            let newer = raw.plainly(id, is_unsync);
            let open = raw.open_2_4(id, is_unsync);
            let frame = open.and_then(|open| convert::from_2_4(&open, newer.clone(), depth));
            found.push(frame.unwrap_or_else(|| Frame::only_newer(newer)));
        } else {
            found.push(Frame {
                id,
                flags: raw.flags,
                body: raw.body.to_vec(),
                ..Frame::default()
            });
        }
    }
    if version == Version::V2_4 {
        convert::finish_2_4(&mut found);
    }
    found
}

impl Raw<'_> {
    /// A 2.4 frame as it is, but not unsynchronised.
    fn plainly(&self, id: Id, is_unsync: bool) -> Newer {
        let [status, format] = self.flags;
        // The group, the kind of encryption and the length come first, and only what is behind them was changed.
        let head = [(0x40, 1), (0x04, 1), (0x01, 4)];
        let head = head.iter().filter(|(flag, _)| format & flag != 0);
        let head: usize = head.map(|(_, length)| length).sum();
        let (head, data) = self.body.split_at(head.min(self.body.len()));
        let body = match (is_unsync || format & 0x02 != 0) && is_unsynchronised(data) {
            true => [head, &resynchronise(data)].concat(),
            false => self.body.to_vec(),
        };
        Newer {
            id,
            flags: [status, format & !0x02],
            body,
        }
    }

    /// What is in a 2.4 frame. `None` if it is encrypted or damaged.
    fn open_2_4(&self, id: Id, is_unsync: bool) -> Option<Frame24<'_>> {
        let flags = self.flags[1];
        let mut data = self.body;
        let mut group = None;
        if flags & 0x40 != 0 {
            let (first, rest) = data.split_first()?;
            (group, data) = (Some(*first), rest);
        }
        if flags & 0x04 != 0 {
            return None;
        }
        if flags & 0x01 != 0 {
            data = data.get(4..)?;
        }
        let mut data = Cow::Borrowed(data);
        if (is_unsync || flags & 0x02 != 0) && is_unsynchronised(&data) {
            data = Cow::Owned(resynchronise(&data));
        }
        if flags & 0x08 != 0 {
            data = Cow::Owned(inflate(&data)?);
        }
        Some(Frame24 {
            id,
            status: self.flags[0] << 1,
            group,
            data,
        })
    }
}

/// The text of a text frame, with the zeros between its values.
pub fn text_of(content: &[u8]) -> Option<String> {
    let (first, rest) = content.split_first()?;
    let text = Encoding::from_byte(*first)?.decode(rest);
    Some(text.trim_end_matches('\0').to_owned())
}

/// What is in a text frame with these values, separated as 2.4 does it.
pub fn texts(values: &[&str]) -> Vec<u8> {
    let encoding = text::encoding_for(values.iter().copied());
    let mut body = vec![text::byte(encoding)];
    for (at, value) in values.iter().enumerate() {
        text::push(&mut body, encoding, value, at + 1 < values.len());
    }
    body
}

/// A text frame.
pub fn text_frame(id: &Id, value: &str) -> Frame {
    Frame::new(id, texts(&[value]))
}

/// A text frame with several values, in the forms of both versions.
pub fn list_frame(id: &Id, values: Vec<String>) -> Frame {
    let each: Vec<&str> = values.iter().map(String::as_str).collect();
    let newer = Newer {
        id: *id,
        flags: [0, 0],
        body: texts(&each),
    };
    Frame {
        newer: vec![newer],
        values: Some(values.clone()),
        ..text_frame(id, &values.join("/"))
    }
}
