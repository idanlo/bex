//! From the file to the frames, and back into the file.

use std::{
    fs::{self, File, Metadata, OpenOptions},
    io::{self, Read, Seek, SeekFrom, Write},
    ops::Range,
    path::Path,
};

use bex_core::{
    backend::Sink,
    error::{Error, ErrorKind, Reason, Result},
    path::LocalPath,
};
use bex_platform::give_way::give_way;

use crate::{
    AudioInfo, Found, Tags, Version,
    audio::{self, part},
    convert, fields,
    frame::{self, Frame, HEADER, Header, as_synchsafe},
    refuse, v1,
};

/// Of a tag that is larger only the beginning is read, and it isn't written. Albums of pictures are far below it.
const LARGEST_READ: u64 = 64 << 20;

/// The largest picture that is written.
const LARGEST_PICTURE: usize = 16 << 20;

/// Room for the next changes behind the frames of a new tag.
const PADDING: usize = 2048;

/// With more than this behind the frames, as after a picture is removed, the file is written anew and gets smaller.
const TOO_MUCH_PADDING: usize = 64 << 10;

/// What a disk writes in one go: all of it or nothing.
const BLOCK: usize = 4096;

/// What there is before a change.
pub struct Before {
    header: Option<Header>,
    /// The tag with its header, as far as it was read.
    tag: Vec<u8>,
    /// Where the tag ends.
    end: u64,
    frames: Vec<Frame>,
    v1: Option<[u8; v1::LENGTH]>,
    audio: AudioInfo,
    file: u64,
}

impl Before {
    pub fn read<R: Read + Seek>(source: &mut R) -> Result<Self> {
        let file = source.seek(SeekFrom::End(0))?;
        let header = Header::parse(&part(source, 0..HEADER as u64)?);
        // The size in the file may be anything.
        let end = header.map_or(0, |header| header.length.min(file));
        let tag = part(source, 0..end.min(LARGEST_READ))?;
        let frames = match &header {
            Some(header) => frame::parse(header, tag.get(HEADER..).unwrap_or_default()),
            None => Vec::new(),
        };
        let from = file.saturating_sub(v1::LENGTH as u64 + 3).max(end);
        Ok(Self {
            v1: v1::find(&part(source, from..file)?).copied(),
            audio: audio::read(source, end, file)?,
            header,
            tag,
            end,
            frames,
            file,
        })
    }

    pub fn found(self) -> Found {
        let (tags, version) = self.tags();
        Found {
            tags,
            version,
            audio: self.audio,
        }
    }

    fn tags(&self) -> (Tags, Option<Version>) {
        let tags = fields::read(&self.frames);
        match (&self.v1, &self.header) {
            // A tag that only has, say, the name of the encoder in it doesn't hide the title at the end.
            (Some(old), _) if tags == Tags::default() => (v1::read(old), Some(Version::Id3v1)),
            (_, header) => (tags, header.map(|header| header.version)),
        }
    }
}

/// A tag with room behind it, so that it has `length` bytes. `None` if a tag can't be that long.
fn tag(version: Version, frames: &[u8], length: usize) -> Option<Vec<u8>> {
    let size = u32::try_from(length.checked_sub(HEADER)?).ok()?;
    if size >= 1 << 28 || frames.len() > size as usize {
        return None;
    }
    let mut tag = Vec::with_capacity(length);
    let major = if version == Version::V2_4 { 4 } else { 3 };
    tag.extend_from_slice(&[b'I', b'D', b'3', major, 0, 0]);
    tag.extend_from_slice(&as_synchsafe(size));
    tag.extend_from_slice(frames);
    tag.resize(length, 0);
    Some(tag)
}

/// From the first to the last byte that differs. Both have the same length.
fn changed(old: &[u8], new: &[u8]) -> Range<usize> {
    let differs = |(a, b): (&u8, &u8)| a != b;
    let first = old.iter().zip(new).position(differs);
    let last = old.iter().zip(new).rposition(differs);
    match (first, last) {
        (Some(first), Some(last)) => first..last + 1,
        _ => 0..0,
    }
}

pub fn write(path: &Path, tags: &Tags) -> Result<Tags> {
    // A link would be replaced by the new file, and the file it leads to would stay as it is.
    let real;
    let path = match fs::symlink_metadata(path)?.file_type().is_symlink() {
        true => {
            real = fs::canonicalize(path)?;
            &real
        }
        false => path,
    };
    let mut file = File::open(path)?;
    let about = file.metadata()?;
    if !about.is_file() {
        return Err(Error::unsupported());
    }
    if about.permissions().readonly() {
        return Err(Error::because(Reason::ReadOnly));
    }
    let picture = tags.picture.as_ref().map(|picture| &picture.data);
    let before = Before::read(&mut file)?;
    let mut frames = before.frames.clone();
    let has_same_picture = || fields::read(&before.frames).picture.map(|p| p.data);
    if picture.is_some_and(|new| new.len() > LARGEST_PICTURE)
        && has_same_picture().as_ref() != picture
    {
        return Err(refuse("the picture is larger than 16 MB"));
    }
    if before.end > LARGEST_READ {
        return Err(refuse("the tag is larger than 64 MB"));
    }
    if before.audio.length.is_none() {
        return Err(refuse("there is no MPEG audio in this file"));
    }
    fields::write(&mut frames, tags)?;
    let version = fields::version_for(tags);
    let tag_changes = match before.header {
        Some(header) => !header.is_plain(version) || frames != before.frames,
        None => !frames.is_empty(),
    };
    let mut bytes = Vec::new();
    let now = if tag_changes {
        convert::unite(&mut frames);
        match version {
            Version::V2_4 => bytes = convert::to_2_4(&frames),
            _ => {
                let frames = frames.iter().filter(|frame| !frame.only_newer);
                frames.for_each(|frame| frame.write(&mut bytes));
            }
        }
        // What was written is read, because the two versions don't separate names in the same way.
        fields::read(&frame::frames(version, &bytes, false, 0))
    } else {
        fields::read(&before.frames)
    };
    let new_v1 = before.v1.map(|_| v1::write(&now));
    let v1_changes = before.v1 != new_v1;
    if !tag_changes {
        if !v1_changes {
            return Ok(now);
        }
        bytes = before.tag.get(HEADER..).unwrap_or_default().to_vec();
    }

    // Everything within one block: that is there or it isn't, whatever happens.
    let old = &before.tag;
    let spare = old.len().checked_sub(HEADER + bytes.len());
    if !bytes.is_empty()
        && spare.is_some_and(|spare| spare <= TOO_MUCH_PADDING)
        && let Some(new) = tag(version, &bytes, old.len())
    {
        let changed = changed(old, &new);
        if changed.is_empty() || changed.start / BLOCK == (changed.end - 1) / BLOCK {
            drop(file);
            let v1 = new_v1.filter(|_| v1_changes);
            in_place(path, &about, changed.start as u64, &new[changed], v1)?;
            return Ok(now);
        }
    }

    // A tag has to have a frame, so without any there is none.
    let new = match bytes.is_empty() {
        true => Vec::new(),
        false => tag(version, &bytes, HEADER + bytes.len() + PADDING)
            .ok_or_else(|| refuse("a tag can't be larger than 256 MB"))?,
    };
    let sound = before.end..before.file - new_v1.map_or(0, |v1| v1.len() as u64);
    let size = new.len() as u64 + (before.file - before.end);
    // The folder alone decides who may put a new file in the place of this one, also for a file that nobody may write to.
    if let Err(error) = OpenOptions::new().write(true).open(path)
        && error.kind() == io::ErrorKind::PermissionDenied
    {
        return Err(error.into());
    }
    let to = LocalPath::from_path(&std::path::absolute(path)?).ok_or_else(Error::unsupported)?;
    let mut sink = bex_platform::rewrite(&to, size)?;
    sink.write_all(&new)?;
    let copied = copy(&mut file, &sound, &mut *sink)?;
    if let Some(v1) = new_v1 {
        sink.write_all(&v1)?;
    }
    // Somebody cut the file, or wrote into it, while it was copied.
    if copied != sound.end - sound.start || !is_as(&file.metadata()?, &about) {
        return Err(ErrorKind::Changed.into());
    }
    drop(file); // on a share it would be in the way of its own replacement
    sink.commit()?;
    Ok(now)
}

fn copy(from: &mut File, range: &Range<u64>, to: &mut dyn Sink) -> Result<u64> {
    from.seek(SeekFrom::Start(range.start))?;
    let mut left = range.end - range.start;
    // Large pieces: each is a trip to the server on a share.
    let mut buffer = vec![0; left.min(1 << 20) as usize];
    let mut copied = 0;
    while left > 0 {
        let wanted = left.min(buffer.len() as u64) as usize;
        let got = match from.read(&mut buffer[..wanted]) {
            Ok(0) => break,
            Ok(got) => got,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e.into()),
        };
        to.write_all(&buffer[..got])?;
        copied += got as u64;
        left -= got as u64;
    }
    Ok(copied)
}

fn is_as(now: &Metadata, before: &Metadata) -> bool {
    now.len() == before.len() && now.modified().ok() == before.modified().ok()
}

/// Opens a file so that nobody else changes it meanwhile.
fn open(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true).write(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt as _;
        const FILE_SHARE_READ: u32 = 1;
        options.share_mode(FILE_SHARE_READ);
    }
    options.open(path)
}

fn in_place(
    path: &Path,
    about: &Metadata,
    at: u64,
    new: &[u8],
    v1: Option<[u8; v1::LENGTH]>,
) -> Result<()> {
    let mut file = match open(path).map_err(Error::from) {
        // Perhaps it is one of our own previews that has it open.
        Err(e) if e.kind() == ErrorKind::InUse => give_way(|_| open(path))?,
        opened => opened?,
    };
    if !is_as(&file.metadata()?, about) {
        return Err(ErrorKind::Changed.into());
    }
    if !new.is_empty() {
        file.seek(SeekFrom::Start(at))?;
        file.write_all(new)?;
        // The tag at the front first: it is the one that everybody reads.
        file.sync_all()?;
    }
    if let Some(v1) = v1 {
        file.seek(SeekFrom::Start(about.len() - v1.len() as u64))?;
        file.write_all(&v1)?;
        file.sync_all()?;
    }
    Ok(())
}
