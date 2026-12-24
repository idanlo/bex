//! Trees in files, so that a Storage tab can show the last map at once and update it behind that.
//!
//! The file is a list of folders, each with its items, in the order in which a scan could have found them. Reading it
//! builds the tree the way a scan does. So whatever is in a file that was cut off or changed, the result is a sound tree
//! or an error, and no number in the file is trusted.

use std::io::{self, BufReader, BufWriter, Read, Write};

use bex_core::{
    entry::Time,
    error::{Error, ErrorKind, Result},
    location::Location,
    name::NameRef,
};
use hashbrown::HashMap;

use super::{
    Folder, FolderState, Tree,
    build::Interner,
    columns::{Flags, Node},
    links::Links,
};

/// Changes with every change of the format or of what the categories mean.
const MAGIC: &[u8; 8] = b"BexTree1";
const END: &[u8; 4] = b"end.";
/// Belong to one run of the program, or are found out again.
const NOT_SAVED: Flags = Flags::DEAD.union(Flags::NOTED);

/// What stands for a [`FolderState`]. Why a folder couldn't be read is not kept: the next scan tries again.
const STATES: [FolderState; 4] = [
    FolderState::Waiting,
    FolderState::Read,
    FolderState::Unreadable(ErrorKind::Other),
    FolderState::Online,
];

fn state_number(state: FolderState) -> u8 {
    match state {
        FolderState::Waiting => 0,
        FolderState::Read => 1,
        FolderState::Unreadable(_) => 2,
        FolderState::Online => 3,
    }
}

impl Tree {
    /// Writes the tree and when it was scanned. About 45 bytes per item.
    pub(crate) fn save(&self, scanned: Time, took: u64, to: impl Write) -> Result<()> {
        let root = self.root().to_string();
        if !Location::parse(&root).is_ok_and(|read| read.is_same(self.root())) {
            return Err(Error::new(ErrorKind::Unsupported)); // a name that is no valid text
        }
        let mut to = BufWriter::with_capacity(1 << 18, to);
        to.write_all(MAGIC)?;
        put(&mut to, root.len() as u32)?;
        to.write_all(root.as_bytes())?;
        to.write_all(&scanned.filetime().to_le_bytes())?;
        to.write_all(&took.to_le_bytes())?;

        let mut numbers = HashMap::new(); // new ones, of items that links refer to
        let mut next = 1;
        let mut folders = std::collections::VecDeque::from([0]);
        while let Some(number) = folders.pop_front() {
            let folder = self.folders.get(number);
            let items = (folder.first..folder.first + folder.count)
                .filter(|id| !self.nodes.flags(*id).contains(Flags::DEAD));
            to.write_all(&[state_number(folder.state)])?;
            put(&mut to, items.clone().count() as u32)?;
            for id in items {
                let node = self.nodes.get(id);
                if node.flags.contains(Flags::FOLDER) {
                    folders.push_back(node.disk);
                } else if node.flags.contains(Flags::NOTED) {
                    numbers.insert(id, next);
                }
                next += 1;
                let mut fields = [0; ITEM];
                fields[..2].copy_from_slice(&(node.flags - NOT_SAVED).bits().to_le_bytes());
                fields[2..4].copy_from_slice(&node.name_len.to_le_bytes());
                fields[4..8].copy_from_slice(&node.modified.to_le_bytes());
                fields[8..12].copy_from_slice(&node.disk.to_le_bytes());
                fields[12..].copy_from_slice(&node.size.to_le_bytes());
                to.write_all(&fields)?;
                let (at, len) = self.nodes.name(id);
                to.write_all(self.names.slice(at, len))?;
            }
        }
        let links = self.links.moved(&numbers);
        put(&mut to, links.iter().count() as u32)?;
        for part in links.iter().flatten() {
            put(&mut to, *part)?;
        }
        to.write_all(END)?;
        to.flush()?;
        Ok(())
    }

    /// Reads what [`save`](Self::save) wrote.
    pub(crate) fn load(from: impl Read) -> Result<(Tree, Time, u64)> {
        let mut from = BufReader::with_capacity(1 << 18, from);
        if &bytes::<8>(&mut from)? != MAGIC {
            return Err(damaged());
        }
        let mut text = Vec::new();
        let length = number(&mut from)?;
        read(&mut from, length as usize, &mut text)?;
        let root = String::from_utf8(text).map_err(|_| damaged())?;
        let mut tree = Tree::new(Location::parse(&root).map_err(|_| damaged())?);
        let scanned = Time::from_filetime(i64::from_le_bytes(bytes(&mut from)?));
        let took = u64::from_le_bytes(bytes(&mut from)?);

        let mut names = Interner::default();
        let mut name = Vec::new();
        let mut number_of_folder = 0;
        while number_of_folder < tree.folder_count {
            let [state] = bytes(&mut from)?;
            let state = *STATES.get(usize::from(state)).ok_or_else(damaged)?;
            let count = number(&mut from)?;
            let first = tree.nodes.len();
            let region = tree.folders.get(number_of_folder).region;
            for _ in 0..count {
                let fields: [u8; ITEM] = bytes(&mut from)?;
                let part = |at: usize| {
                    u32::from_le_bytes([fields[at], fields[at + 1], fields[at + 2], fields[at + 3]])
                };
                let flags = Flags::from_bits_truncate(part(0) as u16) - NOT_SAVED;
                read(&mut from, (part(0) >> 16) as usize, &mut name)?;
                let folder = flags.contains(Flags::FOLDER);
                let disk = if folder {
                    let region = region.below(NameRef::from_wtf8(&name).ok_or_else(damaged)?);
                    let folder = Folder {
                        node: tree.nodes.len(),
                        inside: number_of_folder,
                        region,
                        ..Folder::default()
                    };
                    tree.folder_count += 1;
                    tree.folders.push(&[folder]).ok_or_else(damaged)?
                } else {
                    part(8)
                };
                let (name_at, name_len) = names.add(&mut tree.names, &name).ok_or_else(damaged)?;
                let node = Node {
                    inside: number_of_folder,
                    name_at,
                    name_len,
                    flags,
                    size: u64::from(part(12)) | u64::from(part(16)) << 32,
                    disk,
                    modified: part(4),
                };
                tree.nodes.push(node).ok_or_else(damaged)?;
            }
            let folder = tree.folders.get_mut(number_of_folder);
            (folder.first, folder.count, folder.state) = (first, count, state);
            number_of_folder += 1;
        }
        // Every folder comes after the one it is in, so backwards all of them are complete when they are added up.
        for folder in (0..tree.folder_count).rev() {
            let usage = tree.count_folder(folder);
            tree.folders.get_mut(folder).usage = usage;
        }
        let mut links = Vec::new();
        for _ in 0..number(&mut from)? {
            let [high, low, node] = [(); 3].map(|()| number(&mut from));
            let (high, low, node) = (high?, low?, node?);
            if node >= tree.nodes.len() || tree.nodes.flags(node).contains(Flags::FOLDER) {
                return Err(damaged());
            }
            let flags = tree.nodes.flags(node);
            tree.nodes.set_flags(node, flags | Flags::NOTED);
            links.push([high, low, node]);
        }
        tree.links = Links::new(links);
        if &bytes::<4>(&mut from)? != END {
            return Err(damaged());
        }
        Ok((tree, scanned, took))
    }
}

/// Bytes of an item before its name: flags, length of the name, modified, disk, size.
const ITEM: usize = 20;

fn damaged() -> Error {
    Error::other("this is not a saved scan, or a damaged one")
}

fn put(to: &mut impl Write, number: u32) -> io::Result<()> {
    to.write_all(&number.to_le_bytes())
}

fn bytes<const N: usize>(from: &mut impl Read) -> Result<[u8; N]> {
    let mut bytes = [0; N];
    from.read_exact(&mut bytes).map_err(|_| damaged())?;
    Ok(bytes)
}

fn number(from: &mut impl Read) -> Result<u32> {
    bytes(from).map(u32::from_le_bytes)
}

/// Reads so many bytes. A wrong length ends at the end of the file and doesn't take memory for what isn't there.
fn read(from: &mut impl Read, length: usize, to: &mut Vec<u8>) -> Result<()> {
    to.clear();
    let read = from.take(length as u64).read_to_end(to);
    if read.is_ok_and(|read| read == length) {
        Ok(())
    } else {
        Err(damaged())
    }
}
