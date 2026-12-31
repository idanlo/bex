//! The tags of MP3 files: title, artist, album, picture and the rest.
//!
//! [`read`] takes ID3v2.2, 2.3 and 2.4, and ID3v1 where there is nothing better. [`write`] always writes ID3v2.3.
//! Both block, so call them on a worker thread.

#![warn(missing_docs)]

use std::{
    io::{Read, Seek},
    ops::Range,
    path::Path,
    sync::Arc,
    time::Duration,
};

pub use bex_core::error::{Error, ErrorKind, Reason, Result};

/// What a file says about itself. `None` is a field that isn't there.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Tags {
    /// `TIT2`
    pub title: Option<String>,
    /// `TPE1`
    pub artist: Option<String>,
    /// `TALB`
    pub album: Option<String>,
    /// `TPE2`
    pub album_artist: Option<String>,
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
    pub fn new(_data: impl Into<Arc<[u8]>>) -> Option<Self> {
        None // not built yet
    }
}

/// Where the tags of a file came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Version {
    /// The 128 bytes at the end of a file.
    Id3v1,
    /// ID3v2.2
    V2_2,
    /// ID3v2.3, what [`write`] writes
    V2_3,
    /// ID3v2.4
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
pub fn read(_path: &Path) -> Result<Found> {
    Err(Error::unsupported()) // not built yet
}

/// [`read`], from anything that can seek.
pub fn read_from<R: Read + Seek>(_source: &mut R) -> Result<Found> {
    Err(Error::unsupported()) // not built yet
}

/// Writes the tags of a file, as ID3v2.3. Fields that are as [`read`] gives them keep their exact bytes, `None` removes
/// a field, and everything that [`Tags`] has no field for stays. The sound is never touched.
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
/// | [`ErrorKind::Unsupported`] | it isn't an MP3, the picture is neither JPEG nor PNG, or the year isn't four digits |
pub fn write(_path: &Path, _tags: &Tags) -> Result<()> {
    Err(Error::unsupported()) // not built yet
}
