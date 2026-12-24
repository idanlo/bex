//! An archive that has been opened: what is in it, and how to get at a single file.

use std::{
    io::{self, Read},
    ops::Range,
    sync::Arc,
};

use bex_core::{
    error::{Error, Result},
    job::Cancel,
};
use bex_platform::Secret;

use crate::{
    contents::Contents,
    error::{bad_password, damaged, from_decoder},
    format::{self, Codec, Format},
    names::{Encoding, Separators},
    out::{SMALL, read_small},
    pipe,
    sevenz::{self, Blocks, NO_BLOCK, NO_CRC},
    source::{Cancellable, Section, Source, Spool, cut},
    tar::{self, SPARSE},
    tree::{Item, Stamp, Tree, What},
    zip::{self, ENCRYPTED},
};

/// How files are got out of an archive.
pub(crate) enum Access {
    /// Anywhere in the file.
    Zip,
    /// Anywhere in the file, or in its unpacked copy.
    Tar,
    /// Block by block.
    SevenZ(Box<Blocks>),
    /// Only from start to end. The list of files is empty until somebody has done that.
    PackedTar(Codec),
    /// The whole file is one.
    Single(Codec),
}

/// What was learned by opening an archive. Kept while it is browsed; the file itself is not kept open, because on
/// Windows nobody could rename a folder above it or eject its disk then.
pub(crate) struct Index {
    pub format: Format,
    /// The size of the archive file.
    pub packed: u64,
    pub contents: Contents,
    pub access: Access,
    /// The unpacked copy of a packed tar. The items' positions are in this one if it is there.
    pub unpacked: Option<Arc<dyn Source>>,
}

/// An index together with the open file.
#[derive(Clone)]
pub(crate) struct Opened {
    /// What the items' positions refer to: the archive file, or the unpacked copy.
    pub source: Arc<dyn Source>,
    pub index: Arc<Index>,
}

/// Opens an archive and reads its list of files. Quick for everything but a tar that isn't packed, where it means
/// jumping from file to file. For a packed one see [`Opened::unpack_tar`].
pub(crate) fn open(
    source: Arc<dyn Source>,
    name: &str,
    password: Option<&Secret>,
    encoding: Option<Encoding>,
    cancel: &Cancel,
) -> Result<Opened> {
    let format = format::detect(&Section::all(source.clone()), name)?;
    let (contents, access) = match format {
        Format::Zip => (zip::read(&*source, encoding, cancel)?, Access::Zip),
        Format::SevenZ => {
            let (contents, blocks) = sevenz::read(&source, password)?;
            (contents, Access::SevenZ(Box::new(blocks)))
        }
        Format::Tar(None) => (tar::read(&source, encoding, cancel)?, Access::Tar),
        Format::Tar(Some(codec)) => (tar::contents(), Access::PackedTar(codec)),
        Format::Single(codec) => (single(&*source, name, codec), Access::Single(codec)),
    };
    let index = Index {
        format,
        packed: source.len(),
        contents,
        access,
        unpacked: None,
    };
    Ok(Opened::new(source, Arc::new(index)))
}

/// The one file in `data.json.gz` is `data.json`.
fn single(source: &dyn Source, name: &str, codec: Codec) -> Contents {
    let mut contents = Contents::new(Tree::new(Separators::Slash));
    // Gzip ends with the size, if it is less than 4 GB and in one stream. Good enough to show, not to rely on.
    let mut end = [0; 4];
    let size = match codec {
        Codec::Gzip if source.len() >= 18 => source
            .read_at(source.len() - 4, &mut end)
            .map_or(0, |_| u32::from_le_bytes(end).into()),
        _ => 0,
    };
    let item = Item {
        size,
        packed: source.len(),
        stamp: Stamp::Unknown,
        ..Item::default()
    };
    contents.add(format::stem(name, Format::Single(codec)), false, item);
    contents.tree.finish();
    contents
}

impl Opened {
    /// Puts an index back together with its archive file.
    pub fn new(file: Arc<dyn Source>, index: Arc<Index>) -> Self {
        Self {
            source: index.unpacked.clone().unwrap_or(file),
            index,
        }
    }

    /// Lists a packed tar by unpacking all of it, and keeps what was unpacked so that its files can be read
    /// afterwards. If it is larger than `most`, only the list is made. Other archives come back as they are.
    ///
    /// It isn't kept either if it is suspiciously large for its archive: nobody should lose gigabytes of disk space by
    /// looking into a download.
    ///
    /// `progress` is called for every file with what is known so far, which is how a list can grow on the screen.
    pub fn unpack_tar(
        self,
        encoding: Option<Encoding>,
        most: impl FnOnce() -> u64,
        cancel: &Cancel,
        progress: &mut dyn FnMut(&Contents),
    ) -> Result<Self> {
        let Access::PackedTar(codec) = self.index.access else {
            return Ok(self);
        };
        let section = Section::all(self.source.clone());
        let mut tee = Tee {
            inner: format::decoder(codec, section, threads())?,
            copy: Some(Spool::default()),
            most: most().min(suspicious(self.index.packed)),
        };
        let mut contents = tar::contents();
        tar::stream(
            &mut tee,
            encoding,
            &mut contents,
            cancel,
            &mut |contents, _, _| {
                progress(contents);
                Ok(())
            },
        )?;
        let unpacked = tee.copy.map(Spool::finish).transpose()?;
        let index = Index {
            format: self.index.format,
            packed: self.index.packed,
            contents,
            access: match unpacked {
                Some(_) => Access::Tar,
                None => Access::PackedTar(codec),
            },
            unpacked,
        };
        Ok(Self::new(self.source, Arc::new(index)))
    }

    pub fn tree(&self) -> &Tree {
        &self.index.contents.tree
    }

    /// What is wrong with a file whose sizes can't be true. Found without reading it, so that it doesn't count when
    /// somebody adds up how much will be unpacked.
    pub fn damage(&self, item: &Item) -> Option<Error> {
        match self.index.access {
            Access::Zip => zip::damage(item, self.source.len()),
            Access::Tar if item.flags & SPARSE == 0 => {
                let end = item.at.checked_add(item.size);
                let there = end.is_some_and(|end| end <= self.source.len());
                (!there).then(|| damaged("it ends too early"))
            }
            _ => None,
        }
    }

    /// Calls `f` with the unpacked contents of one file. Kind `Auth` if the password is missing or wrong.
    ///
    /// In a 7z this unpacks everything before it in the same block, and in a packed tar everything before it.
    pub fn with_reader(
        &self,
        id: u32,
        password: Option<&Secret>,
        cancel: &Cancel,
        f: &mut dyn FnMut(&mut dyn Read) -> Result<()>,
    ) -> Result<()> {
        let item = &self.tree().items[id as usize];
        if item.what == What::Link {
            return Err(Error::unsupported().with_text("link"));
        }
        if let Some(damage) = self.damage(item) {
            return Err(damage);
        }
        match &self.index.access {
            Access::Zip => zip::with_reader(&self.source, item, password, f),
            Access::Tar if item.flags & SPARSE != 0 => tar::sparse(&self.source, item, f),
            Access::Tar => f(&mut Section::new(self.source.clone(), item.at, item.size)),
            Access::SevenZ(_) if item.record == NO_BLOCK => f(&mut io::empty()),
            Access::SevenZ(blocks) => {
                if item.flags & ENCRYPTED != 0 && password.is_none() {
                    return Err(bad_password(false));
                }
                let mut found = Err(damaged("it is not where the list of files says"));
                blocks.each(
                    item.record as usize,
                    &self.source,
                    password,
                    threads(),
                    &mut |file, reader| {
                        cancel.check()?;
                        if file == id {
                            found = f(&mut Crc::new(reader, item));
                            return Ok(false);
                        }
                        let mut skipped = Cancellable {
                            inner: reader,
                            cancel: cancel.clone(),
                        };
                        io::copy(&mut skipped, &mut io::sink()).map_err(from_decoder)?;
                        Ok(true)
                    },
                )?;
                found
            }
            Access::PackedTar(codec) => {
                let decoder =
                    format::decoder(*codec, Section::all(self.source.clone()), threads())?;
                let wanted = match item.what {
                    What::HardLink(id) => id,
                    _ => id,
                };
                let mut found = false;
                let mut contents = tar::contents();
                let encoding = self.index.contents.encoding;
                let done = tar::stream(
                    decoder,
                    encoding,
                    &mut contents,
                    cancel,
                    &mut |_, file, reader| {
                        if file == wanted {
                            found = true;
                            f(reader)?;
                            return Err(Error::cancelled()); // enough
                        }
                        Ok(())
                    },
                );
                match done {
                    Err(e) if found && e.is_cancelled() && !cancel.is_cancelled() => Ok(()),
                    Err(e) => Err(e),
                    Ok(()) => Err(damaged("the archive ends before it")),
                }
            }
            Access::Single(codec) => f(&mut *format::decoder(
                *codec,
                Section::all(self.source.clone()),
                threads(),
            )?),
        }
    }

    /// Opens one file for reading, or a part of it. A missing or wrong password is an error here, as far as it can be
    /// told from the first megabyte, and otherwise at the end.
    pub fn open_read(
        &self,
        id: u32,
        range: Option<Range<u64>>,
        password: Option<&Secret>,
    ) -> Result<Box<dyn Read + Send>> {
        let item = &self.tree().items[id as usize];
        if let Some(damage) = self.damage(item) {
            return Err(damage);
        }
        match &self.index.access {
            Access::Zip if item.what != What::Link => {
                if zip::is_plain(item) && item.method == zip::STORED && range.is_some() {
                    return Ok(Box::new(zip::packed(&self.source, item)?.part(range)));
                }
                if let Some(reader) = zip::reader(&self.source, item)? {
                    return cut(reader, range);
                }
            }
            Access::Tar if item.what != What::Link && item.flags & SPARSE == 0 => {
                let whole = Section::new(self.source.clone(), item.at, item.size);
                return Ok(Box::new(whole.part(range)));
            }
            Access::Single(codec) => {
                let section = Section::all(self.source.clone());
                return cut(format::decoder(*codec, section, threads())?, range);
            }
            _ => {}
        }
        let (opened, password) = (self.clone(), password.cloned());
        pipe::start(range, move |cancel, each| {
            opened.with_reader(id, password.as_ref(), cancel, each)
        })
    }

    /// Whether a password opens the files, by unpacking the smallest encrypted one. `Err` with kind `Auth` if not.
    ///
    /// The old encryption of zip accepts one wrong password in 256 at first sight, so only the contents tell.
    pub fn check_password(&self, password: Option<&Secret>, cancel: &Cancel) -> Result<()> {
        let items = self.tree().items.iter().zip(0..);
        let smallest = items
            .filter(|(item, _)| item.flags & ENCRYPTED != 0 && (item.packed > 0 || item.size > 0))
            .filter(|(item, _)| self.damage(item).is_none())
            .min_by_key(|(item, id)| match self.index.access {
                // What comes before it in the block has to be unpacked as well.
                Access::SevenZ(_) => u64::from(*id),
                _ => item.size.max(item.packed),
            });
        let Some((item, id)) = smallest else {
            return Ok(());
        };
        let tested = self.with_reader(id, password, cancel, &mut |reader| {
            if item.size <= SMALL {
                read_small(reader, item.size, &mut Vec::new())
            } else {
                let mut start = reader.take(SMALL);
                io::copy(&mut start, &mut io::sink()).map_err(from_decoder)?;
                Ok(())
            }
        });
        match tested {
            Err(e)
                if crate::error::is_damaged(&e)
                    && matches!(self.index.access, Access::SevenZ(_)) =>
            {
                Err(bad_password(password.is_some()))
            }
            // A damaged file, with a password that got this far.
            Err(e) if crate::error::is_damaged(&e) => Ok(()),
            other => other,
        }
    }
}

/// Unpacking to more than this, and to more than so many times the size of the archive, is worth a question.
const LARGE: u64 = 1_000_000_000;
const LARGE_RATIO: u64 = 200;

/// From how many bytes on it is suspicious that an archive of a size unpacks to so many: a log file does that, and an
/// archive that is made to fill the disk.
pub(crate) fn suspicious(packed: u64) -> u64 {
    packed.saturating_mul(LARGE_RATIO).max(LARGE)
}

/// Threads for decoders that can use more than one.
fn threads() -> usize {
    std::thread::available_parallelism().map_or(2, |n| n.get().min(8))
}

/// Checks the checksum of a file from a 7z.
pub(crate) struct Crc<R> {
    inner: R,
    hasher: crc32fast::Hasher,
    expected: Option<u32>,
}

impl<R: Read> Crc<R> {
    pub fn new(inner: R, item: &Item) -> Self {
        Self {
            inner,
            hasher: crc32fast::Hasher::new(),
            expected: (item.flags & NO_CRC == 0).then_some(item.crc),
        }
    }
}

impl<R: Read> Read for Crc<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(buf)?;
        self.hasher.update(&buf[..n]);
        let wrong = |crc| crc != self.hasher.clone().finalize();
        if n == 0 && !buf.is_empty() && self.expected.is_some_and(wrong) {
            return Err(io::Error::other(damaged("its checksum is wrong")));
        }
        Ok(n)
    }
}

/// Copies what is read from a stream, up to a limit. Then there is no copy at all.
struct Tee {
    inner: Box<dyn Read + Send>,
    copy: Option<Spool>,
    most: u64,
}

impl Read for Tee {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(buf)?;
        if let Some(copy) = &mut self.copy {
            if copy.len() + n as u64 > self.most {
                self.copy = None;
            } else if let Err(e) = io::Write::write_all(copy, &buf[..n]) {
                // Probably no space for temporary files. Then every file is unpacked when it is needed.
                log::warn!("no unpacked copy of an archive: {e}");
                self.copy = None;
            }
        }
        Ok(n)
    }
}
