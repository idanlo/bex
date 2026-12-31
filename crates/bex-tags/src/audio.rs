//! What the first frame of the sound tells about it.

use std::{
    io::{Read, Seek, SeekFrom},
    ops::Range,
    time::Duration,
};

use bex_core::error::Result;

use crate::{
    AudioInfo,
    frame::{HEADER, Header},
    v1,
};

/// The sound starts right after the tag, or after some zeros that somebody forgot there.
const FIRST_LOOK: u64 = 16 << 10;
const LAST_LOOK: u64 = 1 << 20;

/// So much of the end of a file is read to find what comes after the sound.
const TAIL: u64 = 512;

/// The header of an MPEG frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Mpeg {
    /// MPEG 1, and not 2 or 2.5.
    is_1: bool,
    layer: u8,
    bit_rate: u32,
    sample_rate: u32,
    channels: u8,
    padding: u32,
}

impl Mpeg {
    fn parse(data: &[u8]) -> Option<Self> {
        let &[0xFF, b, c, d] = data.first_chunk::<4>()? else {
            return None;
        };
        let version = b >> 3 & 3;
        let layer = 4 - (b >> 1 & 3);
        let (rate, frequency) = (c >> 4, c >> 2 & 3);
        // 15 and 3 are not used by anybody, and so are version 1 and layer 4. A rate of 0 says nothing about lengths.
        if b & 0xE0 != 0xE0
            || version == 1
            || layer == 4
            || matches!(rate, 0 | 15)
            || frequency == 3
        {
            return None;
        }
        let is_1 = version == 3;
        const RATES: [[u16; 14]; 5] = [
            [
                32, 64, 96, 128, 160, 192, 224, 256, 288, 320, 352, 384, 416, 448,
            ],
            [
                32, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320, 384,
            ],
            [
                32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320,
            ],
            [
                32, 48, 56, 64, 80, 96, 112, 128, 144, 160, 176, 192, 224, 256,
            ],
            [8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160],
        ];
        let table = match (is_1, layer) {
            (true, _) => layer as usize - 1,
            (false, 1) => 3,
            (false, _) => 4,
        };
        let base = [44_100, 48_000, 32_000][frequency as usize];
        Some(Self {
            is_1,
            layer,
            bit_rate: RATES[table][rate as usize - 1] as u32 * 1000,
            sample_rate: match version {
                3 => base,
                2 => base / 2,
                _ => base / 4,
            },
            channels: if d >> 6 == 3 { 1 } else { 2 },
            padding: (c >> 1 & 1) as u32,
        })
    }

    fn samples(&self) -> u32 {
        match (self.layer, self.is_1) {
            (1, _) => 384,
            (3, false) => 576,
            _ => 1152,
        }
    }

    fn length(&self) -> usize {
        let slot = if self.layer == 1 { 4 } else { 1 };
        let slots = self.samples() / 8 / slot * self.bit_rate / self.sample_rate;
        ((slots + self.padding) * slot) as usize
    }

    fn goes_with(&self, other: &Self) -> bool {
        (self.is_1, self.layer, self.sample_rate) == (other.is_1, other.layer, other.sample_rate)
    }

    /// How many frames there are and how many bytes they have, where the encoder has written it into the first one.
    fn counted(&self, frame: &[u8]) -> Option<(u32, Option<u32>)> {
        let number = |at: usize| Some(u32::from_be_bytes(*frame.get(at..)?.first_chunk()?));
        let side = match (self.is_1, self.channels) {
            (true, 1) | (false, 2) => 17,
            (true, _) => 32,
            (false, _) => 9,
        };
        let at = 4 + side;
        if matches!(frame.get(at..at + 4), Some(b"Xing" | b"Info")) {
            let flags = number(at + 4)?;
            let frames = number(at + 8).filter(|_| flags & 1 != 0)?;
            return Some((frames, number(at + 12).filter(|_| flags & 2 != 0)));
        }
        if frame.get(36..40) == Some(b"VBRI") {
            return Some((number(50)?, number(46)));
        }
        None
    }
}

/// Finds the first frame in `data`. `is_all` says that the sound ends with it.
fn first_frame(data: &[u8], is_all: bool) -> Option<(usize, Mpeg)> {
    let mut at = 0;
    while let Some(next) = data.get(at..)?.iter().position(|byte| *byte == 0xFF) {
        at += next;
        if let Some(mpeg) = Mpeg::parse(&data[at..]) {
            let end = at + mpeg.length();
            // Two bytes look like a frame every now and then. Another one behind it doesn't.
            let is_followed = match data.get(end..).and_then(Mpeg::parse) {
                Some(next) => mpeg.goes_with(&next),
                None => is_all && end == data.len(),
            };
            if is_followed {
                return Some((at, mpeg));
            }
        }
        at += 1;
    }
    None
}

/// `start` is where the tag ends.
pub fn read<R: Read + Seek>(source: &mut R, mut start: u64, file: u64) -> Result<AudioInfo> {
    // Some programs have put a second tag behind the first one.
    for _ in 0..8 {
        let Some(tag) = Header::parse(&part(source, start..start + HEADER as u64)?) else {
            break;
        };
        start = start.saturating_add(tag.length).min(file);
    }
    let end = end(source, start, file)?;
    let mut info = AudioInfo {
        bytes: start..end,
        ..AudioInfo::default()
    };
    let mut found = None;
    for look in [FIRST_LOOK, LAST_LOOK] {
        let length = look.min(end - start);
        let data = part(source, start..start + length)?;
        if let Some((at, mpeg)) = first_frame(&data, length == end - start) {
            found = Some((at, mpeg, mpeg.counted(&data[at..])));
            break;
        }
        if length < look {
            break;
        }
    }
    let Some((at, mpeg, counted)) = found else {
        return Ok(info);
    };
    info.bytes = start + at as u64..end;
    info.sample_rate = Some(mpeg.sample_rate);
    info.channels = Some(mpeg.channels);
    let there = end - info.bytes.start;
    let nanos = match counted.filter(|(frames, _)| *frames > 0) {
        Some((frames, bytes)) => {
            let nanos =
                frames as u128 * mpeg.samples() as u128 * 1_000_000_000 / mpeg.sample_rate as u128;
            let bytes = bytes.map_or(there, u64::from).min(there);
            let rate = (bytes as u128 * 8_000_000_000).checked_div(nanos);
            info.bit_rate = rate.and_then(|rate| u32::try_from(rate).ok());
            nanos
        }
        None => {
            info.bit_rate = Some(mpeg.bit_rate);
            there as u128 * 8_000_000_000 / mpeg.bit_rate as u128
        }
    };
    info.length = u64::try_from(nanos).ok().map(Duration::from_nanos);
    Ok(info)
}

/// Where the sound ends: before ID3v1, Lyrics3 and APEv2, in whatever order they are there.
fn end<R: Read + Seek>(source: &mut R, start: u64, file: u64) -> Result<u64> {
    let mut end = file;
    let tail = |source: &mut R, end: u64| {
        let from = end.saturating_sub(TAIL).max(start);
        part(source, from..end)
    };
    let data = tail(source, end)?;
    if v1::find(&data).is_some() {
        end -= v1::LENGTH as u64;
    }
    for _ in 0..4 {
        let data = tail(source, end)?;
        let Some(length) = ape(&data).or_else(|| lyrics3(&data)) else {
            break;
        };
        if length > end - start {
            break;
        }
        end -= length;
    }
    Ok(end)
}

fn ape(data: &[u8]) -> Option<u64> {
    let footer = data.last_chunk::<32>()?;
    if !footer.starts_with(b"APETAGEX") {
        return None;
    }
    let number = |at: usize| {
        u32::from_le_bytes([footer[at], footer[at + 1], footer[at + 2], footer[at + 3]]) as u64
    };
    let header = if number(20) & 1 << 31 != 0 { 32 } else { 0 };
    Some(number(12).max(32) + header)
}

fn lyrics3(data: &[u8]) -> Option<u64> {
    let size = data.strip_suffix(b"LYRICS200")?.last_chunk::<6>()?;
    let size: u64 = std::str::from_utf8(size).ok()?.parse().ok()?;
    Some(size + 6 + 9)
}

/// Reads a part of a file, or what there is of it.
pub fn part<R: Read + Seek>(source: &mut R, range: Range<u64>) -> std::io::Result<Vec<u8>> {
    source.seek(SeekFrom::Start(range.start))?;
    let mut data = Vec::new();
    source
        .take(range.end.saturating_sub(range.start))
        .read_to_end(&mut data)?;
    Ok(data)
}
