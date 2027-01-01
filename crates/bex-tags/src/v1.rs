//! ID3v1: 128 bytes at the end of a file, with room for 30 letters in each field.

use crate::{Tags, genre, text};

pub const LENGTH: usize = 128;

/// The end of a file, if it has such a tag.
pub fn find(tail: &[u8]) -> Option<&[u8; LENGTH]> {
    let tag = tail.last_chunk::<LENGTH>()?;
    let before = &tail[..tail.len() - LENGTH];
    // An APEv2 tag of just the right length has these letters there as well: "APETAGEX".
    let is_ape = before.ends_with(b"APE") && tag.starts_with(b"TAGEX");
    (tag.starts_with(b"TAG") && !is_ape).then_some(tag)
}

pub fn read(tag: &[u8; LENGTH]) -> Tags {
    let field = |from: usize, length: usize| {
        let value = text::latin1(text::split_at_zero(&tag[from..from + length]).0);
        let value = value.trim_end();
        (!value.is_empty()).then(|| value.to_owned())
    };
    let track = (tag[125] == 0 && tag[126] != 0).then_some(tag[126] as u32);
    Tags {
        title: field(3, 30),
        artists: field(33, 30).map_or_else(Vec::new, |text| text::names(&text, true)),
        album: field(63, 30),
        year: field(93, 4),
        comment: field(97, if track.is_some() { 28 } else { 30 }),
        track,
        genre: genre::from_number(tag[127]).map(str::to_owned),
        ..Tags::default()
    }
}

/// A text that Latin-1 has no letters for is left out: programs that read both tags then take the better one, and the
/// others show nothing instead of question marks.
pub fn write(tags: &Tags) -> [u8; LENGTH] {
    let mut tag = [0; LENGTH];
    tag[..3].copy_from_slice(b"TAG");
    let mut field = |from: usize, length: usize, value: &Option<String>| {
        let value = value.as_deref().unwrap_or_default();
        let bytes: Option<Vec<u8>> = value.chars().map(|c| u8::try_from(c).ok()).collect();
        for (to, byte) in tag[from..from + length]
            .iter_mut()
            .zip(bytes.unwrap_or_default())
        {
            *to = byte;
        }
    };
    let track = tags.track.and_then(|track| u8::try_from(track).ok());
    let track = track.filter(|track| *track != 0);
    field(3, 30, &tags.title);
    field(33, 30, &Some(tags.artists.join("/")));
    field(63, 30, &tags.album);
    field(93, 4, &tags.year);
    field(97, if track.is_some() { 28 } else { 30 }, &tags.comment);
    if let Some(track) = track {
        tag[126] = track;
    }
    tag[127] = tags.genre.as_deref().map_or(255, genre::number);
    tag
}
