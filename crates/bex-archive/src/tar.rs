//! Tar archives: one header after the other, each followed by the file's data, and no list anywhere.

use std::{
    borrow::Cow,
    cell::Cell,
    io::{self, Read, Seek, SeekFrom},
    sync::Arc,
};

use bex_core::{
    entry::Time,
    error::{Error, Result},
    job::Cancel,
};
use tar::{Entry, EntryType};

use crate::{
    contents::Contents,
    error::{from_decoder, into_io},
    names::{Encoding, Separators, split},
    problem::Why,
    source::{Cancellable, Section, Source, Window},
    tree::{Added, Item, Node, Stamp, Tree, What},
};

/// In [`Item::flags`]: the data has holes that the archive leaves out, so it can't be read where it lies.
pub(crate) const SPARSE: u16 = 4;

/// Headers that need more than this are nonsense: long names and attributes are read into memory as a whole.
const LARGEST_HEADERS: u64 = 16 << 20;

pub(crate) fn contents() -> Contents {
    Contents::new(Tree::new(Separators::Slash))
}

/// Lets a stream give only so many bytes.
struct Rationed<'a, R> {
    inner: R,
    left: &'a Cell<u64>,
}

impl<R: Read> Read for Rationed<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(buf)?;
        let Some(left) = self.left.get().checked_sub(n as u64) else {
            return Err(io::Error::other("a header is too large"));
        };
        self.left.set(left);
        Ok(n)
    }
}

impl<R: Seek> Seek for Rationed<'_, R> {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        self.inner.seek(to)
    }
}

/// Lists a tar that can be read anywhere. It jumps over the data.
pub(crate) fn read(
    source: &Arc<dyn Source>,
    encoding: Option<Encoding>,
    cancel: &Cancel,
) -> Result<Contents> {
    let mut contents = contents();
    let left = Cell::new(0);
    let mut archive = tar::Archive::new(Rationed {
        inner: Window::new(Section::all(source.clone())),
        left: &left,
    });
    let entries = archive.entries_with_seek().map_err(from_decoder)?;
    walk(
        entries,
        &left,
        encoding,
        &mut contents,
        cancel,
        &mut |_, _, _| Ok(Rest::Gone),
    )?;
    contents.tree.finish();
    Ok(contents)
}

/// Goes through a tar that can only be read from start to end. `f` gets every file in it with its data, and may leave
/// the data unread. It ends soon after `cancel`, whatever is in the archive.
pub(crate) fn stream(
    reader: impl Read,
    encoding: Option<Encoding>,
    contents: &mut Contents,
    cancel: &Cancel,
    f: &mut dyn FnMut(&mut Contents, u32, &mut dyn Read) -> Result<()>,
) -> Result<()> {
    let left = Cell::new(0);
    let mut archive = tar::Archive::new(Rationed {
        inner: Cancellable {
            inner: reader,
            cancel: cancel.clone(),
        },
        left: &left,
    });
    let entries = archive.entries().map_err(from_decoder)?;
    let mut scrap = vec![0; 64 * 1024];
    walk(
        entries,
        &left,
        encoding,
        contents,
        cancel,
        &mut |contents, id, entry| {
            f(contents, id, entry)?;
            // The iterator skips what is left of a file with holes, and sees only what is stored. Reading it here would
            // make up the holes, and a hundred bytes can claim to hold exabytes of them.
            if contents.tree.items[id as usize].flags & SPARSE != 0 {
                return Ok(Rest::Left);
            }
            // The others here, so that damage is this file's.
            while entry.read(&mut scrap).map_err(from_decoder)? > 0 {
                cancel.check()?;
            }
            Ok(Rest::Gone)
        },
    )?;
    drop(archive);
    contents.tree.finish();
    Ok(())
}

/// Whether the iterator will read over the data of an entry to get to the next one.
enum Rest {
    Gone,
    Left,
}

type Each<'f, 'a, R> = &'f mut dyn FnMut(&mut Contents, u32, &mut Entry<'a, R>) -> Result<Rest>;

fn walk<'a, R: Read>(
    mut entries: tar::Entries<'a, R>,
    left: &Cell<u64>,
    encoding: Option<Encoding>,
    contents: &mut Contents,
    cancel: &Cancel,
    f: Each<'_, 'a, R>,
) -> Result<()> {
    // What the iterator reads over before it gets to the next header.
    let mut rest = 0;
    loop {
        cancel.check()?;
        left.set(LARGEST_HEADERS.saturating_add(rest));
        let entry = entries.next();
        left.set(u64::MAX);
        let mut entry = match entry {
            None => return Ok(()),
            Some(Ok(entry)) => entry,
            Some(Err(e)) => return stop(contents, from_decoder(e)),
        };
        let kind = entry.header().entry_type();
        let folder = kind.is_dir();
        rest = if kind.is_gnu_sparse() {
            entry.header().entry_size().unwrap_or(0) // `size` counts the holes
        } else {
            entry.size()
        };
        if kind.is_pax_global_extensions() || kind.as_byte() == b'V' {
            continue; // remarks about the whole archive
        }
        let name = entry.path_bytes().into_owned();
        let name = text(&name, encoding, contents).into_owned();
        let what = match kind {
            EntryType::Link => {
                let target = entry.link_name_bytes().unwrap_or_default().into_owned();
                let target = text(&target, encoding, contents);
                match original(&contents.tree, &target) {
                    Some(id) => What::HardLink(id),
                    None => {
                        let missing = "the file that it is another name for is missing";
                        contents.problems.damaged(name, missing);
                        continue;
                    }
                }
            }
            EntryType::Symlink | EntryType::Char | EntryType::Block | EntryType::Fifo => What::Link,
            _ => What::File,
        };
        let mut item = Item {
            size: entry.size(),
            packed: entry.size(),
            at: entry.raw_file_position(),
            record: entry.raw_header_position(),
            flags: if kind.is_gnu_sparse() { SPARSE } else { 0 },
            stamp: time(&mut entry),
            ..Item::default()
        };
        if let What::HardLink(id) = what {
            item = Item {
                stamp: item.stamp,
                ..contents.tree.items[id as usize].clone()
            };
        } else if what == What::Link {
            item.size = 0;
        }
        item.what = what;
        let Some(Added::Item(id)) = contents.add(&name, folder, item) else {
            continue;
        };
        match f(contents, id, &mut entry) {
            Ok(Rest::Gone) => rest = 0,
            Ok(Rest::Left) => {}
            // Anything but damaged data has nothing to do with the archive.
            Err(e) if !crate::error::is_damaged(&e) => return Err(e),
            Err(e) => {
                let path = contents.tree.path(Node::Item(id));
                contents.problems.add(path, Why::Failed(e.clone()));
                return stop(contents, e);
            }
        }
    }
}

/// Without the next header there is nothing to go on with.
fn stop(contents: &mut Contents, e: Error) -> Result<()> {
    if !crate::error::is_damaged(&e) {
        return Err(e);
    }
    contents.incomplete = true;
    contents.problems.add("", Why::Failed(e));
    Ok(())
}

/// The file that a hard link means. Its own target if it is a hard link itself.
fn original(tree: &Tree, path: &str) -> Option<u32> {
    let path = split(path, Separators::Slash).ok()?.join("/");
    let Some(Node::Item(id)) = tree.find(&path) else {
        return None;
    };
    match tree.items[id as usize].what {
        What::File => Some(id),
        What::HardLink(id) => Some(id),
        What::Link => None,
    }
}

/// A name in a tar. They are nearly always UTF-8, and nothing says so if they aren't.
fn text<'a>(raw: &'a [u8], chosen: Option<Encoding>, contents: &mut Contents) -> Cow<'a, str> {
    if raw.is_ascii() {
        return String::from_utf8_lossy(raw);
    }
    let encoding = match (chosen, std::str::from_utf8(raw)) {
        (Some(chosen), _) => chosen,
        (None, Ok(_)) => Encoding::UTF_8,
        (None, Err(_)) => Encoding::guess(std::iter::once(raw)),
    };
    // A legacy one is worth more to know than that some names were fine.
    if contents
        .encoding
        .is_none_or(|known| known == Encoding::UTF_8)
    {
        contents.encoding = Some(encoding);
    }
    encoding.decode(raw)
}

fn time<R: Read>(entry: &mut Entry<'_, R>) -> Stamp {
    // PAX: seconds with a fraction, as text.
    let exact = entry.pax_extensions().ok().flatten().and_then(|list| {
        let field = list.flatten().find(|field| field.key_bytes() == b"mtime")?;
        let (seconds, fraction) = field
            .value()
            .ok()?
            .split_once('.')
            .unwrap_or((field.value().ok()?, ""));
        let digits = fraction.get(..9.min(fraction.len()))?;
        let nanos = format!("{digits:0<9}").parse().ok()?;
        Some(Time::from_unix(seconds.parse().ok()?, nanos))
    });
    let coarse = || {
        entry
            .header()
            .mtime()
            .ok()
            .and_then(|seconds| i64::try_from(seconds).ok())
    };
    match exact.or_else(|| Some(Time::from_unix(coarse()?, 0))) {
        Some(time) => Stamp::Exact(time),
        None => Stamp::Unknown,
    }
}

/// Reads a file with holes: from its header on, which says where they are.
pub(crate) fn sparse(
    source: &Arc<dyn Source>,
    item: &Item,
    f: &mut dyn FnMut(&mut dyn Read) -> Result<()>,
) -> Result<()> {
    let rest = Section::new(source.clone(), item.record, u64::MAX);
    let mut archive = tar::Archive::new(Window::new(rest));
    let mut entries = archive.entries().map_err(from_decoder)?;
    match entries.next() {
        Some(entry) => f(&mut entry.map_err(from_decoder)?),
        None => Err(from_decoder(into_io(crate::zip::no_header()))),
    }
}
