//! The tags of MP3 files: title, artist, album, picture and the rest.
//!
//! [`read`] takes ID3v2.2, 2.3 and 2.4, and ID3v1 where there is nothing better. [`write`] writes ID3v2.3, and 2.4 if
//! there is more than one album artist. Both block, so call them on a worker thread.
//!
//! # What is written
//!
//! ID3v2.3 or 2.4 without unsynchronisation, extended header or footer. Text is one byte a letter where all of it
//! is ASCII, else UTF-16 with a byte order mark. Accented letters would fit in Latin-1 too, but some programs
//! read that as the PC's own code page, where "é" is a Hebrew letter in Israel. 2.4 also has UTF-8, but Windows shows
//! no comment that is written in it (11 24H2), and everybody who reads 2.4 reads UTF-16.
//!
//! # Several artists
//!
//! | | 2.3 (and 2.2) | 2.4 |
//! | --- | --- | --- |
//! | `TPE1` is written | joined with "/", as its standard says | with a zero between two names |
//! | `TPE2` is written | one name only | with a zero between two names |
//! | `TPE1` is read | split at zeros if it has any, which Mp3tag writes, else at "/" | split at zeros |
//! | `TPE2` is read | split at zeros | split at zeros |
//!
//! A frame that is there twice gives the names of both. 2.3 has no way to write two album artists that other programs
//! read as two, and that is why such a file becomes 2.4, also if nothing else is changed in it. With one album artist
//! it becomes 2.3 again. In 2.3 nobody can tell "AC/DC" from two artists.
//!
//! # What happens to everything else in a tag
//!
//! When 2.3 is written:
//!
//! | The file was | What | Becomes |
//! | --- | --- | --- |
//! | 2.3 | every frame that isn't edited, also unknown, compressed and encrypted ones | the same bytes, in the same order |
//! | any | `TDAT` and `TIME`, when the year is changed | gone: they are the day and the minute of the old year |
//! | 2.3 | unsynchronisation, extended header | gone: the frames are written plainly |
//! | 2.2 | the frames of the standard, and those iTunes adds | the same frame under its name in 2.3 |
//! | 2.2 | `CRM` (encrypted), `LNK` (names frames of 2.2), names nobody knows | dropped |
//! | 2.4 | text in UTF-8 or UTF-16BE | ASCII, or UTF-16 with a mark |
//! | 2.4 | several values in one text | joined with "/", as 2.3 does |
//! | 2.4 | `TDRC` | `TYER`, and `TDAT` and `TIME` if it says the day and the minute. Seconds are dropped |
//! | 2.4 | `TDOR` | `TORY`, the year only |
//! | 2.4 | `TIPL`, `TMCL` | one `IPLS` |
//! | 2.4 | `CHAP`, `CTOC` | the same, with the frames inside converted too |
//! | 2.4 | `TSOA`, `TSOP`, `TSOT`, `TSO2`, `TSOC` and other names 2.3 doesn't have | the same: iTunes and others write them in 2.3 |
//! | 2.4 | `ASPI`, `EQU2`, `RVA2`, `SEEK`, `SIGN`, `TDEN`, `TDRL`, `TDTG`, `TMOO`, `TPRO`, `TSST` | dropped: 2.3 has nothing that says the same |
//! | 2.4 | encrypted frames | dropped: what is in them can't be converted |
//! | any | a text frame that is there twice, when anything is changed | one: with all the values of `TPE1`, `TPE2`, `TCOM`, `TEXT`, `TOLY`, `TOPE` and `TCON`, else the first text |
//! | any | what follows a damaged frame | dropped: nobody can tell where the next one begins |
//!
//! When 2.4 is written:
//!
//! | The file was | What | Becomes |
//! | --- | --- | --- |
//! | 2.4 | every frame that isn't edited, also those that 2.3 doesn't have and encrypted ones | the same bytes, in the same order |
//! | 2.4 | unsynchronisation, sizes as iTunes wrote them | gone: the frames are written plainly |
//! | 2.4 | `TYER`, `TORY`, `IPLS`, which it shouldn't have | as from 2.3 |
//! | 2.3, 2.2 | `TYER`, `TDAT`, `TIME` | one `TDRC`. The day without a year, and the minute without a day, are dropped |
//! | 2.3, 2.2 | `TORY` | `TDOR` |
//! | 2.3, 2.2 | `IPLS` | `TIPL`, also the musicians, whom nobody can tell from the others |
//! | 2.3, 2.2 | `TCOM`, `TEXT`, `TOLY`, `TOPE` with "/" | several values: 2.3 says that "/" separates them |
//! | 2.3, 2.2 | `TCON` with "(17)(18)" or "/" | several values, by name |
//! | 2.3, 2.2 | `CHAP`, `CTOC` | the same, with the frames inside converted too |
//! | 2.3, 2.2 | compressed frames | the same, not compressed |
//! | 2.3, 2.2 | `EQUA`, `RVAD`, `TRDA`, `TSIZ` | dropped: 2.4 has nothing that says the same |
//! | 2.3, 2.2 | everything else, also unknown and encrypted frames | the same content, with the sizes and flags of 2.4 |
//!
//! Who goes from 2.4 to 2.3 and back loses what the first table drops.
//!
//! A second ID3v2 tag behind the first one and a 2.4 tag at the end of a file are neither read nor changed. ID3v1 at the
//! end is brought up to date; texts Latin-1 has no letters for are left out there. APEv2 and Lyrics3 stay as they are.
//!
//! # How it is saved
//!
//! In place where a power cut can't leave half of it: when everything that changes in the tag is within one block of
//! 4 KB, which a disk writes in one go. (ID3v1 at the end is a second step: a cut in between leaves it with the old
//! values, and the tag at the front is the one that counts.) Otherwise a new file takes the place of the old one, see
//! [`bex_platform::rewrite`].
//!
//! # Pictures
//!
//! They are kept as they are. A tag is read whole whenever a program shows the title, so 300 to 500 KB (about 1000 by
//! 1000 pixels) is plenty, and above 2 MB a warning is in order. More than 16 MB is refused.

#![warn(missing_docs)]

use std::{
    fs::File,
    io::{Read, Seek},
    ops::Range,
    path::Path,
    sync::Arc,
    time::Duration,
};

mod audio;
mod convert;
mod fields;
mod frame;
mod genre;
mod save;
#[cfg(test)]
mod tests;
mod text;
mod v1;

pub use bex_core::error::{Error, ErrorKind, Reason, Result};

/// What a file says about itself. `None` is a field that isn't there.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Tags {
    /// `TIT2`
    pub title: Option<String>,
    /// `TPE1`, the main artist first. Spaces around a name, empty names and a name that was there already are left out,
    /// when it is read and when it is written.
    pub artists: Vec<String>,
    /// `TALB`
    pub album: Option<String>,
    /// `TPE2`, in the same way. With more than one the file is written as ID3v2.4.
    pub album_artists: Vec<String>,
    /// `TRCK`, the 3 of "3/12"
    pub track: Option<u32>,
    /// `TRCK`, the 12 of "3/12". Written only together with a track.
    pub track_total: Option<u32>,
    /// `TPOS`, the 1 of "1/2"
    pub disc: Option<u32>,
    /// `TPOS`, the 2 of "1/2". Written only together with a disc.
    pub disc_total: Option<u32>,
    /// `TYER`, or the year of 2.4's `TDRC`. ID3v2.3 has room for four digits, so [`write`] refuses anything else.
    pub year: Option<String>,
    /// `TCON`, as a name: "(17)" and "17" are read as "Rock".
    pub genre: Option<String>,
    /// `TCOM`
    pub composer: Option<String>,
    /// `COMM`, the one without a description
    pub comment: Option<String>,
    /// `USLT`
    pub lyrics: Option<String>,
    /// `APIC`: the front cover, else the first one there is
    pub picture: Option<Picture>,
}

/// A picture in a tag, as its file has it: never decoded and never encoded again.
#[derive(Clone, PartialEq, Eq)]
pub struct Picture {
    /// `image/jpeg` or `image/png`, from the bytes. A file may also have others, with the type that it names.
    pub mime: String,
    /// The bytes of the picture file.
    pub data: Arc<[u8]>,
}

impl std::fmt::Debug for Picture {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Picture({}, {} bytes)", self.mime, self.data.len())
    }
}

impl Picture {
    /// A picture to put into a tag. `None` if it is neither a JPEG nor a PNG, whatever its file is called.
    pub fn new(data: impl Into<Arc<[u8]>>) -> Option<Self> {
        let data = data.into();
        let mime = fields::mime_of(&data)?.to_owned();
        Some(Self { mime, data })
    }
}

/// Where the tags of a file came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Version {
    /// The 128 bytes at the end of a file.
    Id3v1,
    /// ID3v2.2
    V2_2,
    /// ID3v2.3, what [`write`] usually writes
    V2_3,
    /// ID3v2.4, what [`write`] writes for several album artists
    V2_4,
}

/// What the first frame of the sound says. Everything is `None` if no MPEG audio was found.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AudioInfo {
    /// How long it plays. Exact if the encoder wrote it down (Xing, Info, VBRI), else worked out from the bit rate.
    pub length: Option<Duration>,
    /// Bits per second, the average if it varies.
    pub bit_rate: Option<u32>,
    /// Samples per second.
    pub sample_rate: Option<u32>,
    /// 1 or 2.
    pub channels: Option<u8>,
    /// Where the sound is in the file, without the tags around it.
    pub bytes: Range<u64>,
}

/// What [`read`] found.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Found {
    /// The fields. All empty for a file without a tag.
    pub tags: Tags,
    /// `None` for a file without a tag.
    pub version: Option<Version>,
    /// Length and bit rate.
    pub audio: AudioInfo,
}

/// Reads the tags of a file. Reads the tag and a few KB of the sound, however long the file is.
///
/// A damaged tag gives what could be read of it. An error means that the file itself could not be read.
pub fn read(path: &Path) -> Result<Found> {
    read_from(&mut File::open(path)?)
}

/// [`read`], from anything that can seek.
pub fn read_from<R: Read + Seek>(source: &mut R) -> Result<Found> {
    Ok(save::Before::read(source)?.found())
}

/// Writes the tags of a file, as ID3v2.3, or as ID3v2.4 if there are several album artists. Fields that are as [`read`] gives them keep their exact bytes, `None` removes
/// a field, and everything that [`Tags`] has no field for stays. The sound is never touched.
///
/// Gives what [`read`] would find now. That can differ from `tags`: in 2.3 the artist "AC/DC" is two.
///
/// After an error the file is as it was. What the screen can tell apart:
///
/// | Error | Means |
/// | --- | --- |
/// | [`Reason::ReadOnly`] | the file is marked read-only |
/// | [`ErrorKind::AccessDenied`] | no permission |
/// | [`ErrorKind::InUse`] | another program has it open |
/// | [`ErrorKind::Offline`] | the share or the drive went away |
/// | [`ErrorKind::NotFound`] | the file is gone |
/// | [`ErrorKind::NoSpace`] | the disk is full |
/// | [`ErrorKind::Changed`] | somebody else wrote to it meanwhile |
/// | [`ErrorKind::Unsupported`] | it isn't an MP3, the picture is neither JPEG nor PNG or larger than 16 MB, or the year isn't four digits |
pub fn write(path: &Path, tags: &Tags) -> Result<Tags> {
    save::write(path, tags)
}

/// An error about what was asked for, and not about the file or the disk.
fn refuse(why: &str) -> Error {
    Error::unsupported().with_text(why)
}
